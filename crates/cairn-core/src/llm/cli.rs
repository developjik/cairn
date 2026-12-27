//! Official subscription CLI adapters (`claude`, `codex`, `gemini`).
//!
//! The app only executes the installed CLI in a non-interactive single-response
//! mode with tools disabled. It never reads or copies the CLI's credential files.

use super::{
    CancelFlag, LlmError, LlmProvider, LlmRequest, auth_error, rate_limit_error, run_child,
};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliKind {
    Claude,
    Codex,
    Gemini,
}

impl CliKind {
    pub fn adapter_id(self) -> &'static str {
        match self {
            Self::Claude => "claude_cli",
            Self::Codex => "codex_cli",
            Self::Gemini => "gemini_cli",
        }
    }

    pub fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
        }
    }

    pub fn login_hint(self) -> String {
        match self {
            Self::Claude => "claude login".to_owned(),
            Self::Codex => "codex login".to_owned(),
            Self::Gemini => "gemini".to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CliProvider {
    kind: CliKind,
    binary: PathBuf,
}

impl CliProvider {
    pub fn new(kind: CliKind) -> Self {
        Self {
            kind,
            binary: PathBuf::from(kind.binary_name()),
        }
    }

    pub fn with_binary(kind: CliKind, binary: impl Into<PathBuf>) -> Self {
        Self {
            kind,
            binary: binary.into(),
        }
    }

    pub fn kind(&self) -> CliKind {
        self.kind
    }

    fn id(&self) -> &'static str {
        self.kind.adapter_id()
    }

    fn hint(&self) -> String {
        self.kind.login_hint()
    }

    fn command(&self, model: &str, req: &LlmRequest) -> Command {
        let mut command = Command::new(&self.binary);
        let prompt = if req.system_prompt.trim().is_empty() {
            req.user_prompt.clone()
        } else {
            format!("{}\n\n{}", req.system_prompt, req.user_prompt)
        };
        let model_flag = (!model.trim().is_empty() && model != "default").then_some(model);
        match self.kind {
            CliKind::Claude => {
                command.args([
                    "--print",
                    "--output-format",
                    "json",
                    "--tools",
                    "",
                    "--no-session-persistence",
                ]);
                if let Some(model) = model_flag {
                    command.arg("--model").arg(model);
                }
                command.arg(prompt);
            }
            CliKind::Codex => {
                command.args([
                    "exec",
                    "--json",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "read-only",
                    "-c",
                    "tools.web_search=false",
                ]);
                if let Some(model) = model_flag {
                    command.arg("--model").arg(model);
                }
                command.arg(prompt);
            }
            CliKind::Gemini => {
                command.args([
                    "--prompt",
                    prompt.as_str(),
                    "--output-format",
                    "json",
                    "--approval-mode",
                    "plan",
                ]);
                if let Some(model) = model_flag {
                    command.arg("--model").arg(model);
                }
            }
        }
        command
    }

    fn classify_failure(&self, text: &str) -> LlmError {
        if let Some(error) =
            rate_limit_error(text).or_else(|| auth_error(self.id(), &self.hint(), text))
        {
            return error;
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            LlmError::ProcessFailed(format!("{} exited without an error message", self.id()))
        } else {
            LlmError::ProcessFailed(format!("{} failed: {trimmed}", self.id()))
        }
    }
}

impl LlmProvider for CliProvider {
    fn id(&self) -> &'static str {
        self.kind.adapter_id()
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        let cancel = CancelFlag::default();
        let mut command = Command::new(&self.binary);
        command.arg("--version");
        let output = run_child(self.id(), command, None, Duration::from_secs(10), &cancel)?;
        if !output.status.success() {
            let text = output.combined_text();
            let error = self.classify_failure(&text);
            return Err(error);
        }
        Ok(vec!["default".to_owned()])
    }

    fn complete(
        &self,
        model: &str,
        req: LlmRequest,
        cancel: CancelFlag,
    ) -> Result<String, LlmError> {
        if super::is_cancelled(&cancel) {
            return Err(super::cancelled_error());
        }
        let command = self.command(model, &req);
        let output = run_child(self.id(), command, None, req.timeout, &cancel)?;
        let combined = output.combined_text();
        if !output.status.success() {
            return Err(self.classify_failure(&combined));
        }
        parse_cli_output(self, &output.stdout_text())
    }
}

fn parse_cli_output(provider: &CliProvider, stdout: &str) -> Result<String, LlmError> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(LlmError::InvalidOutput(format!(
            "{} returned empty output",
            provider.id()
        )));
    }

    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(error_text) = json_error_text(&value) {
            if let Some(error) = rate_limit_error(&error_text)
                .or_else(|| auth_error(provider.id(), &provider.hint(), &error_text))
            {
                return Err(error);
            }
            return Err(LlmError::ProcessFailed(format!(
                "{}: {error_text}",
                provider.id()
            )));
        }
        if let Some(text) = value_text(provider.kind, &value)
            && !text.trim().is_empty()
        {
            return Ok(text.trim().to_owned());
        }
    }

    let mut last_text: Option<String> = None;
    let mut saw_json = false;
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        saw_json = true;
        if let Some(error_text) = json_error_text(&value) {
            if let Some(error) = rate_limit_error(&error_text)
                .or_else(|| auth_error(provider.id(), &provider.hint(), &error_text))
            {
                return Err(error);
            }
            return Err(LlmError::ProcessFailed(format!(
                "{}: {error_text}",
                provider.id()
            )));
        }
        if let Some(text) = event_text(provider.kind, &value)
            && !text.trim().is_empty()
        {
            last_text = Some(text.trim().to_owned());
        }
    }
    if let Some(text) = last_text {
        return Ok(text);
    }
    if saw_json {
        return Err(LlmError::InvalidOutput(format!(
            "{} returned JSON without assistant text",
            provider.id()
        )));
    }
    Err(LlmError::InvalidOutput(format!(
        "{} returned non-JSON output",
        provider.id()
    )))
}

fn json_error_text(value: &Value) -> Option<String> {
    let is_error = value["is_error"] == true
        || value["subtype"]
            .as_str()
            .is_some_and(|subtype| subtype.starts_with("error"))
        || value["type"]
            .as_str()
            .is_some_and(|kind| matches!(kind, "error" | "turn.failed" | "response.failed"))
        || !value["error"].is_null();
    if !is_error {
        return None;
    }
    let text = value["error"]
        .as_str()
        .or_else(|| value["error"]["message"].as_str())
        .or_else(|| value["message"].as_str())
        .or_else(|| value["result"].as_str())
        .or_else(|| value["text"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    Some(text)
}

fn value_text(kind: CliKind, value: &Value) -> Option<String> {
    if let Some(text) = event_text(kind, value) {
        return Some(text);
    }
    let keys: &[&str] = match kind {
        CliKind::Claude => &["result", "text", "content", "message"],
        CliKind::Codex => &["text", "message", "result", "content"],
        CliKind::Gemini => &["response", "text", "content", "message", "result"],
    };
    for key in keys {
        if let Some(text) = stringify_content(&value[*key]) {
            return Some(text);
        }
    }
    None
}

fn event_text(kind: CliKind, value: &Value) -> Option<String> {
    match kind {
        CliKind::Codex => {
            if value["type"] == "item.completed"
                && let Some(item) = value.get("item")
                && (item["type"] == "agent_message" || item["type"] == "message")
            {
                return stringify_content(&item["text"])
                    .or_else(|| stringify_content(&item["content"]));
            }
            if value["type"] == "message" && value["role"] == "assistant" {
                return stringify_content(&value["content"])
                    .or_else(|| stringify_content(&value["text"]));
            }
            if value["type"] == "response.completed" {
                return stringify_content(&value["response"]["output_text"])
                    .or_else(|| stringify_content(&value["response"]["text"]));
            }
            stringify_content(&value["text"]).or_else(|| stringify_content(&value["result"]))
        }
        CliKind::Claude => value["result"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| stringify_content(&value["content"])),
        CliKind::Gemini => value["response"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| value["text"].as_str().map(str::to_owned)),
    }
}

fn stringify_content(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    if let Some(parts) = value.as_array() {
        let texts: Vec<&str> = parts
            .iter()
            .filter_map(|part| {
                part["text"]
                    .as_str()
                    .or_else(|| part["content"].as_str())
                    .or_else(|| part.as_str())
            })
            .collect();
        if !texts.is_empty() {
            return Some(texts.join("\n"));
        }
    }
    if let Some(text) = value["text"].as_str().or_else(|| value["content"].as_str()) {
        return Some(text.to_owned());
    }
    None
}
