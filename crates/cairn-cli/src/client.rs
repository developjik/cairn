//! HTTP client for the local `cairnd` UI server.
//!
//! Every CLI command that touches a Vault starts a short-lived `cairnd` child,
//! reads the loopback URL and session token from its stdout, performs one HTTP
//! request, and stops the server. The CLI never opens or mutates a Vault
//! directly.

use cairn_core::agent::AgentHealth;
use cairn_core::git::SyncReport;
use cairn_core::pipeline::{
    AskResult, CompileResult, ConflictsReport, LintReport, MapView, PipelineError,
    ResolveConflictResult, SourceSlice, StatusReport,
};
use cairn_core::{SearchHit, SourceRecord};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);

pub struct Daemon {
    child: Child,
    base_url: String,
    token: String,
    agent: ureq::Agent,
}

impl Daemon {
    /// Spawn `cairnd` for `vault`. When `allow_init` is false, a missing vault
    /// is an error; otherwise the server initializes the folder first.
    pub fn start(vault: &Path, allow_init: bool) -> Result<Self, PipelineError> {
        let binary = server_binary();
        let mut command = Command::new(&binary);
        command
            .arg("--vault")
            .arg(vault)
            .arg("--port")
            .arg("0")
            .arg("--no-open")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if !allow_init {
            command.arg("--no-init");
        }
        let mut child = command.spawn().map_err(|error| {
            PipelineError::InvalidArgument(format!(
                "failed to start cairnd at {}: {error}",
                binary.display()
            ))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            PipelineError::InvalidArgument("failed to capture cairnd stdout".to_owned())
        })?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let outcome = reader.read_line(&mut line).map(|_| line);
            let _ = tx.send(outcome);
        });
        let line = match rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(line)) => line,
            Ok(Err(error)) => {
                stop_child(&mut child);
                return Err(PipelineError::InvalidArgument(format!(
                    "failed to read cairnd startup URL: {error}"
                )));
            }
            Err(_) => {
                stop_child(&mut child);
                return Err(PipelineError::InvalidArgument(
                    "timed out waiting for cairnd to start".to_owned(),
                ));
            }
        };
        let (base_url, token) = parse_startup_line(&line).inspect_err(|_| {
            stop_child(&mut child);
        })?;
        let agent = ureq::AgentBuilder::new().timeout(REQUEST_TIMEOUT).build();
        Ok(Self {
            child,
            base_url,
            token,
            agent,
        })
    }

    pub fn status(&self) -> Result<StatusReport, PipelineError> {
        self.get_json("/api/status")
    }

    pub fn lint(&self) -> Result<LintReport, PipelineError> {
        self.get_json("/api/lint")
    }

    pub fn health(&self) -> Result<AgentHealth, PipelineError> {
        self.get_json("/api/health")
    }

    pub fn map(&self, topic: Option<&str>) -> Result<MapView, PipelineError> {
        let path = match topic {
            Some(topic) => format!("/api/map?topic={}", encode_component(topic)),
            None => "/api/map".to_owned(),
        };
        self.get_json(&path)
    }

    pub fn search(
        &self,
        query: &str,
        limit: usize,
        read_only: bool,
    ) -> Result<SearchResponse, PipelineError> {
        let mut path = format!("/api/search?q={}&limit={}", encode_component(query), limit);
        if read_only {
            path.push_str("&read_only=1");
        }
        self.get_json(&path)
    }

    pub fn ask(
        &self,
        question: &str,
        vaults: &[String],
        read_only: bool,
    ) -> Result<AskResult, PipelineError> {
        let mut body = json!({"question": question});
        if !vaults.is_empty() {
            body["vaults"] = json!(vaults);
        }
        if read_only {
            body["read_only"] = json!(true);
        }
        self.post_json("/api/ask", body)
    }

    pub fn source_slice(&self, id: &str, anchor: &str) -> Result<SourceSlice, PipelineError> {
        self.get_json(&format!(
            "/api/sources/{}/slice?anchor={}",
            encode_component(id),
            encode_component(anchor)
        ))
    }

    pub fn conflicts(&self) -> Result<ConflictsReport, PipelineError> {
        self.get_json("/api/conflicts")
    }

    pub fn resolve_conflict(
        &self,
        id: &str,
        choice: &str,
        condition: Option<&str>,
    ) -> Result<ResolveConflictResult, PipelineError> {
        self.post_json(
            &format!("/api/conflicts/{}/resolve", encode_component(id)),
            json!({"choice": choice, "condition": condition}),
        )
    }

    pub fn sync(&self) -> Result<SyncReport, PipelineError> {
        self.post_json("/api/sync", json!({}))
    }

    pub fn compile(&self) -> Result<CompileResult, PipelineError> {
        self.post_json("/api/compile", json!({}))
    }

    pub fn ingest(&self, source: IngestSource) -> Result<IngestResponse, PipelineError> {
        let body = match source {
            IngestSource::File(path) => {
                let path = PathBuf::from(path);
                let bytes = fs::read(&path).map_err(|error| {
                    PipelineError::InvalidArgument(format!(
                        "failed to read source file {}: {error}",
                        path.display()
                    ))
                })?;
                let name = path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| {
                        PipelineError::InvalidArgument(format!(
                            "source path has no UTF-8 filename: {}",
                            path.display()
                        ))
                    })?
                    .to_owned();
                let text = self.post_multipart(&name, &bytes)?;
                return parse_json(&text);
            }
            IngestSource::Url(url) => json!({"url": url}),
            IngestSource::Text { name, text } => json!({"name": name, "text": text}),
        };
        self.post_json("/api/ingest", body)
    }

    fn post_multipart(&self, name: &str, bytes: &[u8]) -> Result<String, PipelineError> {
        let boundary = format!(
            "----cairn-boundary-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let safe_name = name.replace(['\r', '\n', '"'], "_");
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        self.send_raw(
            "/api/ingest",
            &body,
            &format!("multipart/form-data; boundary={boundary}"),
        )
    }

    fn send_raw(
        &self,
        path: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<String, PipelineError> {
        let url = format!("{}{}", self.base_url, path);
        let request = self
            .agent
            .request("POST", &url)
            .set("X-Cairn-Token", &self.token)
            .set("Content-Type", content_type);
        let outcome = request.send_bytes(body);
        let response = outcome.map_err(map_ureq_error)?;
        response.into_string().map_err(|error| {
            PipelineError::InvalidArgument(format!("invalid server response: {error}"))
        })
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, PipelineError> {
        let text = self.send("GET", path, None)?;
        parse_json(&text)
    }

    fn post_json<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T, PipelineError> {
        let text = self.send("POST", path, Some(body))?;
        parse_json(&text)
    }

    fn send(&self, method: &str, path: &str, body: Option<Value>) -> Result<String, PipelineError> {
        let url = format!("{}{}", self.base_url, path);
        let request = self
            .agent
            .request(method, &url)
            .set("X-Cairn-Token", &self.token);
        let outcome = match body {
            Some(body) => request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
            None => request.call(),
        };
        let response = outcome.map_err(map_ureq_error)?;
        response.into_string().map_err(|error| {
            PipelineError::InvalidArgument(format!("invalid server response: {error}"))
        })
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        stop_child(&mut self.child);
    }
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn parse_json<T: DeserializeOwned>(text: &str) -> Result<T, PipelineError> {
    serde_json::from_str(text).map_err(PipelineError::Json)
}

fn map_ureq_error(error: ureq::Error) -> PipelineError {
    match error {
        ureq::Error::Status(code, response) => {
            let body = response.into_string().unwrap_or_default();
            let message = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|value| {
                    value
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    if body.trim().is_empty() {
                        format!("server returned HTTP {code}")
                    } else {
                        format!("server returned HTTP {code}: {body}")
                    }
                });
            PipelineError::InvalidArgument(message)
        }
        ureq::Error::Transport(error) => {
            PipelineError::InvalidArgument(format!("failed to reach cairnd: {error}"))
        }
    }
}

fn parse_startup_line(line: &str) -> Result<(String, String), PipelineError> {
    let line = line.trim();
    if !line.starts_with("http://127.0.0.1:") {
        return Err(PipelineError::InvalidArgument(format!(
            "unexpected cairnd startup line: {line:?}"
        )));
    }
    let (base, fragment) = line.split_once("/#token=").ok_or_else(|| {
        PipelineError::InvalidArgument(format!("cairnd URL has no token fragment: {line:?}"))
    })?;
    let token = fragment.split('&').next().unwrap_or(fragment).trim();
    if token.is_empty() {
        return Err(PipelineError::InvalidArgument(format!(
            "cairnd URL has no token: {line:?}"
        )));
    }
    Ok((base.to_owned(), token.to_owned()))
}

fn server_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("CAIRN_SERVER_BIN") {
        return PathBuf::from(path);
    }
    let name = format!("cairnd{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe()
        && let Some(directory) = exe.parent()
    {
        let candidate = directory.join(&name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(name)
}

fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub enum IngestSource {
    File(String),
    Url(String),
    Text { name: String, text: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub hits: Vec<SearchHit>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct IngestResponse {
    #[serde(default)]
    pub source: Option<SourceRecord>,
    pub queued: bool,
}
