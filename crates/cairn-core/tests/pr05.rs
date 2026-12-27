#![cfg(unix)]

use cairn_core::llm::pi::PiProvider;
use cairn_core::llm::{
    CancelFlag, CliKind, CliProvider, LlmError, LlmProvider, LlmRequest, Ollama, OpenAiCompatible,
};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time is after the Unix epoch")
            .as_nanos();
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cairn-core-pr05-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write stub script");
    let mut permissions = fs::metadata(&path).expect("chmod metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub script");
    path
}

fn pi_stub(
    dir: &Path,
    version: &str,
    auth_json: &str,
    auth_exit: i32,
    prompt_mode: &str,
    pidfile: Option<&Path>,
) -> PathBuf {
    let pid_write = match pidfile {
        Some(path) => format!("printf '%s\\n' \"$$\" > '{}'", path.display()),
        None => String::new(),
    };
    let script = r##"#!/bin/sh
MODE=other
case " $* " in
  *" --version "*) MODE=version ;;
  *" auth check "*) MODE=auth ;;
  *" --mode rpc "*) MODE=rpc ;;
esac
if [ "$MODE" = "version" ]; then
  printf '%s\n' '__VERSION__'
  exit 0
fi
if [ "$MODE" = "auth" ]; then
  printf '%s\n' '__AUTH_JSON__'
  exit __AUTH_EXIT__
fi
if [ "$MODE" = "rpc" ]; then
  __PID_WRITE__
  while IFS= read -r line; do
    case "$line" in
      *'"get_available_models"'*)
        printf '%s\n' '{"type":"response","id":"get_available_models","command":"get_available_models","success":true,"data":{"models":[{"provider":"openai-codex","id":"gpt-5"},{"provider":"openai-codex","id":"gpt-4"},{"provider":"github-copilot","id":"other"}]}}'
        ;;
      *'"set_auto_retry"'*)
        printf '%s\n' '{"type":"response","id":"set_auto_retry","command":"set_auto_retry","success":true,"data":{}}'
        ;;
      *'"set_model"'*)
        printf '%s\n' '{"type":"response","id":"set_model","command":"set_model","success":true,"data":{"provider":"openai-codex","id":"gpt-5"}}'
        ;;
      *'"get_state"'*)
        printf '%s\n' '{"type":"response","id":"get_state","command":"get_state","success":true,"data":{"messageCount":0,"model":{"provider":"openai-codex","id":"gpt-5"}}}'
        ;;
      *'"prompt"'*)
        printf '%s\n' '{"type":"response","id":"prompt","command":"prompt","success":true,"data":{"disposition":"started"}}'
        if [ "__PROMPT_MODE__" = "tool" ]; then
          printf '%s\n' '{"type":"tool_execution_start","toolCallId":"call-1","toolName":"bash","args":{"command":"ls"}}'
        fi
        if [ "__PROMPT_MODE__" = "text" ]; then
          printf '%s\n' '{"type":"message_end","message":{"role":"assistant","provider":"openai-codex","model":"gpt-5","stopReason":"stop","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"planned answer"}]}}'
          printf '%s\n' '{"type":"agent_settled","aborted":false}'
        fi
        ;;
    esac
  done
fi
"##
    .replace("__VERSION__", version)
    .replace("__AUTH_JSON__", auth_json)
    .replace("__AUTH_EXIT__", &auth_exit.to_string())
    .replace("__PROMPT_MODE__", prompt_mode)
    .replace("__PID_WRITE__", &pid_write);
    write_script(dir, "pi-stub", &script)
}

fn request(prompt: &str, timeout: Duration) -> LlmRequest {
    LlmRequest {
        system_prompt: "system rules".to_owned(),
        user_prompt: prompt.to_owned(),
        json_schema: None,
        timeout,
    }
}

fn wait_for_file(path: &Path, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return text.trim().to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn process_exists(pid: &str) -> bool {
    let output = Command::new("ps")
        .args(["-p", pid, "-o", "stat="])
        .output()
        .expect("run ps");
    output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
}

#[test]
fn pi_version_1_10_is_rejected() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let stub = pi_stub(
        &temp.path,
        "1.10.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"oauth"}"#,
        0,
        "text",
        None,
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let error = provider.probe().expect_err("1.10.0 must be rejected");
    match error {
        LlmError::ProcessFailed(message) => {
            assert!(message.contains("1.10.0"), "{message}");
            assert!(message.contains("1.11.0"), "{message}");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn pi_version_1_12_accepts_rpc_handshake() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"oauth"}"#,
        0,
        "text",
        None,
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let models = provider.probe().expect("probe should succeed");
    assert_eq!(models, vec!["gpt-4".to_owned(), "gpt-5".to_owned()]);
}

#[test]
fn pi_auth_probe_returns_login_hint() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"not_ready","provider":"openai-codex","reason":"credentials_not_configured"}"#,
        1,
        "text",
        None,
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let error = provider.probe().expect_err("probe must require login");
    match error {
        LlmError::AuthRequired {
            adapter,
            login_hint,
        } => {
            assert_eq!(adapter, "pi");
            assert!(login_hint.contains("--agent-dir"), "{login_hint}");
            assert!(
                login_hint.contains("auth login openai-codex"),
                "{login_hint}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn pi_rpc_prompt_stream_parses_answer() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"oauth"}"#,
        0,
        "text",
        None,
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let answer = provider
        .complete(
            "gpt-5",
            request("compile this", Duration::from_secs(10)),
            CancelFlag::default(),
        )
        .expect("prompt should complete");
    assert_eq!(answer, "planned answer");
}

#[test]
fn pi_empty_model_selects_active_or_available_model() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"oauth"}"#,
        0,
        "text",
        None,
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let answer = provider
        .complete(
            "",
            request("compile this", Duration::from_secs(10)),
            CancelFlag::default(),
        )
        .expect("empty model should use active or available model");
    assert_eq!(answer, "planned answer");
}

#[test]
fn pi_rpc_aborts_on_tool_execution_start() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"oauth"}"#,
        0,
        "tool",
        None,
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let started = Instant::now();
    let error = provider
        .complete(
            "gpt-5",
            request("try a tool", Duration::from_secs(10)),
            CancelFlag::default(),
        )
        .expect_err("tool attempt must abort");
    let elapsed = started.elapsed();
    match error {
        LlmError::ProcessFailed(message) => assert!(message.contains("tool"), "{message}"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(elapsed < Duration::from_secs(2), "abort took {elapsed:?}");
}

#[test]
fn pi_cancel_kills_child_without_zombie() {
    let temp = TestDir::new();
    let agent = temp.path.join("agent");
    let pidfile = temp.path.join("pi.pid");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"oauth"}"#,
        0,
        "hang",
        Some(&pidfile),
    );
    let provider = PiProvider::with_binary(&agent, "openai-codex", stub);
    let cancel = CancelFlag::default();
    let worker_cancel = Arc::clone(&cancel);
    let handle = thread::spawn(move || {
        provider.complete(
            "gpt-5",
            request("hang forever", Duration::from_secs(30)),
            worker_cancel,
        )
    });
    let pid = wait_for_file(&pidfile, Duration::from_secs(3));
    thread::sleep(Duration::from_millis(100));
    let cancel_moment = Instant::now();
    cancel.store(true, Ordering::Relaxed);
    let result = handle.join().expect("join worker");
    let elapsed = cancel_moment.elapsed();
    assert!(
        matches!(result, Err(LlmError::ProcessFailed(ref message)) if message.contains("cancel"))
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "cancel cleanup took {elapsed:?}"
    );
    assert!(
        !process_exists(&pid),
        "child process {pid} is still present"
    );
    println!(
        "pi_cancel_cleanup elapsed_ms={:.3} pid={pid}",
        elapsed.as_secs_f64() * 1000.0
    );
}

fn cli_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    write_script(dir, name, body)
}

#[test]
fn cli_429_and_limit_errors_map_to_rate_limited() {
    let temp = TestDir::new();
    let stub_429 = cli_stub(
        &temp.path,
        "cli-429",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.1.0; exit 0; fi\nprintf '%s\\n' 'HTTP 429 Too Many Requests' 'Retry-After: 42' >&2\nexit 1\n",
    );
    let provider = CliProvider::with_binary(CliKind::Claude, stub_429);
    let error = provider
        .complete(
            "default",
            request("hello", Duration::from_secs(5)),
            CancelFlag::default(),
        )
        .expect_err("429 should fail");
    assert_eq!(
        error,
        LlmError::RateLimited {
            retry_after_secs: Some(42)
        }
    );

    let stub_limit = cli_stub(
        &temp.path,
        "cli-limit",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.1.0; exit 0; fi\nprintf '%s\\n' 'usage limit reached, try again in 30 seconds' >&2\nexit 1\n",
    );
    let provider = CliProvider::with_binary(CliKind::Codex, stub_limit);
    let error = provider
        .complete(
            "default",
            request("hello", Duration::from_secs(5)),
            CancelFlag::default(),
        )
        .expect_err("limit should fail");
    assert_eq!(
        error,
        LlmError::RateLimited {
            retry_after_secs: Some(30)
        }
    );
}

#[test]
fn cli_probe_not_installed_and_output_parsing() {
    let temp = TestDir::new();
    let missing = temp.path.join("missing-cli");
    let provider = CliProvider::with_binary(CliKind::Gemini, missing);
    match provider.probe().expect_err("missing binary") {
        LlmError::NotInstalled { adapter } => assert_eq!(adapter, "gemini_cli"),
        other => panic!("unexpected error: {other:?}"),
    }

    let claude = cli_stub(
        &temp.path,
        "claude",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 2.0.0; exit 0; fi\nprintf '%s\\n' '{\"result\":\"claude answer\"}'\n",
    );
    let provider = CliProvider::with_binary(CliKind::Claude, claude);
    assert_eq!(
        provider
            .complete(
                "default",
                request("hi", Duration::from_secs(5)),
                CancelFlag::default()
            )
            .expect("claude parse"),
        "claude answer"
    );

    let codex = cli_stub(
        &temp.path,
        "codex",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.5.0; exit 0; fi\nprintf '%s\\n' '{\"type\":\"thread.started\"}' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"codex answer\"}}'\n",
    );
    let provider = CliProvider::with_binary(CliKind::Codex, codex);
    assert_eq!(
        provider
            .complete(
                "default",
                request("hi", Duration::from_secs(5)),
                CancelFlag::default()
            )
            .expect("codex parse"),
        "codex answer"
    );

    let gemini = cli_stub(
        &temp.path,
        "gemini",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.4.0; exit 0; fi\nprintf '%s\\n' '{\"response\":\"gemini answer\"}'\n",
    );
    let provider = CliProvider::with_binary(CliKind::Gemini, gemini);
    assert_eq!(
        provider
            .complete(
                "default",
                request("hi", Duration::from_secs(5)),
                CancelFlag::default()
            )
            .expect("gemini parse"),
        "gemini answer"
    );

    let auth = cli_stub(
        &temp.path,
        "claude-auth",
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 2.0.0; exit 0; fi\nprintf '%s\\n' 'Not logged in. Run claude login' >&2\nexit 1\n",
    );
    let provider = CliProvider::with_binary(CliKind::Claude, auth);
    match provider
        .complete(
            "default",
            request("hi", Duration::from_secs(5)),
            CancelFlag::default(),
        )
        .expect_err("auth error")
    {
        LlmError::AuthRequired {
            adapter,
            login_hint,
        } => {
            assert_eq!(adapter, "claude_cli");
            assert!(login_hint.contains("claude login"));
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn cli_cancel_kills_child_without_zombie() {
    let temp = TestDir::new();
    let pidfile = temp.path.join("cli.pid");
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.1.0; exit 0; fi\nprintf '%s\\n' \"$$\" > '{}'\nexec /bin/sleep 30\n",
        pidfile.display()
    );
    let stub = cli_stub(&temp.path, "cli-sleep", &body);
    let provider = CliProvider::with_binary(CliKind::Claude, stub);
    let cancel = CancelFlag::default();
    let worker_cancel = Arc::clone(&cancel);
    let handle = thread::spawn(move || {
        provider.complete(
            "default",
            request("sleep", Duration::from_secs(30)),
            worker_cancel,
        )
    });
    let pid = wait_for_file(&pidfile, Duration::from_secs(3));
    let cancel_moment = Instant::now();
    cancel.store(true, Ordering::Relaxed);
    let result = handle.join().expect("join worker");
    let elapsed = cancel_moment.elapsed();
    assert!(matches!(result, Err(LlmError::ProcessFailed(_))));
    assert!(
        elapsed < Duration::from_millis(500),
        "cancel cleanup took {elapsed:?}"
    );
    assert!(
        !process_exists(&pid),
        "child process {pid} is still present"
    );
    println!(
        "cli_cancel_cleanup elapsed_ms={:.3} pid={pid}",
        elapsed.as_secs_f64() * 1000.0
    );
}

fn spawn_http_server(
    status: u16,
    headers: &'static str,
    body: &'static str,
    delay: Duration,
) -> (String, Arc<Mutex<Option<String>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let address = listener.local_addr().expect("local addr");
    let captured = Arc::new(Mutex::new(None));
    let captured_clone = Arc::clone(&captured);
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept mock client");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set read timeout");
        let mut request_bytes = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut buffer).unwrap_or(0);
            if read == 0 {
                break request_bytes.len();
            }
            request_bytes.extend_from_slice(&buffer[..read]);
            if let Some(index) = find_header_end(&request_bytes) {
                break index;
            }
        };
        let header_text = String::from_utf8_lossy(&request_bytes[..header_end]).into_owned();
        let content_length = header_text
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let header_end_bytes = header_end + 4;
        while request_bytes.len() < header_end_bytes + content_length {
            let read = stream.read(&mut buffer).unwrap_or(0);
            if read == 0 {
                break;
            }
            request_bytes.extend_from_slice(&buffer[..read]);
        }
        *captured_clone.lock().expect("lock captured") =
            Some(String::from_utf8_lossy(&request_bytes).into_owned());
        thread::sleep(delay);
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            429 => "Too Many Requests",
            _ => "Error",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });
    (format!("http://{address}"), captured, handle)
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

#[test]
fn http_openai_mock_request_response_and_errors() {
    let (base, captured, server) = spawn_http_server(
        200,
        "",
        r#"{"choices":[{"message":{"content":"hello from http"}}]}"#,
        Duration::ZERO,
    );
    let provider = OpenAiCompatible::new(&base).with_api_key("secret-token");
    let answer = provider
        .complete(
            "gpt-test",
            LlmRequest {
                system_prompt: "system rules".to_owned(),
                user_prompt: "hello".to_owned(),
                json_schema: Some(serde_json::json!({"type": "object"})),
                timeout: Duration::from_secs(5),
            },
            CancelFlag::default(),
        )
        .expect("openai response");
    assert_eq!(answer, "hello from http");
    server.join().expect("join server");
    let raw = captured
        .lock()
        .expect("lock captured")
        .clone()
        .expect("captured request");
    assert!(
        raw.starts_with("POST /v1/chat/completions HTTP/1.1"),
        "{raw}"
    );
    let lower = raw.to_ascii_lowercase();
    assert!(
        lower.contains("authorization: bearer secret-token"),
        "{raw}"
    );
    assert!(raw.contains("\"model\":\"gpt-test\""), "{raw}");
    assert!(raw.contains("\"role\":\"system\""), "{raw}");
    assert!(raw.contains("\"role\":\"user\""), "{raw}");
    assert!(raw.contains("json_object"), "{raw}");

    let (base, _, server) = spawn_http_server(
        429,
        "Retry-After: 7\r\n",
        r#"{"error":{"message":"rate limit exceeded"}}"#,
        Duration::ZERO,
    );
    let provider = OpenAiCompatible::new(&base);
    let error = provider
        .complete(
            "gpt-test",
            request("hello", Duration::from_secs(5)),
            CancelFlag::default(),
        )
        .expect_err("429 should fail");
    assert_eq!(
        error,
        LlmError::RateLimited {
            retry_after_secs: Some(7)
        }
    );
    server.join().expect("join server");

    let (base, _, server) = spawn_http_server(
        401,
        "",
        r#"{"error":{"message":"invalid api key"}}"#,
        Duration::ZERO,
    );
    let provider = OpenAiCompatible::new(&base);
    let error = provider
        .complete(
            "gpt-test",
            request("hello", Duration::from_secs(5)),
            CancelFlag::default(),
        )
        .expect_err("401 should fail");
    assert!(matches!(error, LlmError::AuthRequired { .. }));
    server.join().expect("join server");
}

#[test]
fn http_ollama_mock_request_response() {
    let (base, captured, server) = spawn_http_server(
        200,
        "",
        r#"{"message":{"content":"local answer"}}"#,
        Duration::ZERO,
    );
    let provider = Ollama::new(&base);
    let answer = provider
        .complete(
            "llama3",
            LlmRequest {
                system_prompt: "system rules".to_owned(),
                user_prompt: "hello local".to_owned(),
                json_schema: None,
                timeout: Duration::from_secs(5),
            },
            CancelFlag::default(),
        )
        .expect("ollama response");
    assert_eq!(answer, "local answer");
    server.join().expect("join server");
    let raw = captured
        .lock()
        .expect("lock captured")
        .clone()
        .expect("captured request");
    assert!(raw.starts_with("POST /api/chat HTTP/1.1"), "{raw}");
    assert!(raw.contains("\"model\":\"llama3\""), "{raw}");
    assert!(raw.contains("\"stream\":false"), "{raw}");
    assert!(raw.contains("\"think\":false"), "{raw}");
    assert!(raw.contains("\"role\":\"system\""), "{raw}");
    assert!(raw.contains("\"role\":\"user\""), "{raw}");
}

#[test]
fn http_timeout_returns_timeout() {
    let (base, _, server) = spawn_http_server(
        200,
        "",
        r#"{"choices":[{"message":{"content":"too late"}}]}"#,
        Duration::from_millis(450),
    );
    let provider = OpenAiCompatible::new(&base);
    let started = Instant::now();
    let error = provider
        .complete(
            "gpt-test",
            request("hello", Duration::from_millis(120)),
            CancelFlag::default(),
        )
        .expect_err("slow response must time out");
    let elapsed = started.elapsed();
    assert_eq!(error, LlmError::Timeout);
    assert!(
        elapsed < Duration::from_millis(700),
        "timeout took {elapsed:?}"
    );
    server.join().expect("join server");
    println!(
        "http_timeout elapsed_ms={:.3}",
        elapsed.as_secs_f64() * 1000.0
    );
}

#[test]
fn live_pi_smoke() {
    let pi = PathBuf::from("/Users/developjik/.local/bin/pi");
    if !pi.is_file() {
        eprintln!("skipping live pi smoke: {} not installed", pi.display());
        return;
    }
    let temp = TestDir::new();
    let agent = temp.path.join("isolated-agent");
    let provider = PiProvider::with_binary(&agent, "openai-codex", &pi);

    let probe_start = Instant::now();
    let error = provider
        .probe()
        .expect_err("empty isolated profile must require login");
    let probe_elapsed = probe_start.elapsed();
    match error {
        LlmError::AuthRequired {
            adapter,
            login_hint,
        } => {
            assert_eq!(adapter, "pi");
            assert!(login_hint.contains("--agent-dir"), "{login_hint}");
            assert!(
                login_hint.contains("auth login openai-codex"),
                "{login_hint}"
            );
            assert!(
                login_hint.contains(agent.to_str().expect("utf8 agent path")),
                "{login_hint}"
            );
        }
        other => panic!("unexpected probe error: {other:?}"),
    }

    let state_start = Instant::now();
    let state = provider
        .get_state(CancelFlag::default())
        .expect("empty profile get_state");
    let state_elapsed = state_start.elapsed();
    assert_eq!(state["messageCount"], 0, "{state}");
    println!(
        "live_pi_smoke pi={} probe_ms={:.3} get_state_ms={:.3} messageCount={}",
        pi.display(),
        probe_elapsed.as_secs_f64() * 1000.0,
        state_elapsed.as_secs_f64() * 1000.0,
        state["messageCount"]
    );
}

#[test]
fn pi_api_key_user_profile_is_accepted_and_allows_models_json() {
    let temp = TestDir::new();
    let profile = temp.path.join("user-profile");
    fs::create_dir_all(&profile).expect("create profile");
    fs::write(profile.join("models.json"), "{\"providers\":{}}").expect("write models.json");
    let stub = pi_stub(
        &temp.path,
        "1.12.0",
        r#"{"status":"ready","provider":"openai-codex","authType":"api_key"}"#,
        0,
        "text",
        None,
    );
    let provider = PiProvider::from_user_profile_with_binary(&profile, "openai-codex", stub);
    let models = provider
        .probe()
        .expect("api_key auth and user profile should be accepted");
    assert_eq!(models, vec!["gpt-4".to_owned(), "gpt-5".to_owned()]);
}
