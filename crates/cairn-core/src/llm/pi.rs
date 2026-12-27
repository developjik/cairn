//! Pi RPC adapter with app-owned profile isolation.

use super::{
    CancelFlag, CapturedOutput, LlmError, LlmProvider, LlmRequest, auth_error, cancelled_error,
    is_cancelled, rate_limit_error, run_child, spawn_child, terminate_child,
};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

pub const MIN_PI_VERSION: &str = "1.11.0";
const FORBIDDEN_PROFILE_ENTRIES: [&str; 7] = [
    "models.json",
    "SYSTEM.md",
    "APPEND_SYSTEM.md",
    ".pi",
    "AGENTS.md",
    "extensions",
    "prompts",
];

#[derive(Debug, Clone)]
pub struct PiProvider {
    agent_dir: PathBuf,
    provider: String,
    binary: PathBuf,
    isolated: bool,
}

impl PiProvider {
    pub fn new(agent_dir: impl Into<PathBuf>, provider: impl Into<String>) -> Self {
        Self {
            agent_dir: agent_dir.into(),
            provider: provider.into(),
            binary: locate_pi().unwrap_or_else(|| PathBuf::from("pi")),
            isolated: true,
        }
    }

    pub fn with_binary(
        agent_dir: impl Into<PathBuf>,
        provider: impl Into<String>,
        binary: impl Into<PathBuf>,
    ) -> Self {
        Self {
            agent_dir: agent_dir.into(),
            provider: provider.into(),
            binary: binary.into(),
            isolated: true,
        }
    }

    /// Use a user-managed Pi profile (for example `~/.pi/agent`) so custom
    /// providers configured in `models.json` are available. Dangerous Pi
    /// resources are still disabled with `--no-extensions`, `--no-tools`,
    /// `--no-mcp`, `--no-skills`, and related RPC flags.
    pub fn from_user_profile(agent_dir: impl Into<PathBuf>, provider: impl Into<String>) -> Self {
        Self {
            agent_dir: agent_dir.into(),
            provider: provider.into(),
            binary: locate_pi().unwrap_or_else(|| PathBuf::from("pi")),
            isolated: false,
        }
    }

    pub fn from_user_profile_with_binary(
        agent_dir: impl Into<PathBuf>,
        provider: impl Into<String>,
        binary: impl Into<PathBuf>,
    ) -> Self {
        Self {
            agent_dir: agent_dir.into(),
            provider: provider.into(),
            binary: binary.into(),
            isolated: false,
        }
    }

    pub fn agent_dir(&self) -> &Path {
        &self.agent_dir
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn login_hint(&self) -> String {
        if !self.isolated {
            return format!("pi auth login {}", self.provider);
        }
        let quoted = self.agent_dir.to_string_lossy().replace('\'', "'\"'\"'");
        format!("pi --agent-dir '{quoted}' auth login {}", self.provider)
    }

    fn ensure_dir(&self) -> Result<(), LlmError> {
        fs::create_dir_all(&self.agent_dir).map_err(|error| {
            LlmError::ProcessFailed(format!(
                "cannot create app-owned Pi profile {}: {error}",
                self.agent_dir.display()
            ))
        })?;
        if !self.agent_dir.is_dir() {
            return Err(LlmError::ProcessFailed(format!(
                "Pi profile path is not a directory: {}",
                self.agent_dir.display()
            )));
        }
        if self.isolated {
            for name in FORBIDDEN_PROFILE_ENTRIES {
                if self.agent_dir.join(name).exists() {
                    return Err(LlmError::ProcessFailed(format!(
                        "Pi profile {} contains user-managed resource {name}; use an empty app-owned profile or set pi_profile = \"user\"",
                        self.agent_dir.display()
                    )));
                }
            }
        }
        Ok(())
    }

    fn command(&self) -> Result<Command, LlmError> {
        self.ensure_dir()?;
        let mut command = Command::new(&self.binary);
        command.env_clear();
        if let Some(home) = env::var_os("HOME") {
            command.env("HOME", &home);
            if let Some(paths) = build_path(Path::new(&home)) {
                command.env("PATH", paths);
            }
        } else if let Some(paths) = build_path(Path::new("/")) {
            command.env("PATH", paths);
        }
        if let Some(tmp) = env::var_os("TMPDIR") {
            command.env("TMPDIR", tmp);
        }
        command
            .env("PI_OFFLINE", "1")
            .env("LANG", "en_US.UTF-8")
            .current_dir(&self.agent_dir)
            .arg("--agent-dir")
            .arg(&self.agent_dir);
        Ok(command)
    }

    fn run_capture(
        &self,
        args: &[&str],
        timeout: Duration,
        cancel: &CancelFlag,
    ) -> Result<CapturedOutput, LlmError> {
        let mut command = self.command()?;
        command.args(args);
        run_child("pi", command, None, timeout, cancel)
    }

    fn check_version(&self, cancel: &CancelFlag) -> Result<String, LlmError> {
        let output = self.run_capture(&["--version"], Duration::from_secs(10), cancel)?;
        if !output.status.success() {
            return Err(LlmError::ProcessFailed(format!(
                "pi --version failed: {}",
                output.combined_text().trim()
            )));
        }
        let version_text = output.stdout_text();
        let version = version_text.split_whitespace().next().ok_or_else(|| {
            LlmError::ProcessFailed("pi --version returned no version".to_owned())
        })?;
        let parsed = parse_version(version).ok_or_else(|| {
            LlmError::ProcessFailed(format!("cannot parse pi version: {version}"))
        })?;
        if parsed < (1, 11, 0) {
            return Err(LlmError::ProcessFailed(format!(
                "pi {version} is unsupported; require >= {MIN_PI_VERSION}"
            )));
        }
        Ok(version.to_owned())
    }

    fn check_auth(&self, cancel: &CancelFlag) -> Result<(), LlmError> {
        let output = self.run_capture(
            &[
                "auth",
                "check",
                "--provider",
                &self.provider,
                "--json",
                "--no-refresh",
            ],
            Duration::from_secs(15),
            cancel,
        )?;
        let data = serde_json::from_slice::<Value>(&output.stdout).unwrap_or(Value::Null);
        let provider_matches = data
            .get("provider")
            .and_then(Value::as_str)
            .is_none_or(|value| value == self.provider);
        let auth_ok = data
            .get("authType")
            .and_then(Value::as_str)
            .is_none_or(|value| value == "oauth" || value == "api_key");
        if output.status.success() && data["status"] == "ready" && provider_matches && auth_ok {
            Ok(())
        } else {
            Err(LlmError::AuthRequired {
                adapter: "pi".to_owned(),
                login_hint: self.login_hint(),
            })
        }
    }

    fn rpc_models(&self, timeout: Duration, cancel: &CancelFlag) -> Result<Vec<String>, LlmError> {
        let mut rpc = Rpc::launch(self, None, timeout, cancel.clone())?;
        let data = rpc.call(json!({"type": "get_available_models"}))?;
        Ok(collect_models(&data, &self.provider))
    }

    /// Launches an isolated RPC process and calls `get_state`. Used by smoke
    /// tests and health checks that need to verify an empty app-owned profile.
    pub fn get_state(&self, cancel: CancelFlag) -> Result<Value, LlmError> {
        let mut rpc = Rpc::launch(self, None, Duration::from_secs(15), cancel)?;
        rpc.call(json!({"type": "get_state"}))
    }
}

impl LlmProvider for PiProvider {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        let cancel = CancelFlag::default();
        let _version = self.check_version(&cancel)?;
        self.check_auth(&cancel)?;
        self.rpc_models(Duration::from_secs(15), &cancel)
    }

    fn complete(
        &self,
        model: &str,
        req: LlmRequest,
        cancel: CancelFlag,
    ) -> Result<String, LlmError> {
        if is_cancelled(&cancel) {
            return Err(cancelled_error());
        }
        if req.timeout.is_zero() {
            return Err(LlmError::Timeout);
        }
        let deadline = Instant::now() + req.timeout;
        let _version = self.check_version(&cancel)?;
        self.check_auth(&cancel)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(LlmError::Timeout);
        }
        let system_prompt =
            (!req.system_prompt.trim().is_empty()).then_some(req.system_prompt.as_str());
        let mut rpc = Rpc::launch(self, system_prompt, remaining, cancel.clone())?;
        rpc.call(json!({"type": "set_auto_retry", "enabled": false}))?;
        let initial = rpc.call(json!({"type": "get_state"}))?;
        let resolved_model = if !model.trim().is_empty() {
            model.trim().to_owned()
        } else {
            let current = &initial["model"];
            let current_ok = current["provider"]
                .as_str()
                .is_none_or(|provider| provider == self.provider);
            match current["id"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
            {
                Some(id) if current_ok => id.trim().to_owned(),
                _ => {
                    let data = rpc.call(json!({"type": "get_available_models"}))?;
                    collect_models(&data, &self.provider)
                        .into_iter()
                        .next()
                        .ok_or_else(|| {
                            LlmError::ProcessFailed(format!(
                                "pi provider {} exposes no models; set [llm].model in vault.toml",
                                self.provider
                            ))
                        })?
                }
            }
        };
        rpc.call(json!({
            "type": "set_model",
            "provider": self.provider,
            "modelId": resolved_model,
        }))?;
        let state = rpc.call(json!({"type": "get_state"}))?;
        if state["messageCount"] != 0 {
            return Err(LlmError::ProcessFailed(
                "pi profile had previous conversation state; refusing to send".to_owned(),
            ));
        }
        if let Some(provider) = state["model"]["provider"].as_str()
            && provider != self.provider
        {
            return Err(LlmError::ProcessFailed(format!(
                "pi active provider is {provider}, expected {}",
                self.provider
            )));
        }
        if let Some(model_id) = state["model"]["id"].as_str()
            && model_id != resolved_model
        {
            return Err(LlmError::ProcessFailed(format!(
                "pi active model is {model_id}, expected {resolved_model}"
            )));
        }

        rpc.send(&json!({
            "type": "prompt",
            "id": "prompt",
            "message": req.user_prompt,
        }))?;

        let mut started = false;
        let mut settled = false;
        let mut answer: Option<String> = None;
        loop {
            let event = rpc.next_event()?;
            match event["type"].as_str() {
                Some("response") if event["id"] == "prompt" => {
                    if event["success"] != true {
                        let message = event["error"]
                            .as_str()
                            .unwrap_or("prompt request rejected")
                            .to_owned();
                        if let Some(error) = rate_limit_error(&message)
                            .or_else(|| auth_error("pi", &self.login_hint(), &message))
                        {
                            return Err(error);
                        }
                        return Err(LlmError::ProcessFailed(format!(
                            "pi prompt rejected: {message}"
                        )));
                    }
                    let disposition = event["data"]["disposition"].as_str().unwrap_or("started");
                    if disposition != "started" && disposition != "queued" {
                        return Err(LlmError::ProcessFailed(format!(
                            "pi prompt was not started: {disposition}"
                        )));
                    }
                    started = true;
                }
                Some("message_end") if event["message"]["role"] == "assistant" => {
                    let message = &event["message"];
                    if let Some(provider) = message["provider"].as_str()
                        && provider != self.provider
                    {
                        return Err(LlmError::ProcessFailed(format!(
                            "pi answered with unexpected provider {provider}"
                        )));
                    }
                    if let Some(model_id) = message["model"].as_str()
                        && model_id != resolved_model
                    {
                        return Err(LlmError::ProcessFailed(format!(
                            "pi answered with unexpected model {model_id}"
                        )));
                    }
                    let stop_reason = message["stopReason"].as_str().unwrap_or("stop");
                    if stop_reason != "stop" {
                        let error_text = message["errorMessage"]
                            .as_str()
                            .unwrap_or(stop_reason)
                            .to_owned();
                        if let Some(error) = rate_limit_error(&error_text)
                            .or_else(|| auth_error("pi", &self.login_hint(), &error_text))
                        {
                            return Err(error);
                        }
                        return Err(LlmError::ProcessFailed(format!(
                            "pi assistant stopped with {stop_reason}: {error_text}"
                        )));
                    }
                    let text = assistant_text(&message["content"]);
                    if !text.trim().is_empty() {
                        answer = Some(text);
                    }
                }
                Some("agent_settled") => {
                    if event["aborted"] == true {
                        return Err(LlmError::ProcessFailed("pi prompt was aborted".to_owned()));
                    }
                    settled = true;
                }
                Some("tool_execution_start") => {
                    rpc.terminate();
                    let tool = event["toolName"].as_str().unwrap_or("unknown");
                    return Err(LlmError::ProcessFailed(format!(
                        "pi attempted tool execution ({tool}); aborted"
                    )));
                }
                Some("auto_retry_start") => {
                    rpc.terminate();
                    return Err(LlmError::ProcessFailed(
                        "pi attempted automatic retry; aborted".to_owned(),
                    ));
                }
                _ => {}
            }
            if started && settled {
                return answer
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| {
                        LlmError::InvalidOutput("pi returned no assistant text".to_owned())
                    });
            }
        }
    }
}

struct Rpc {
    process: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    cancel: CancelFlag,
    deadline: Instant,
    finished: bool,
}

impl Rpc {
    fn launch(
        provider: &PiProvider,
        system_prompt: Option<&str>,
        timeout: Duration,
        cancel: CancelFlag,
    ) -> Result<Self, LlmError> {
        if is_cancelled(&cancel) {
            return Err(cancelled_error());
        }
        let mut command = provider.command()?;
        command.args([
            "--mode",
            "rpc",
            "--no-session",
            "--no-tools",
            "--no-extensions",
            "--no-mcp",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--no-approve",
            "--no-themes",
            "--offline",
        ]);
        if let Some(prompt) = system_prompt {
            command.arg("--system-prompt").arg(prompt);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut process = spawn_child("pi", &mut command)?;
        let stdin = process.stdin.take();
        let stdout = process.stdout.take().ok_or_else(|| {
            terminate_child(&mut process);
            LlmError::ProcessFailed("pi RPC stdout was not piped".to_owned())
        })?;
        let (tx, messages) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str::<Value>(&line)
                    && tx.send(value).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            process,
            stdin,
            messages,
            cancel,
            deadline: Instant::now() + timeout,
            finished: false,
        })
    }

    fn terminate(&mut self) {
        if !self.finished {
            self.stdin.take();
            terminate_child(&mut self.process);
            self.finished = true;
        }
    }

    fn send(&mut self, request: &Value) -> Result<(), LlmError> {
        if is_cancelled(&self.cancel) {
            self.terminate();
            return Err(cancelled_error());
        }
        let write_result = {
            let stdin = self
                .stdin
                .as_mut()
                .ok_or_else(|| LlmError::ProcessFailed("pi RPC stdin is closed".to_owned()))?;
            writeln!(stdin, "{request}")
                .and_then(|()| stdin.flush())
                .map_err(|error| error.to_string())
        };
        if let Err(error) = write_result {
            self.terminate();
            return Err(LlmError::ProcessFailed(format!(
                "failed to write pi RPC request: {error}"
            )));
        }
        Ok(())
    }

    fn next_event(&mut self) -> Result<Value, LlmError> {
        loop {
            if is_cancelled(&self.cancel) {
                self.terminate();
                return Err(cancelled_error());
            }
            let now = Instant::now();
            if now >= self.deadline {
                self.terminate();
                return Err(LlmError::Timeout);
            }
            let wait = (self.deadline - now).min(Duration::from_millis(15));
            match self.messages.recv_timeout(wait) {
                Ok(value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.terminate();
                    return Err(LlmError::ProcessFailed(
                        "pi RPC stream closed unexpectedly".to_owned(),
                    ));
                }
            }
        }
    }

    fn call(&mut self, mut request: Value) -> Result<Value, LlmError> {
        let command = request["type"]
            .as_str()
            .ok_or_else(|| LlmError::ProcessFailed("pi RPC request missing type".to_owned()))?
            .to_owned();
        let request_id = request
            .get("id")
            .cloned()
            .unwrap_or_else(|| Value::String(command.clone()));
        request["id"] = request_id.clone();
        self.send(&request)?;
        loop {
            let event = self.next_event()?;
            if event["type"] == "response" && event["id"] == request_id {
                if event["success"] != true {
                    let message = event["error"]
                        .as_str()
                        .unwrap_or("request rejected")
                        .to_owned();
                    if let Some(error) = rate_limit_error(&message) {
                        return Err(error);
                    }
                    return Err(LlmError::ProcessFailed(format!(
                        "pi {command} failed: {message}"
                    )));
                }
                return Ok(event["data"].clone());
            }
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn assistant_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn collect_models(data: &Value, provider: &str) -> Vec<String> {
    let mut models: Vec<String> = data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry
                .get("provider")
                .and_then(Value::as_str)
                .is_none_or(|value| value == provider)
        })
        .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
        .collect();
    models.sort();
    models.dedup();
    models
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let token = text.split_whitespace().next()?.trim_start_matches('v');
    let core = token.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn build_path(home: &Path) -> Option<std::ffi::OsString> {
    let mut paths = vec![
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(original) = env::var_os("PATH") {
        paths.extend(env::split_paths(&original).filter(|path| path.is_absolute()));
    }
    env::join_paths(paths).ok()
}

fn locate_pi() -> Option<PathBuf> {
    let home = env::var_os("HOME")?;
    let mut candidates = vec![
        PathBuf::from(&home).join(".local/bin/pi"),
        PathBuf::from("/opt/homebrew/bin/pi"),
        PathBuf::from("/usr/local/bin/pi"),
    ];
    if let Some(path) = env::var_os("PATH") {
        candidates.extend(
            env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("pi")),
        );
    }
    candidates.into_iter().find(|path| path.is_file())
}
