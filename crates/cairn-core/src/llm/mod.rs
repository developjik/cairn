//! Subscription-first LLM adapters.
//!
//! Pi RPC is the primary adapter. Official subscription CLIs and standard HTTP
//! endpoints stay behind the same [`LlmProvider`] boundary so the pipeline never
//! needs to know how a response was produced.

pub mod cli;
pub mod http;
pub mod pi;

use serde_json::Value;
use std::fmt;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub use cli::{CliKind, CliProvider};
pub use http::{Ollama, OpenAiCompatible};
pub use pi::PiProvider;

/// Shared cancellation token. Setting it to `true` asks the adapter to stop
/// the child process and return promptly.
pub type CancelFlag = Arc<AtomicBool>;

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub system_prompt: String,
    pub user_prompt: String,
    pub json_schema: Option<Value>,
    pub timeout: Duration,
}

impl Default for LlmRequest {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            user_prompt: String::new(),
            json_schema: None,
            timeout: Duration::from_secs(90),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmError {
    NotInstalled { adapter: String },
    AuthRequired { adapter: String, login_hint: String },
    RateLimited { retry_after_secs: Option<u64> },
    Timeout,
    InvalidOutput(String),
    ProcessFailed(String),
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled { adapter } => {
                write!(f, "{adapter} is not installed or not found in PATH")
            }
            Self::AuthRequired {
                adapter,
                login_hint,
            } => write!(f, "{adapter} requires login: {login_hint}"),
            Self::RateLimited { retry_after_secs } => match retry_after_secs {
                Some(seconds) => write!(f, "provider rate limit reached; retry after {seconds}s"),
                None => write!(f, "provider rate limit reached"),
            },
            Self::Timeout => write!(f, "provider request timed out"),
            Self::InvalidOutput(message) => write!(f, "invalid provider output: {message}"),
            Self::ProcessFailed(message) => write!(f, "provider process failed: {message}"),
        }
    }
}

impl std::error::Error for LlmError {}

pub trait LlmProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn probe(&self) -> Result<Vec<String>, LlmError>;
    fn complete(
        &self,
        model: &str,
        req: LlmRequest,
        cancel: CancelFlag,
    ) -> Result<String, LlmError>;
}

/// Runs a fallback adapter when the primary adapter fails for a non-cancel
/// reason. The primary adapter's id stays the reported provider id.
pub struct FallbackProvider {
    primary: Box<dyn LlmProvider>,
    fallback: Box<dyn LlmProvider>,
    primary_id: &'static str,
}

impl FallbackProvider {
    pub fn new(primary: Box<dyn LlmProvider>, fallback: Box<dyn LlmProvider>) -> Self {
        Self {
            primary_id: primary.id(),
            primary,
            fallback,
        }
    }
}

impl LlmProvider for FallbackProvider {
    fn id(&self) -> &'static str {
        self.primary_id
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        match self.primary.probe() {
            Ok(models) => Ok(models),
            Err(_) => self.fallback.probe(),
        }
    }

    fn complete(
        &self,
        model: &str,
        req: LlmRequest,
        cancel: CancelFlag,
    ) -> Result<String, LlmError> {
        match self.primary.complete(model, req.clone(), cancel.clone()) {
            Ok(answer) => Ok(answer),
            Err(primary_error) => {
                if is_cancelled(&cancel) {
                    return Err(cancelled_error());
                }
                self.fallback.complete(model, req, cancel).map_err(|fallback_error| {
                    if matches!(fallback_error, LlmError::RateLimited { .. }) {
                        fallback_error
                    } else {
                        LlmError::ProcessFailed(format!(
                            "primary {} failed: {primary_error}; fallback {} failed: {fallback_error}",
                            self.primary.id(),
                            self.fallback.id()
                        ))
                    }
                })
            }
        }
    }
}

pub fn is_cancelled(cancel: &CancelFlag) -> bool {
    cancel.load(Ordering::Relaxed)
}

pub(crate) fn cancelled_error() -> LlmError {
    LlmError::ProcessFailed("cancelled".to_owned())
}

pub(crate) fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn spawn_child(adapter: &str, command: &mut Command) -> Result<Child, LlmError> {
    command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            LlmError::NotInstalled {
                adapter: adapter.to_owned(),
            }
        } else {
            LlmError::ProcessFailed(format!("failed to start {adapter}: {error}"))
        }
    })
}

pub(crate) struct CapturedOutput {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CapturedOutput {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn combined_text(&self) -> String {
        let mut text = self.stdout_text();
        let stderr = self.stderr_text();
        if !stderr.trim().is_empty() {
            if !text.trim().is_empty() {
                text.push('\n');
            }
            text.push_str(&stderr);
        }
        text
    }
}

pub(crate) fn run_child(
    adapter: &str,
    mut command: Command,
    stdin_data: Option<&[u8]>,
    timeout: Duration,
    cancel: &CancelFlag,
) -> Result<CapturedOutput, LlmError> {
    if is_cancelled(cancel) {
        return Err(cancelled_error());
    }
    command
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_child(adapter, &mut command)?;

    if let Some(data) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(data);
        let _ = stdin.flush();
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let stderr_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if is_cancelled(cancel) {
            terminate_child(&mut child);
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            return Err(cancelled_error());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_child(&mut child);
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(LlmError::Timeout);
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                terminate_child(&mut child);
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(LlmError::ProcessFailed(format!(
                    "failed to wait for {adapter}: {error}"
                )));
            }
        }
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(CapturedOutput {
        status,
        stdout,
        stderr,
    })
}

pub(crate) fn rate_limit_error(text: &str) -> Option<LlmError> {
    let lower = text.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "429",
        "rate limit",
        "rate_limit",
        "rate-limit",
        "too many requests",
        "quota exceeded",
        "insufficient_quota",
        "usage limit",
        "limit reached",
        "reached the limit",
        "reached your limit",
        "hit your limit",
        "quota",
        "throttl",
        "overloaded",
    ];
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        Some(LlmError::RateLimited {
            retry_after_secs: parse_retry_after(&lower),
        })
    } else {
        None
    }
}

pub(crate) fn auth_error(adapter: &str, login_hint: &str, text: &str) -> Option<LlmError> {
    let lower = text.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "not logged in",
        "not_authenticated",
        "not authenticated",
        "login required",
        "please log in",
        "please login",
        "run /login",
        "auth required",
        "authentication failed",
        "unauthorized",
        "invalid api key",
        "api key is required",
        "credentials_not_configured",
        "credential not configured",
        "no api key",
        "401",
    ];
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        Some(LlmError::AuthRequired {
            adapter: adapter.to_owned(),
            login_hint: login_hint.to_owned(),
        })
    } else {
        None
    }
}

pub(crate) fn parse_retry_after(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    const KEYS: &[&str] = &[
        "retry-after",
        "retry_after",
        "retry after",
        "retry in",
        "try again in",
        "try again after",
        "resets in",
    ];
    for key in KEYS {
        if let Some(position) = lower.find(key) {
            let rest = &lower[position + key.len()..];
            if let Some(seconds) = first_duration(rest) {
                return Some(seconds);
            }
        }
    }
    None
}

fn first_duration(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_digit() {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            let value = text[start..index].parse::<u64>().ok()?;
            let mut suffix = index;
            while suffix < bytes.len() && bytes[suffix].is_ascii_whitespace() {
                suffix += 1;
            }
            let multiplier = match bytes.get(suffix).copied() {
                Some(b'm') => 60,
                Some(b'h') => 3600,
                _ => 1,
            };
            return Some(value.saturating_mul(multiplier));
        }
        if !matches!(
            bytes[index],
            b' ' | b'\t' | b':' | b'=' | b'"' | b'\'' | b'_' | b'-' | b'/'
        ) {
            break;
        }
        index += 1;
    }
    None
}

/// Extracts a JSON object or array from a model response, tolerating markdown
/// fences and surrounding prose.
pub fn extract_json(input: &str) -> Result<Value, LlmError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(LlmError::InvalidOutput("empty response".to_owned()));
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Ok(value);
    }

    let lines: Vec<&str> = trimmed.lines().collect();
    let mut fenced = Vec::new();
    let mut in_fence = false;
    for line in &lines {
        if line.trim_start().starts_with("```") {
            if in_fence {
                let candidate = fenced.join("\n");
                if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
                    return Ok(value);
                }
                fenced.clear();
            }
            in_fence = !in_fence;
        } else if in_fence {
            fenced.push(*line);
        }
    }
    if in_fence {
        let candidate = fenced.join("\n");
        if let Ok(value) = serde_json::from_str::<Value>(&candidate) {
            return Ok(value);
        }
    }

    if let Some(value) = extract_balanced_json(trimmed) {
        return Ok(value);
    }

    Err(LlmError::InvalidOutput(
        "response does not contain valid JSON".to_owned(),
    ))
}

fn extract_balanced_json(input: &str) -> Option<Value> {
    let bytes = input.as_bytes();
    for (start, byte) in bytes.iter().enumerate() {
        if *byte != b'{' && *byte != b'[' {
            continue;
        }
        let open = *byte;
        let close = if open == b'{' { b'}' } else { b']' };
        let mut depth = 0_i32;
        let mut in_string = false;
        let mut escaped = false;
        for (offset, current) in bytes[start..].iter().enumerate() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if *current == b'\\' {
                    escaped = true;
                } else if *current == b'"' {
                    in_string = false;
                }
                continue;
            }
            if *current == b'"' {
                in_string = true;
                continue;
            }
            if *current == open {
                depth += 1;
            } else if *current == close {
                depth -= 1;
                if depth == 0 {
                    let end = start + offset;
                    if let Ok(value) = serde_json::from_str::<Value>(&input[start..=end]) {
                        return Some(value);
                    }
                    break;
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_script(name: &str, body: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "cairn-core-llm-unit-{}-{nanos}-{name}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("stub-cli");
        fs::write(&path, body).expect("write stub");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod stub");
        path
    }

    #[test]
    fn extract_json_accepts_plain_and_fenced_output() {
        assert_eq!(
            extract_json(r#"{"a":1}"#).expect("plain json"),
            serde_json::json!({"a": 1})
        );
        assert_eq!(
            extract_json("prefix\n```json\n{\"a\": 2}\n```\nsuffix").expect("fenced json"),
            serde_json::json!({"a": 2})
        );
        assert_eq!(
            extract_json("answer: {\"ok\": true} trailing").expect("embedded json"),
            serde_json::json!({"ok": true})
        );
        assert!(matches!(
            extract_json("not json"),
            Err(LlmError::InvalidOutput(_))
        ));
    }

    #[test]
    fn extract_json_tolerates_braces_in_surrounding_prose() {
        let object_output = "Schema note {not json} then:\n{\"a\": {\"b\": \"c}d\"}, \"ok\": true}\nTrailing } note";
        assert_eq!(
            extract_json(object_output).expect("embedded object after prose braces"),
            serde_json::json!({"a": {"b": "c}d"}, "ok": true})
        );
        let array_output = "examples: [bad] actual [1, 2, 3] done";
        assert_eq!(
            extract_json(array_output).expect("embedded array after prose brackets"),
            serde_json::json!([1, 2, 3])
        );
    }

    #[test]
    fn error_text_classification_detects_rate_limit_and_retry() {
        let error = rate_limit_error("HTTP 429 Too Many Requests, Retry-After: 42").expect("rate");
        assert_eq!(
            error,
            LlmError::RateLimited {
                retry_after_secs: Some(42)
            }
        );
        let error = rate_limit_error("usage limit reached; try again in 2m").expect("limit");
        assert_eq!(
            error,
            LlmError::RateLimited {
                retry_after_secs: Some(120)
            }
        );
        assert!(rate_limit_error("model not found").is_none());
    }

    struct FixedProvider {
        id: &'static str,
        answer: Result<&'static str, LlmError>,
        calls: Arc<AtomicUsize>,
    }

    impl LlmProvider for FixedProvider {
        fn id(&self) -> &'static str {
            self.id
        }

        fn probe(&self) -> Result<Vec<String>, LlmError> {
            Ok(vec!["model".to_owned()])
        }

        fn complete(
            &self,
            _model: &str,
            _req: LlmRequest,
            _cancel: CancelFlag,
        ) -> Result<String, LlmError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match &self.answer {
                Ok(answer) => Ok((*answer).to_owned()),
                Err(error) => Err(error.clone()),
            }
        }
    }

    #[test]
    fn fallback_provider_retries_after_primary_failure() {
        let primary_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));
        let primary = FixedProvider {
            id: "primary",
            answer: Err(LlmError::AuthRequired {
                adapter: "primary".to_owned(),
                login_hint: "login".to_owned(),
            }),
            calls: Arc::clone(&primary_calls),
        };
        let fallback = FixedProvider {
            id: "fallback",
            answer: Ok("fallback answer"),
            calls: Arc::clone(&fallback_calls),
        };
        let chain = FallbackProvider::new(Box::new(primary), Box::new(fallback));
        assert_eq!(chain.id(), "primary");
        let answer = chain
            .complete(
                "",
                LlmRequest {
                    user_prompt: "hello".to_owned(),
                    timeout: Duration::from_secs(5),
                    ..LlmRequest::default()
                },
                CancelFlag::default(),
            )
            .expect("fallback should answer");
        assert_eq!(answer, "fallback answer");
        assert_eq!(primary_calls.load(Ordering::Relaxed), 1);
        assert_eq!(fallback_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn bench_cancel_cleanup() {
        let script = temp_script(
            "cancel",
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.0.0; exit 0; fi\nexec sleep 30\n",
        );
        let provider = CliProvider::with_binary(CliKind::Claude, &script);
        let cancel = CancelFlag::default();
        let worker_cancel = Arc::clone(&cancel);
        let start = Instant::now();
        let handle = thread::spawn(move || {
            provider.complete(
                "default",
                LlmRequest {
                    user_prompt: "hello".to_owned(),
                    timeout: Duration::from_secs(30),
                    ..LlmRequest::default()
                },
                worker_cancel,
            )
        });
        thread::sleep(Duration::from_millis(100));
        let cancel_moment = Instant::now();
        cancel.store(true, Ordering::Relaxed);
        let result = handle.join().expect("join worker");
        let elapsed = cancel_moment.elapsed();
        assert!(matches!(result, Err(LlmError::ProcessFailed(_))));
        assert!(
            elapsed < Duration::from_millis(500),
            "child cleanup took {elapsed:?}"
        );
        println!(
            "bench_cancel_cleanup elapsed_ms={:.3} total_ms={:.3}",
            elapsed.as_secs_f64() * 1000.0,
            start.elapsed().as_secs_f64() * 1000.0
        );
        if let Some(parent) = script.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}
