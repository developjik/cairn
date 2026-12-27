mod common;

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cairn-cli-pr08-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn config_dir(&self) -> PathBuf {
        self.path.join("config")
    }

    fn vault_path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_ks(args: &[&str], config_dir: &Path) -> Output {
    common::ensure_cairnd();
    Command::new(env!("CARGO_BIN_EXE_cairn"))
        .args(args)
        .env("CAIRN_CONFIG_DIR", config_dir)
        .output()
        .expect("run cairn binary")
}

fn json_output(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "cairn failed: stderr={} stdout={}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).expect("stdout is JSON")
}

fn init_vault(temp: &TestDir, vault: &Path) {
    let vault_str = vault.to_str().expect("utf8 vault");
    let output = run_ks(&["init", vault_str], &temp.config_dir());
    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn add_source(temp: &TestDir, vault: &Path, name: &str, text: &str) -> String {
    let doc = temp.path.join(name);
    fs::write(&doc, text).expect("write source doc");
    let vault_str = vault.to_str().expect("utf8 vault");
    let output = run_ks(
        &[
            "add",
            doc.to_str().expect("utf8 doc"),
            "--vault",
            vault_str,
            "--json",
        ],
        &temp.config_dir(),
    );
    let json = json_output(&output);
    json["source"]["id"].as_str().expect("source id").to_owned()
}

struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn spawn(selector: &str, extra_args: &[&str], config_dir: &Path) -> Self {
        common::ensure_cairnd();
        let mut child = Command::new(env!("CARGO_BIN_EXE_cairn"))
            .args(["mcp", "--vault", selector])
            .args(extra_args)
            .env("CAIRN_CONFIG_DIR", config_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn cairn mcp");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        Self {
            child,
            stdin,
            stdout: BufReader::new(stdout.expect("stdout pipe")),
            next_id: 1,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(
            stdin,
            "{}",
            serde_json::to_string(message).expect("serialize")
        )
        .expect("write request");
        stdin.flush().expect("flush request");
    }

    fn read_response(&mut self) -> Value {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read response");
        assert!(read > 0, "mcp process closed stdout unexpectedly");
        serde_json::from_str(&line).expect("response is JSON")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        let response = self.read_response();
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], id, "response id mismatch: {response}");
        response
    }

    fn notify(&mut self, method: &str) {
        self.send(&json!({"jsonrpc": "2.0", "method": method}));
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))
    }

    fn finish(mut self) -> Output {
        drop(self.stdin.take());
        let mut stderr = String::new();
        if let Some(mut pipe) = self.child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        let status = self.child.wait().expect("wait for mcp");
        let mut output = Output {
            status,
            stdout: Vec::new(),
            stderr: stderr.into_bytes(),
        };
        if !output.status.success() {
            output.stdout =
                format!("stderr={}", String::from_utf8_lossy(&output.stderr)).into_bytes();
        }
        output
    }
}

fn tool_json(response: &Value) -> Value {
    assert!(
        response.get("error").is_none(),
        "unexpected JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_ne!(result["isError"], true, "tool failed: {result}");
    let text = result["content"][0]["text"]
        .as_str()
        .expect("tool text content");
    serde_json::from_str(text).expect("tool text is JSON")
}

fn tool_names(response: &Value) -> Vec<String> {
    response["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
        .collect()
}

fn initialize(client: &mut McpClient) -> Value {
    let response = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "cairn-pr08-test", "version": "1.0"}
        }),
    );
    assert_eq!(response["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(response["result"]["serverInfo"]["name"], "cairn");
    assert!(response["result"]["capabilities"]["tools"].is_object());
    client.notify("notifications/initialized");
    response
}

#[test]
fn mcp_stdio_initialize_list_search_source_and_exit_zero() {
    let temp = TestDir::new();
    let vault = temp.vault_path("vault");
    init_vault(&temp, &vault);
    let source_id = add_source(
        &temp,
        &vault,
        "policy.md",
        "# 주문 부분 예약 정책\n\n가용 재고가 부족하면 가용 수량만큼 먼저 예약한다.\n",
    );
    let mut client = McpClient::spawn(vault.to_str().expect("utf8 vault"), &[], &temp.config_dir());

    initialize(&mut client);
    let ping = client.request("ping", json!({}));
    assert_eq!(ping["result"], json!({}));

    let list = client.request("tools/list", json!({}));
    let names = tool_names(&list);
    for expected in [
        "kb_map",
        "kb_ingest",
        "kb_compile",
        "kb_search",
        "kb_ask",
        "kb_source_slice",
        "kb_conflicts",
        "kb_sync",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing {expected}"
        );
    }
    assert_eq!(names.len(), 8);
    for tool in list["result"]["tools"].as_array().expect("tools") {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert!(
            tool["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
    }

    let search = client.call_tool("kb_search", json!({"query": "예약", "limit": 5}));
    let search_json = tool_json(&search);
    assert_eq!(search_json["query"], "예약");
    assert!(search_json["hits"].is_array());

    let slice = client.call_tool(
        "kb_source_slice",
        json!({"source_id": source_id, "anchor": "L1"}),
    );
    let slice_json = tool_json(&slice);
    assert_eq!(slice_json["source_id"], source_id);
    assert_eq!(slice_json["anchor"], "L1");
    assert!(
        slice_json["excerpt"]
            .as_str()
            .expect("excerpt")
            .contains("주문 부분 예약 정책")
    );
    assert_eq!(slice_json["excerpt_hash"].as_str().expect("hash").len(), 64);

    let missing_source = "0".repeat(64);
    let failed = client.call_tool(
        "kb_source_slice",
        json!({"source_id": missing_source, "anchor": "L1"}),
    );
    assert!(failed.get("error").is_none());
    assert_eq!(failed["result"]["isError"], true);
    assert!(
        failed["result"]["content"][0]["text"]
            .as_str()
            .expect("error text")
            .contains("not found")
    );

    let output = client.finish();
    assert!(
        output.status.success(),
        "mcp exit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn mcp_supports_content_length_framing() {
    let temp = TestDir::new();
    let vault = temp.vault_path("vault");
    init_vault(&temp, &vault);

    common::ensure_cairnd();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cairn"))
        .args(["mcp", "--vault", vault.to_str().expect("utf8 vault")])
        .env("CAIRN_CONFIG_DIR", temp.config_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cairn mcp");
    let mut stdin = child.stdin.take().expect("stdin pipe");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));

    let body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05", "capabilities": {}}
    }))
    .expect("serialize initialize");
    write!(stdin, "Content-Length: {}\r\n\r\n", body.len()).expect("write header");
    stdin.write_all(&body).expect("write body");
    stdin.flush().expect("flush");

    let mut content_length = None;
    loop {
        let mut line = String::new();
        let read = stdout.read_line(&mut line).expect("read header");
        assert!(read > 0, "closed before response headers");
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(value.trim().parse::<usize>().expect("length"));
        }
    }
    let length = content_length.expect("response Content-Length");
    let mut payload = vec![0u8; length];
    stdout.read_exact(&mut payload).expect("read framed body");
    let response: Value = serde_json::from_slice(&payload).expect("framed JSON");
    assert_eq!(response["id"], 7);
    assert_eq!(response["result"]["serverInfo"]["name"], "cairn");
    assert_eq!(response["result"]["protocolVersion"], "2024-11-05");

    drop(stdin);
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    let status = child.wait().expect("wait");
    assert!(status.success(), "stderr={stderr}");
}

#[test]
fn mcp_read_only_filters_tools_and_rejects_writes_and_bad_args() {
    let temp = TestDir::new();
    let vault = temp.vault_path("vault");
    init_vault(&temp, &vault);
    fs::remove_dir_all(vault.join(".cairn")).expect("remove disposable local state");
    let mut client = McpClient::spawn(
        vault.to_str().expect("utf8 vault"),
        &["--read-only"],
        &temp.config_dir(),
    );

    initialize(&mut client);
    let list = client.request("tools/list", json!({}));
    let names = tool_names(&list);
    assert_eq!(names.len(), 4, "read-only tools: {names:?}");
    for expected in ["kb_map", "kb_search", "kb_ask", "kb_source_slice"] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing {expected}"
        );
    }
    for write_tool in ["kb_ingest", "kb_compile", "kb_conflicts", "kb_sync"] {
        assert!(
            !names.iter().any(|name| name == write_tool),
            "{write_tool} must be hidden in read-only mode"
        );
    }

    for write_tool in ["kb_ingest", "kb_compile", "kb_sync"] {
        let response = client.call_tool(write_tool, json!({}));
        assert_eq!(response["error"]["code"], -32602, "response: {response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .expect("message")
                .contains("read-only")
        );
    }

    let conflicts_list = client.call_tool("kb_conflicts", json!({"action": "list"}));
    let conflicts_json = tool_json(&conflicts_list);
    assert_eq!(conflicts_json["total"], 0);
    assert!(conflicts_json["open"].is_array());
    assert!(conflicts_json["resolved"].is_array());

    let conflicts_resolve = client.call_tool(
        "kb_conflicts",
        json!({
            "action": "resolve",
            "conflict_id": "00000000000000000000000000",
            "choice": "adopt_a"
        }),
    );
    assert_eq!(conflicts_resolve["error"]["code"], -32602);
    assert!(
        conflicts_resolve["error"]["message"]
            .as_str()
            .expect("message")
            .contains("read-only")
    );

    let unknown = client.call_tool("kb_unknown", json!({}));
    assert_eq!(unknown["error"]["code"], -32602);
    assert!(
        unknown["error"]["message"]
            .as_str()
            .expect("message")
            .contains("unknown tool")
    );

    let missing_query = client.call_tool("kb_search", json!({}));
    assert_eq!(missing_query["error"]["code"], -32602);
    let wrong_query_type = client.call_tool("kb_search", json!({"query": 42}));
    assert_eq!(wrong_query_type["error"]["code"], -32602);
    let bad_limit = client.call_tool("kb_search", json!({"query": "예약", "limit": 0}));
    assert_eq!(bad_limit["error"]["code"], -32602);
    let missing_anchor = client.call_tool("kb_source_slice", json!({"source_id": "abc"}));
    assert_eq!(missing_anchor["error"]["code"], -32602);
    let empty_text = client.call_tool("kb_ask", json!({"question": "  "}));
    assert_eq!(empty_text["error"]["code"], -32602);

    let search = client.call_tool("kb_search", json!({"query": "예약"}));
    let search_json = tool_json(&search);
    assert!(search_json["hits"].is_array());
    let ask = client.call_tool("kb_ask", json!({"question": "예약"}));
    let ask_json = tool_json(&ask);
    assert!(ask_json["answer_markdown"].as_str().is_some());
    assert!(
        !vault.join(".cairn").exists(),
        "read-only MCP calls must not write index or run state into the vault"
    );

    let output = client.finish();
    assert!(output.status.success());
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn mcp_resolves_multi_vault_registry_ids_and_permissions() {
    let temp = TestDir::new();
    let config_dir = temp.config_dir();
    let vault_a = temp.vault_path("personal-vault");
    let vault_b = temp.vault_path("work-vault");
    init_vault(&temp, &vault_a);
    init_vault(&temp, &vault_b);
    let source_id = add_source(
        &temp,
        &vault_b,
        "work.md",
        "# 업무 예약 정책\n\n재고가 없으면 대기열에 넣는다.\n",
    );

    let register_a = run_ks(
        &[
            "vaults",
            "register",
            vault_a.to_str().expect("utf8 vault a"),
            "--id",
            "personal",
            "--name",
            "Personal",
            "--read-only",
            "--json",
        ],
        &config_dir,
    );
    let registered_a = json_output(&register_a);
    assert_eq!(registered_a["id"], "personal");
    assert_eq!(registered_a["permission"], "read_only");
    let blocked_doc = temp.path.join("blocked.md");
    fs::write(&blocked_doc, "# 차단 문서\n\n읽기 전용 Vault 쓰기 시도.\n")
        .expect("write blocked doc");
    let blocked_add = run_ks(
        &[
            "add",
            blocked_doc.to_str().expect("utf8 blocked doc"),
            "--vault",
            vault_a.to_str().expect("utf8 vault a"),
            "--json",
        ],
        &config_dir,
    );
    assert!(!blocked_add.status.success(), "read-only add must fail");
    let blocked_json: Value =
        serde_json::from_slice(&blocked_add.stdout).expect("blocked error json");
    assert!(
        blocked_json["error"]
            .as_str()
            .expect("error message")
            .contains("read-only"),
        "blocked error: {blocked_json}"
    );
    let register_b = run_ks(
        &[
            "vaults",
            "register",
            vault_b.to_str().expect("utf8 vault b"),
            "--id",
            "work",
            "--name",
            "Work",
            "--json",
        ],
        &config_dir,
    );
    let registered_b = json_output(&register_b);
    assert_eq!(registered_b["id"], "work");
    assert_eq!(registered_b["permission"], "read_write");

    let listed = json_output(&run_ks(&["vaults", "list", "--json"], &config_dir));
    let vaults = listed["vaults"].as_array().expect("vaults array");
    assert_eq!(vaults.len(), 2);
    assert!(vaults.iter().any(|entry| entry["id"] == "personal"));
    assert!(vaults.iter().any(|entry| entry["id"] == "work"));

    let mut work_client = McpClient::spawn("work", &[], &config_dir);
    initialize(&mut work_client);
    let slice = work_client.call_tool(
        "kb_source_slice",
        json!({"source_id": source_id, "anchor": "L1"}),
    );
    let slice_json = tool_json(&slice);
    assert_eq!(slice_json["source_id"], source_id);
    assert_eq!(slice_json["anchor"], "L1");
    assert!(
        slice_json["excerpt"]
            .as_str()
            .expect("excerpt")
            .contains("업무 예약 정책")
    );
    let list = work_client.request("tools/list", json!({}));
    assert_eq!(tool_names(&list).len(), 8);
    let output = work_client.finish();
    assert!(output.status.success());
    assert_eq!(output.status.code(), Some(0));

    let mut personal_client = McpClient::spawn("personal", &[], &config_dir);
    initialize(&mut personal_client);
    let list = personal_client.request("tools/list", json!({}));
    assert_eq!(
        tool_names(&list).len(),
        4,
        "registry read_only entry must hide write tools"
    );
    let wrong_vault = personal_client.call_tool(
        "kb_source_slice",
        json!({"source_id": source_id, "anchor": "L1"}),
    );
    assert_eq!(wrong_vault["result"]["isError"], true);
    let output = personal_client.finish();
    assert!(output.status.success());

    let mut personal_by_path =
        McpClient::spawn(vault_a.to_str().expect("utf8 vault a"), &[], &config_dir);
    initialize(&mut personal_by_path);
    let list = personal_by_path.request("tools/list", json!({}));
    assert_eq!(
        tool_names(&list).len(),
        4,
        "registered read-only permission must also apply when selecting by path"
    );
    let output = personal_by_path.finish();
    assert!(output.status.success());

    common::ensure_cairnd();
    let unknown_id = Command::new(env!("CARGO_BIN_EXE_cairn"))
        .args(["mcp", "--vault", "missing"])
        .env("CAIRN_CONFIG_DIR", &config_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run mcp missing vault");
    assert!(!unknown_id.status.success());
    assert!(String::from_utf8_lossy(&unknown_id.stderr).contains("unknown vault"));
}
