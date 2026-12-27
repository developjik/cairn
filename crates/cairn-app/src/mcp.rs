//! Stdio JSON-RPC 2.0 MCP server exposing the eight Vault operations.
//!
//! Supports newline-delimited JSON and `Content-Length` framed messages. In
//! read-only mode only `kb_map`, `kb_search`, `kb_ask`, and `kb_source_slice`
//! are listed; write tools are rejected, and `kb_conflicts` may only list.

use cairn_core::pipeline::{
    ConflictResolutionChoice, IngestInput, PipelineError, VaultService, vault_ask_multi,
    vault_search_readonly,
};
use cairn_core::registry::Registry;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

const PROTOCOL_VERSION: &str = "2024-11-05";
const TOOLS: [&str; 8] = [
    "kb_map",
    "kb_ingest",
    "kb_compile",
    "kb_search",
    "kb_ask",
    "kb_source_slice",
    "kb_conflicts",
    "kb_sync",
];
const WRITE_TOOLS: [&str; 4] = ["kb_ingest", "kb_compile", "kb_conflicts", "kb_sync"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Resolve `--vault <id-or-dir>`, open the Vault, and serve MCP over stdio.
pub fn run(vault_arg: Option<PathBuf>, force_read_only: bool) -> Result<(), PipelineError> {
    let (path, read_only) = resolve_vault(vault_arg.as_deref(), force_read_only)?;
    let service = VaultService::open(&path)?;
    let mut server = McpServer::new(service, read_only);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    server
        .serve(reader, &mut writer)
        .map_err(|error| PipelineError::InvalidArgument(format!("mcp stdio error: {error}")))
}

fn resolve_vault(
    selector: Option<&Path>,
    flagged_read_only: bool,
) -> Result<(PathBuf, bool), PipelineError> {
    if let Some(selected) = selector {
        if selected.join("vault.toml").is_file() {
            let path = selected.to_path_buf();
            let read_only = flagged_read_only || registered_read_only(&path);
            return Ok((path, read_only));
        }
        let raw = selected.to_string_lossy();
        let registry = Registry::load_default().map_err(registry_error)?;
        if let Ok(entry) = registry.resolve(raw.as_ref()) {
            return Ok((entry.path.clone(), flagged_read_only || entry.read_only()));
        }
        if raw.contains('/') || raw.contains('\\') || raw.starts_with('.') || selected.is_absolute()
        {
            return Err(PipelineError::VaultNotFound {
                path: selected.to_path_buf(),
            });
        }
        return Err(PipelineError::InvalidArgument(format!(
            "unknown vault {raw:?}; pass a vault directory or register it with `cairn vaults register <path>`"
        )));
    }

    if let Some(env_vault) = env::var_os("CAIRN_VAULT") {
        let candidate = PathBuf::from(env_vault);
        if candidate.join("vault.toml").is_file() {
            let read_only = flagged_read_only || registered_read_only(&candidate);
            return Ok((candidate, read_only));
        }
        let registry = Registry::load_default().map_err(registry_error)?;
        if let Ok(entry) = registry.resolve(candidate.to_string_lossy().as_ref()) {
            return Ok((entry.path.clone(), flagged_read_only || entry.read_only()));
        }
        return Err(PipelineError::VaultNotFound { path: candidate });
    }

    let current = PathBuf::from(".");
    if current.join("vault.toml").is_file() {
        let read_only = flagged_read_only || registered_read_only(&current);
        return Ok((current, read_only));
    }

    let registry = Registry::load_default().map_err(registry_error)?;
    match registry.list() {
        [] => Err(PipelineError::InvalidArgument(
            "no vault selected; pass --vault <id-or-dir> or register one with `cairn vaults register <path>`"
                .to_owned(),
        )),
        [only] => Ok((
            only.path.clone(),
            flagged_read_only || only.read_only(),
        )),
        _ => Err(PipelineError::InvalidArgument(
            "multiple vaults are registered; pass --vault <id>".to_owned(),
        )),
    }
}

fn registry_error(error: cairn_core::registry::RegistryError) -> PipelineError {
    PipelineError::InvalidArgument(error.to_string())
}

fn registered_read_only(path: &Path) -> bool {
    Registry::load_default()
        .ok()
        .and_then(|registry| {
            registry
                .resolve(path.to_string_lossy().as_ref())
                .ok()
                .map(|entry| entry.read_only())
        })
        .unwrap_or(false)
}

struct InputMessage {
    payload: Vec<u8>,
    framed: bool,
}

pub struct McpServer {
    service: VaultService,
    read_only: bool,
}

impl McpServer {
    pub fn new(service: VaultService, read_only: bool) -> Self {
        Self { service, read_only }
    }

    pub fn serve<R: BufRead, W: Write>(&mut self, mut reader: R, writer: &mut W) -> io::Result<()> {
        while let Some(message) = read_message(&mut reader)? {
            let response = match serde_json::from_slice::<Value>(&message.payload) {
                Ok(value) => self.handle_message(&value),
                Err(error) => Some(error_response(
                    Value::Null,
                    PARSE_ERROR,
                    format!("parse error: {error}"),
                )),
            };
            if let Some(response) = response {
                write_response(writer, &response, message.framed)?;
            }
        }
        Ok(())
    }

    pub fn handle_message(&mut self, message: &Value) -> Option<Value> {
        let Some(object) = message.as_object() else {
            return Some(error_response(
                Value::Null,
                INVALID_REQUEST,
                "invalid request: expected a JSON object",
            ));
        };
        let has_id = object.contains_key("id");
        let id = object.get("id").cloned().unwrap_or(Value::Null);
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error_response(
                id,
                INVALID_REQUEST,
                "invalid request: jsonrpc must be \"2.0\"",
            ));
        }
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return Some(error_response(
                id,
                INVALID_REQUEST,
                "invalid request: method must be a string",
            ));
        };
        if method == "notifications/initialized" || method.starts_with("notifications/") {
            return if has_id {
                Some(result_response(id, json!({})))
            } else {
                None
            };
        }

        let params = object.get("params");
        let outcome = match method {
            "initialize" => Ok(initialize_result(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": self.visible_tools()})),
            "tools/call" => self.handle_tools_call(params),
            other => Err((METHOD_NOT_FOUND, format!("method not found: {other}"))),
        };
        if !has_id {
            return None;
        }
        Some(match outcome {
            Ok(result) => result_response(id, result),
            Err((code, message)) => error_response(id, code, message),
        })
    }

    fn visible_tools(&self) -> Vec<Value> {
        let mut tools = all_tools();
        if self.read_only {
            tools.retain(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| !WRITE_TOOLS.contains(&name))
            });
        }
        tools
    }

    fn handle_tools_call(&mut self, params: Option<&Value>) -> Result<Value, (i64, String)> {
        let Some(params) = params.and_then(Value::as_object) else {
            return Err((
                INVALID_PARAMS,
                "tools/call requires an object with `name` and `arguments`".to_owned(),
            ));
        };
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err((
                INVALID_PARAMS,
                "tools/call requires a string `name`".to_owned(),
            ));
        };
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(Value::Object(map)) => Value::Object(map.clone()),
            Some(_) => {
                return Err((
                    INVALID_PARAMS,
                    "`arguments` must be a JSON object".to_owned(),
                ));
            }
        };
        match self.call_tool(name, &arguments) {
            Ok(Ok(value)) => Ok(tool_result(&value, false)),
            Ok(Err(message)) => Ok(is_error_result(message)),
            Err(message) => Err((INVALID_PARAMS, message)),
        }
    }

    fn call_tool(
        &mut self,
        name: &str,
        arguments: &Value,
    ) -> Result<Result<Value, String>, String> {
        if !TOOLS.contains(&name) {
            return Err(format!("unknown tool: {name}"));
        }
        if self.read_only && matches!(name, "kb_ingest" | "kb_compile" | "kb_sync") {
            return Err(format!("tool {name} is disabled in read-only mode"));
        }
        let args = arguments
            .as_object()
            .ok_or_else(|| "`arguments` must be a JSON object".to_owned())?;

        match name {
            "kb_map" => {
                let topic = optional_string(args, "topic")?;
                if topic.is_some_and(|value| value.trim().is_empty()) {
                    return Err("`topic` must not be empty".to_owned());
                }
                Ok(self
                    .service
                    .vault_map(topic)
                    .map_err(error_text)
                    .and_then(to_value))
            }
            "kb_ingest" => {
                let file = optional_string(args, "file")?;
                let url = optional_string(args, "url")?;
                let text = optional_string(args, "text")?;
                let name = optional_string(args, "name")?;
                let selected = [file.is_some(), url.is_some(), text.is_some()]
                    .into_iter()
                    .filter(|present| *present)
                    .count();
                if selected != 1 {
                    return Err(
                        "kb_ingest requires exactly one of `file`, `url`, or `text`".to_owned()
                    );
                }
                let input = if let Some(file) = file {
                    if file.trim().is_empty() {
                        return Err("`file` must not be empty".to_owned());
                    }
                    IngestInput::File(PathBuf::from(file))
                } else if let Some(url) = url {
                    if !(url.starts_with("http://") || url.starts_with("https://")) {
                        return Err("`url` must start with http:// or https://".to_owned());
                    }
                    IngestInput::Url(url.to_owned())
                } else {
                    let text = text.unwrap_or_default();
                    let name = name
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .unwrap_or("stdin.txt");
                    IngestInput::Text {
                        name: name.to_owned(),
                        text: text.to_owned(),
                    }
                };
                Ok(run_ingest(&self.service, &input))
            }
            "kb_compile" => Ok(self
                .service
                .vault_compile()
                .map_err(error_text)
                .and_then(to_value)),
            "kb_search" => {
                let query = required_string(args, "query")?;
                let limit = optional_limit(args)?;
                let result = if self.read_only {
                    vault_search_readonly(self.service.vault(), query, limit)
                } else {
                    self.service.vault_search(query, limit)
                };
                Ok(result
                    .map_err(error_text)
                    .map(|hits| json!({"query": query, "hits": hits})))
            }
            "kb_ask" => {
                let question = required_string(args, "question")?;
                let result = if self.read_only {
                    let vault_id = self.service.vault().config().vault_id.clone();
                    vault_ask_multi(question, &[(vault_id, &self.service)])
                } else {
                    self.service.vault_ask(question)
                };
                Ok(result.map_err(error_text).and_then(to_value))
            }
            "kb_source_slice" => {
                let source_id = required_string(args, "source_id")?;
                let anchor = required_string(args, "anchor")?;
                Ok(self
                    .service
                    .vault_source_slice(source_id, anchor)
                    .map_err(error_text)
                    .and_then(to_value))
            }
            "kb_conflicts" => {
                let action = optional_string(args, "action")?.unwrap_or("list");
                match action {
                    "list" => Ok(self
                        .service
                        .vault_conflicts()
                        .map_err(error_text)
                        .and_then(to_value)),
                    "resolve" => {
                        if self.read_only {
                            return Err(
                                "kb_conflicts in read-only mode supports only action `list`"
                                    .to_owned(),
                            );
                        }
                        let conflict_id = required_string(args, "conflict_id")?;
                        let choice_text = required_string(args, "choice")?;
                        let choice = ConflictResolutionChoice::parse(choice_text)
                            .map_err(|error| error.to_string())?;
                        let condition = optional_string(args, "condition")?;
                        Ok(self
                            .service
                            .resolve_conflict_with_condition(
                                conflict_id,
                                choice,
                                condition.map(str::to_owned),
                            )
                            .map_err(error_text)
                            .and_then(to_value))
                    }
                    other => Err(format!(
                        "unknown conflicts action {other:?}; expected `list` or `resolve`"
                    )),
                }
            }
            "kb_sync" => Ok(self
                .service
                .vault_sync()
                .map_err(error_text)
                .and_then(to_value)),
            other => Err(format!("unknown tool: {other}")),
        }
    }
}

fn all_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "kb_map",
            "description": "Read the root knowledge map and optionally one topic map.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "topic": {
                        "type": "string",
                        "description": "Optional topic slug to read a focused map."
                    }
                }
            }
        }),
        json!({
            "name": "kb_ingest",
            "description": "Ingest a local file, http(s) URL, or inline text into the vault source store and compile queue.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {"type": "string", "description": "Path to a local file to ingest."},
                    "url": {"type": "string", "description": "http:// or https:// URL to fetch and ingest."},
                    "text": {"type": "string", "description": "Inline text to ingest."},
                    "name": {"type": "string", "description": "Display/file name for inline text. Defaults to stdin.txt."}
                },
                "anyOf": [
                    {"required": ["file"]},
                    {"required": ["url"]},
                    {"required": ["text"]}
                ]
            }
        }),
        json!({
            "name": "kb_compile",
            "description": "Compile pending sources into VaultPatch batches, validate through the commit gate, and commit.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "kb_search",
            "description": "Run deterministic SQLite FTS5 hybrid search with one-hop graph expansion.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "minLength": 1, "description": "Search query."},
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 10,
                        "description": "Maximum number of hits."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "kb_ask",
            "description": "Answer a question with three-stage vectorless retrieval and citation evidence.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "question": {"type": "string", "minLength": 1, "description": "Question to answer."}
                },
                "required": ["question"]
            }
        }),
        json!({
            "name": "kb_source_slice",
            "description": "Return a source excerpt for an anchor and verify citation hashes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source_id": {"type": "string", "description": "Source content hash id."},
                    "anchor": {"type": "string", "description": "Anchor such as L1 or L1-L5."}
                },
                "required": ["source_id", "anchor"]
            }
        }),
        json!({
            "name": "kb_conflicts",
            "description": "List open and resolved conflicts, or resolve one with adopt_a, adopt_b, or coexist.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "resolve"],
                        "default": "list",
                        "description": "Operation to perform."
                    },
                    "conflict_id": {"type": "string", "description": "Conflict id for action=resolve."},
                    "choice": {
                        "type": "string",
                        "enum": ["adopt_a", "adopt_b", "coexist"],
                        "description": "Resolution choice for action=resolve."
                    },
                    "condition": {"type": "string", "description": "Optional condition for conditional coexistence."}
                }
            }
        }),
        json!({
            "name": "kb_sync",
            "description": "Safely synchronize the vault with its configured Git remote.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
    ]
}

fn run_ingest(service: &VaultService, input: &IngestInput) -> Result<Value, String> {
    let record = service.vault_ingest(input).map_err(error_text)?;
    let queued = service.is_pending(&record.id).map_err(error_text)?;
    Ok(json!({"source": record, "queued": queued}))
}

fn to_value<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| format!("serialization failed: {error}"))
}

fn error_text(error: PipelineError) -> String {
    error.to_string()
}

fn optional_string<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn required_string<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    let value = match args.get(key) {
        Some(Value::String(value)) => value.as_str(),
        None | Some(Value::Null) => {
            return Err(format!("missing required string argument `{key}`"));
        }
        Some(_) => return Err(format!("`{key}` must be a string")),
    };
    if value.trim().is_empty() {
        return Err(format!("`{key}` must not be empty"));
    }
    Ok(value)
}

fn optional_limit(args: &Map<String, Value>) -> Result<usize, String> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(10),
        Some(Value::Number(number)) => {
            let Some(value) = number.as_u64() else {
                return Err("`limit` must be an integer between 1 and 200".to_owned());
            };
            if value == 0 || value > 200 {
                return Err("`limit` must be between 1 and 200".to_owned());
            }
            Ok(value as usize)
        }
        Some(_) => Err("`limit` must be an integer between 1 and 200".to_owned()),
    }
}

fn initialize_result(params: Option<&Value>) -> Value {
    let requested = params
        .and_then(Value::as_object)
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(PROTOCOL_VERSION);
    json!({
        "protocolVersion": requested,
        "capabilities": {
            "tools": {"listChanged": false}
        },
        "serverInfo": {
            "name": "cairn",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn result_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()}
    })
}

fn tool_result(value: &Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(value)
        .unwrap_or_else(|error| format!("serialization failed: {error}"));
    if is_error {
        is_error_result(text)
    } else {
        json!({"content": [{"type": "text", "text": text}]})
    }
}

fn is_error_result(message: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": message.into()}],
        "isError": true
    })
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map(|index| index + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<InputMessage>> {
    loop {
        let mut line = Vec::new();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = trim_ascii(&line);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(b"{") || trimmed.starts_with(b"[") {
            return Ok(Some(InputMessage {
                payload: trimmed.to_vec(),
                framed: false,
            }));
        }

        let mut content_length: Option<usize> = parse_content_length(trimmed)?;
        loop {
            let mut header = Vec::new();
            let read = reader.read_until(b'\n', &mut header)?;
            if read == 0 {
                break;
            }
            let trimmed = trim_ascii(&header);
            if trimmed.is_empty() {
                break;
            }
            if let Some(length) = parse_content_length(trimmed)? {
                content_length = Some(length);
            }
        }
        let Some(length) = content_length else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "framed MCP message is missing Content-Length",
            ));
        };
        let mut payload = vec![0u8; length];
        reader.read_exact(&mut payload)?;
        return Ok(Some(InputMessage {
            payload,
            framed: true,
        }));
    }
}

fn parse_content_length(line: &[u8]) -> io::Result<Option<usize>> {
    let text = std::str::from_utf8(line).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid MCP header: {error}"),
        )
    })?;
    let Some((name, value)) = text.split_once(':') else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid MCP header line",
        ));
    };
    if name.trim().eq_ignore_ascii_case("content-length") {
        let length = value.trim().parse::<usize>().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid Content-Length: {error}"),
            )
        })?;
        return Ok(Some(length));
    }
    Ok(None)
}

fn write_response<W: Write>(writer: &mut W, response: &Value, framed: bool) -> io::Result<()> {
    let body = serde_json::to_vec(response)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if framed {
        write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
        writer.write_all(&body)?;
    } else {
        writer.write_all(&body)?;
        writer.write_all(b"\n")?;
    }
    writer.flush()
}
