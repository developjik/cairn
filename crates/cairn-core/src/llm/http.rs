//! Standard HTTP adapters: OpenAI-compatible endpoints and local Ollama.
//!
//! These are secondary adapters used when subscription adapters are unavailable
//! or when Phase 3 backgrounds work must avoid subscription rate limits.

use super::{
    CancelFlag, LlmError, LlmProvider, LlmRequest, auth_error, cancelled_error, is_cancelled,
    parse_retry_after, rate_limit_error,
};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct OpenAiCompatible {
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiCompatible {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: None,
        }
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    fn endpoint(&self, path: &str) -> String {
        if self.base_url.ends_with("/v1") {
            format!("{}{path}", self.base_url)
        } else {
            format!("{}/v1{path}", self.base_url)
        }
    }

    fn login_hint(&self) -> String {
        format!(
            "configure an API key for the OpenAI-compatible endpoint at {}",
            self.base_url
        )
    }

    fn map_error(&self, error: ureq::Error) -> LlmError {
        map_http_error("http", &self.login_hint(), error)
    }

    fn agent(&self, timeout: Duration) -> ureq::Agent {
        ureq::AgentBuilder::new().timeout(timeout).build()
    }
}

impl LlmProvider for OpenAiCompatible {
    fn id(&self) -> &'static str {
        "http"
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        let agent = self.agent(Duration::from_secs(10));
        let mut request = agent.get(&self.endpoint("/models"));
        if let Some(api_key) = &self.api_key {
            request = request.set("Authorization", &format!("Bearer {api_key}"));
        }
        let response = request.call().map_err(|error| self.map_error(error))?;
        let body = response
            .into_string()
            .map_err(|error| LlmError::ProcessFailed(format!("failed to read models: {error}")))?;
        let value = serde_json::from_str::<Value>(&body)
            .map_err(|error| LlmError::InvalidOutput(format!("invalid models JSON: {error}")))?;
        if let Some(error_text) = api_error_text(&value) {
            if let Some(error) = rate_limit_error(&error_text)
                .or_else(|| auth_error(self.id(), &self.login_hint(), &error_text))
            {
                return Err(error);
            }
            return Err(LlmError::ProcessFailed(error_text));
        }
        let mut models: Vec<String> = value["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
            .collect();
        models.sort();
        models.dedup();
        Ok(models)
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
        let agent = self.agent(req.timeout);
        let mut messages = Vec::new();
        if !req.system_prompt.trim().is_empty() {
            messages.push(json!({"role": "system", "content": req.system_prompt}));
        }
        messages.push(json!({"role": "user", "content": req.user_prompt}));
        let mut body = json!({
            "model": model,
            "messages": messages,
            "temperature": 0,
            "stream": false,
        });
        if req.json_schema.is_some() {
            body["response_format"] = json!({"type": "json_object"});
        }
        let mut request = agent
            .post(&self.endpoint("/chat/completions"))
            .set("Content-Type", "application/json");
        if let Some(api_key) = &self.api_key {
            request = request.set("Authorization", &format!("Bearer {api_key}"));
        }
        let response = request
            .send_string(&body.to_string())
            .map_err(|error| self.map_error(error))?;
        if is_cancelled(&cancel) {
            return Err(cancelled_error());
        }
        let text = response.into_string().map_err(|error| {
            LlmError::ProcessFailed(format!("failed to read response: {error}"))
        })?;
        let value = serde_json::from_str::<Value>(&text)
            .map_err(|error| LlmError::InvalidOutput(format!("invalid response JSON: {error}")))?;
        if let Some(error_text) = api_error_text(&value) {
            if let Some(error) = rate_limit_error(&error_text)
                .or_else(|| auth_error(self.id(), &self.login_hint(), &error_text))
            {
                return Err(error);
            }
            return Err(LlmError::ProcessFailed(error_text));
        }
        let content = &value["choices"][0]["message"]["content"];
        let answer = content
            .as_str()
            .map(str::to_owned)
            .or_else(|| content_array_text(content))
            .or_else(|| value["choices"][0]["text"].as_str().map(str::to_owned))
            .ok_or_else(|| {
                LlmError::InvalidOutput(
                    "OpenAI-compatible response missing choices[0].message.content".to_owned(),
                )
            })?;
        if answer.trim().is_empty() {
            return Err(LlmError::InvalidOutput(
                "OpenAI-compatible response contained empty text".to_owned(),
            ));
        }
        Ok(answer.trim().to_owned())
    }
}

#[derive(Debug, Clone)]
pub struct Ollama {
    base_url: String,
}

impl Ollama {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        }
    }

    fn login_hint(&self) -> String {
        format!("check the local Ollama server at {}", self.base_url)
    }

    fn map_error(&self, error: ureq::Error) -> LlmError {
        map_http_error("ollama", &self.login_hint(), error)
    }

    fn agent(&self, timeout: Duration) -> ureq::Agent {
        ureq::AgentBuilder::new().timeout(timeout).build()
    }
}

impl LlmProvider for Ollama {
    fn id(&self) -> &'static str {
        "ollama"
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        let agent = self.agent(Duration::from_secs(10));
        let response = agent
            .get(&format!("{}/api/tags", self.base_url))
            .call()
            .map_err(|error| self.map_error(error))?;
        let body = response
            .into_string()
            .map_err(|error| LlmError::ProcessFailed(format!("failed to read models: {error}")))?;
        let value = serde_json::from_str::<Value>(&body)
            .map_err(|error| LlmError::InvalidOutput(format!("invalid tags JSON: {error}")))?;
        if let Some(error_text) = api_error_text(&value) {
            return Err(LlmError::ProcessFailed(error_text));
        }
        let mut models: Vec<String> = value["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                entry["name"]
                    .as_str()
                    .or_else(|| entry["model"].as_str())
                    .map(str::to_owned)
            })
            .collect();
        models.sort();
        models.dedup();
        Ok(models)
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
        let agent = self.agent(req.timeout);
        let mut messages = Vec::new();
        if !req.system_prompt.trim().is_empty() {
            messages.push(json!({"role": "system", "content": req.system_prompt}));
        }
        messages.push(json!({"role": "user", "content": req.user_prompt}));
        let mut body = json!({
            "model": model,
            "messages": messages,
            "stream": false,
            "think": false,
            "options": {"temperature": 0},
        });
        if let Some(schema) = req.json_schema {
            body["format"] = schema;
        }
        let response = agent
            .post(&format!("{}/api/chat", self.base_url))
            .set("Content-Type", "application/json")
            .send_string(&body.to_string())
            .map_err(|error| self.map_error(error))?;
        if is_cancelled(&cancel) {
            return Err(cancelled_error());
        }
        let text = response.into_string().map_err(|error| {
            LlmError::ProcessFailed(format!("failed to read response: {error}"))
        })?;
        let value = serde_json::from_str::<Value>(&text)
            .map_err(|error| LlmError::InvalidOutput(format!("invalid response JSON: {error}")))?;
        if let Some(error_text) = api_error_text(&value) {
            if let Some(error) = rate_limit_error(&error_text) {
                return Err(error);
            }
            return Err(LlmError::ProcessFailed(error_text));
        }
        let answer = value["message"]["content"]
            .as_str()
            .or_else(|| value["response"].as_str())
            .ok_or_else(|| {
                LlmError::InvalidOutput("Ollama response missing message.content".to_owned())
            })?;
        if answer.trim().is_empty() {
            return Err(LlmError::InvalidOutput(
                "Ollama response contained empty text".to_owned(),
            ));
        }
        Ok(answer.trim().to_owned())
    }
}

fn map_http_error(adapter: &str, login_hint: &str, error: ureq::Error) -> LlmError {
    match error {
        ureq::Error::Status(code, response) => {
            let retry_header = response
                .header("retry-after")
                .and_then(|value| value.trim().parse::<u64>().ok());
            let body = response.into_string().unwrap_or_default();
            match code {
                401 | 403 => LlmError::AuthRequired {
                    adapter: adapter.to_owned(),
                    login_hint: login_hint.to_owned(),
                },
                429 => LlmError::RateLimited {
                    retry_after_secs: retry_header.or_else(|| parse_retry_after(&body)),
                },
                408 | 504 => LlmError::Timeout,
                _ => {
                    if let Some(error) = rate_limit_error(&body) {
                        return error;
                    }
                    if let Some(error) = auth_error(adapter, login_hint, &body) {
                        return error;
                    }
                    LlmError::ProcessFailed(format!("{adapter} HTTP {code}: {}", body.trim()))
                }
            }
        }
        ureq::Error::Transport(transport) => {
            let message = transport.to_string();
            let lower = message.to_ascii_lowercase();
            if lower.contains("timed out") || lower.contains("timeout") {
                LlmError::Timeout
            } else {
                LlmError::ProcessFailed(format!("{adapter} request failed: {message}"))
            }
        }
    }
}

fn api_error_text(value: &Value) -> Option<String> {
    if value["error"].is_null() || value["error"].as_str() == Some("") {
        return None;
    }
    Some(
        value["error"]
            .as_str()
            .or_else(|| value["error"]["message"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| value["error"].to_string()),
    )
}

fn content_array_text(content: &Value) -> Option<String> {
    let parts = content.as_array()?;
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect();
    if texts.is_empty() {
        None
    } else {
        Some(texts.join("\n"))
    }
}
