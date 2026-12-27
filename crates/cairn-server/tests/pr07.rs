use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use cairn_core::Vault;
use cairn_core::domain::{
    CitationAnchor, Confidence, Edge, EdgeRel, KnowledgeNode, NodeId, NodeKind, NodeStatus,
    PatchOp, SourceId, TopicSlug, VaultPatch,
};
use cairn_core::gate::normalized_excerpt_hash;
use cairn_core::llm::{CancelFlag, LlmError, LlmProvider, LlmRequest};
use cairn_core::pipeline::{IngestInput, VaultService};
use cairn_server::server;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const TOKEN: &str = "test-session-token";

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cairn-server-pr07-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    fn vault_path(&self) -> PathBuf {
        self.path.join("vault")
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

type Responder = Box<dyn Fn(usize, &LlmRequest) -> Result<String, LlmError> + Send + Sync>;

struct MockLlm {
    calls: Mutex<Vec<LlmRequest>>,
    responder: Responder,
}

impl MockLlm {
    fn new<F>(responder: F) -> Self
    where
        F: Fn(usize, &LlmRequest) -> Result<String, LlmError> + Send + Sync + 'static,
    {
        Self {
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        }
    }
}

impl LlmProvider for MockLlm {
    fn id(&self) -> &'static str {
        "mock"
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        Ok(vec!["mock-model".to_owned()])
    }

    fn complete(
        &self,
        _model: &str,
        req: LlmRequest,
        _cancel: CancelFlag,
    ) -> Result<String, LlmError> {
        let index = {
            let mut calls = self.calls.lock().expect("calls lock");
            let index = calls.len();
            calls.push(req.clone());
            index
        };
        (self.responder)(index, &req)
    }
}

fn mock_service<F>(temp: &TestDir, responder: F) -> VaultService
where
    F: Fn(usize, &LlmRequest) -> Result<String, LlmError> + Send + Sync + 'static,
{
    let root = temp.vault_path();
    VaultService::init(&root, "pr07-vault").expect("init vault");
    let vault = Vault::open(&root).expect("open vault");
    VaultService::with_provider(vault, Box::new(MockLlm::new(responder)))
}

fn source_blocks(prompt: &str) -> Vec<(SourceId, String)> {
    let mut blocks = Vec::new();
    let mut rest = prompt;
    const OPEN: &str = "<source id=\"";
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let Some(quote) = after.find('"') else {
            break;
        };
        let id_str = &after[..quote];
        let after_id = &after[quote + 1..];
        let Some(gt) = after_id.find(">\n") else {
            break;
        };
        let body_start = &after_id[gt + 2..];
        let Some(end) = body_start.find("\n</source>") else {
            break;
        };
        let content = &body_start[..end];
        if let Ok(source_id) = SourceId::parse(id_str) {
            blocks.push((source_id, content.to_owned()));
        }
        rest = &body_start[end + "\n</source>".len()..];
    }
    blocks
}

fn node_for_source(
    source_id: &SourceId,
    content: &str,
    title_override: Option<&str>,
) -> KnowledgeNode {
    let lines: Vec<&str> = content.lines().collect();
    let line_count = lines.len().max(1);
    let anchor = if line_count <= 1 {
        "L1".to_owned()
    } else {
        format!("L1-L{line_count}")
    };
    let excerpt = lines.join("\n");
    let excerpt_hash = normalized_excerpt_hash(&excerpt);
    let derived_title = content
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("Untitled");
    let title = title_override.unwrap_or(derived_title);
    let title: String = title.chars().take(80).collect();
    let summary: String = format!("{title} 요약").chars().take(400).collect();
    KnowledgeNode {
        id: NodeId::new(),
        kind: NodeKind::Decision,
        title,
        summary,
        status: NodeStatus::Active,
        confidence: Confidence::High,
        valid_until: None,
        topics: vec![TopicSlug::parse("inventory-policy").expect("topic")],
        entities: vec!["예약".to_owned()],
        citations: vec![CitationAnchor {
            source_id: source_id.clone(),
            anchor,
            excerpt_hash,
        }],
        links: Vec::new(),
        body: content.to_owned(),
        updated_at: 1_700_000_000,
    }
}

fn patch_for_prompt(req: &LlmRequest) -> Result<String, LlmError> {
    let blocks = source_blocks(&req.user_prompt);
    if blocks.is_empty() {
        return Err(LlmError::InvalidOutput(
            "no source blocks in prompt".to_owned(),
        ));
    }
    let batch_sources: Vec<SourceId> = blocks.iter().map(|(id, _)| id.clone()).collect();
    let ops: Vec<PatchOp> = blocks
        .iter()
        .map(|(id, content)| PatchOp::CreateNode(node_for_source(id, content, None)))
        .collect();
    let patch = VaultPatch {
        batch_sources,
        summary: format!("compile {} source(s)", blocks.len()),
        ops,
    };
    Ok(serde_json::to_string(&patch).expect("serialize patch"))
}

fn first_node_id_from_prompt(prompt: &str) -> Option<NodeId> {
    let start = prompt.find("<node id=\"")? + "<node id=\"".len();
    let rest = &prompt[start..];
    let end = rest.find('"')?;
    NodeId::parse(&rest[..end]).ok()
}

fn answer_responder(_index: usize, req: &LlmRequest) -> Result<String, LlmError> {
    if req
        .user_prompt
        .contains("Compile the following new sources")
    {
        return patch_for_prompt(req);
    }
    if req
        .user_prompt
        .contains("Return only JSON: {\"topic_maps\"")
    {
        return Ok("{\"topic_maps\":[],\"queries\":[]}".to_owned());
    }
    if req.user_prompt.contains("answer_markdown") {
        let Some(node_id) = first_node_id_from_prompt(&req.user_prompt) else {
            return Ok(json!({
                "answer_markdown": "근거를 찾지 못했습니다.",
                "used_nodes": [],
                "gaps": ["no evidence"],
                "trace": {}
            })
            .to_string());
        };
        return Ok(json!({
            "answer_markdown": format!("가용 재고가 부족하면 가용 수량만큼 예약합니다. [1:{node_id}]"),
            "used_nodes": [node_id.as_str()],
            "gaps": [],
            "trace": {"topics": ["inventory-policy"], "search_queries": ["예약"]}
        })
        .to_string());
    }
    Err(LlmError::InvalidOutput(format!(
        "unexpected prompt at call {_index}"
    )))
}

fn conflict_responder(_index: usize, req: &LlmRequest) -> Result<String, LlmError> {
    if req
        .user_prompt
        .contains("Compile the following new sources")
    {
        let blocks = source_blocks(&req.user_prompt);
        if blocks.len() != 2 {
            return patch_for_prompt(req);
        }
        let node_a = node_for_source(&blocks[0].0, &blocks[0].1, Some("정책 A: 부분 예약"));
        let node_b = node_for_source(&blocks[1].0, &blocks[1].1, Some("정책 B: 전량 거절"));
        let patch = VaultPatch {
            batch_sources: vec![blocks[0].0.clone(), blocks[1].0.clone()],
            summary: "conflicting inventory policies".to_owned(),
            ops: vec![
                PatchOp::CreateNode(node_a.clone()),
                PatchOp::CreateNode(node_b.clone()),
                PatchOp::CreateConflict {
                    topic: TopicSlug::parse("inventory-policy").expect("topic"),
                    claim_a: node_a.id.clone(),
                    claim_b: node_b.id.clone(),
                    reason: "재고 부족 시 예약 방식이 서로 모순됨".to_owned(),
                },
            ],
        };
        return Ok(serde_json::to_string(&patch).expect("patch"));
    }
    answer_responder(_index, req)
}

fn request(
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Body>,
    content_type: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("x-cairn-token", token);
    }
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder
        .body(body.unwrap_or_else(Body::empty))
        .expect("request")
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Body>,
    content_type: Option<&str>,
) -> axum::response::Response {
    app.clone()
        .oneshot(request(method, uri, token, body, content_type))
        .await
        .expect("oneshot")
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body bytes");
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn json_response(response: axum::response::Response) -> (StatusCode, Value) {
    let status = response.status();
    let text = body_text(response).await;
    let value: Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("invalid JSON ({error}): {text}"));
    (status, value)
}

fn json_body(value: Value) -> Body {
    Body::from(value.to_string())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {} {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[tokio::test]
async fn missing_or_invalid_token_returns_401_for_all_endpoints() {
    let temp = TestDir::new();
    let service = mock_service(&temp, answer_responder);
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    let cases: Vec<(Method, &str, Option<String>, Option<&str>)> = vec![
        (Method::POST, "/api/session", None, None),
        (Method::GET, "/api/map", None, None),
        (
            Method::POST,
            "/api/ingest",
            Some(json!({"text": "hello", "name": "a.md"}).to_string()),
            Some("application/json"),
        ),
        (
            Method::POST,
            "/api/compile",
            Some(json!({}).to_string()),
            Some("application/json"),
        ),
        (Method::GET, "/api/search?q=예약", None, None),
        (
            Method::POST,
            "/api/ask",
            Some(json!({"question": "질문"}).to_string()),
            Some("application/json"),
        ),
        (Method::GET, "/api/sources/abc/slice?anchor=L1", None, None),
        (Method::GET, "/api/conflicts", None, None),
        (
            Method::POST,
            "/api/conflicts/abc/resolve",
            Some(json!({"choice": "adopt-a"}).to_string()),
            Some("application/json"),
        ),
        (Method::POST, "/api/sync", None, None),
        (Method::GET, "/api/status", None, None),
        (Method::POST, "/api/revert", None, None),
        (Method::GET, "/api/events", None, None),
    ];
    for (method, uri, body, content_type) in cases {
        let response = send(
            &app,
            method.clone(),
            uri,
            None,
            body.clone().map(Body::from),
            content_type,
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "no token {uri}"
        );
        let wrong = send(
            &app,
            method,
            uri,
            Some("wrong-token"),
            body.map(Body::from),
            content_type,
        )
        .await;
        assert_eq!(
            wrong.status(),
            StatusCode::UNAUTHORIZED,
            "wrong token {uri}"
        );
    }

    // Static shell and assets are public and carry no session token.
    let index = send(&app, Method::GET, "/", None, None, None).await;
    assert_eq!(index.status(), StatusCode::OK);
    let headers = index.headers();
    assert!(
        headers
            .get("content-security-policy")
            .is_some_and(|value| value.to_str().unwrap_or("").contains("default-src 'self'")),
        "missing CSP: {headers:?}"
    );
    assert_eq!(
        headers.get("x-frame-options").and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let html = body_text(index).await;
    assert!(html.contains("Cairn"));
    assert!(!html.contains("__CAIRN_TOKEN__"));
    assert!(!html.contains("window.CAIRN_TOKEN"));
    for asset in ["/styles.css", "/app.js", "/favicon.svg"] {
        let response = send(&app, Method::GET, asset, None, None, None).await;
        assert_eq!(response.status(), StatusCode::OK, "asset {asset}");
    }

    // Query-string tokens are not accepted for API authentication.
    let query_attempt = send(
        &app,
        Method::GET,
        &format!("/api/status?token={TOKEN}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(query_attempt.status(), StatusCode::UNAUTHORIZED);

    // Header token can exchange for an HttpOnly session cookie.
    let session = send(&app, Method::POST, "/api/session", Some(TOKEN), None, None).await;
    assert_eq!(session.status(), StatusCode::OK);
    let set_cookie = session
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("set-cookie header")
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"), "cookie: {set_cookie}");
    assert!(
        set_cookie.contains("SameSite=Strict"),
        "cookie: {set_cookie}"
    );
    assert!(set_cookie.contains("Path=/"), "cookie: {set_cookie}");
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();
    let cookie_request = Request::builder()
        .method(Method::GET)
        .uri("/api/status")
        .header(header::COOKIE, cookie_pair)
        .body(Body::empty())
        .expect("cookie request");
    let cookie_response = app
        .clone()
        .oneshot(cookie_request)
        .await
        .expect("cookie oneshot");
    assert_eq!(cookie_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn setup_endpoint_reads_and_updates_vault_toml() {
    let temp = TestDir::new();
    let service = mock_service(&temp, answer_responder);
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    let initial =
        json_response(send(&app, Method::GET, "/api/setup", Some(TOKEN), None, None).await).await;
    assert_eq!(initial.0, StatusCode::OK);
    assert_eq!(initial.1["first_run"], true);
    assert_eq!(initial.1["llm"]["primary_adapter"], "pi");

    let payload = json!({
        "primary_adapter": "ollama",
        "provider": "",
        "model": "qwen3:8b",
        "fallback_adapter": "http",
        "pi_profile": "user",
        "doc_converter": "markitdown",
        "default_language": "ko"
    });
    let saved = json_response(
        send(
            &app,
            Method::POST,
            "/api/setup",
            Some(TOKEN),
            Some(json_body(payload)),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(saved.0, StatusCode::OK);
    assert_eq!(saved.1["restart_required"], true);
    let config_text = fs::read_to_string(temp.vault_path().join("vault.toml")).expect("vault.toml");
    assert!(
        config_text.contains("primary_adapter = \"ollama\""),
        "{config_text}"
    );
    assert!(
        config_text.contains("model = \"qwen3:8b\""),
        "{config_text}"
    );
    assert!(
        config_text.contains("fallback_adapter = \"http\""),
        "{config_text}"
    );
    assert!(
        config_text.contains("doc_converter = \"markitdown\""),
        "{config_text}"
    );

    let bad = json!({
        "primary_adapter": "unsupported",
        "provider": "",
        "model": "",
        "fallback_adapter": "",
        "pi_profile": "isolated",
        "doc_converter": "",
        "default_language": "ko"
    });
    let rejected = send(
        &app,
        Method::POST,
        "/api/setup",
        Some(TOKEN),
        Some(json_body(bad)),
        Some("application/json"),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn full_http_flow_ingest_compile_map_ask_slice_conflicts_sync_revert() {
    let temp = TestDir::new();
    let service = mock_service(&temp, answer_responder);
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    let status =
        json_response(send(&app, Method::GET, "/api/status", Some(TOKEN), None, None).await).await;
    assert_eq!(status.0, StatusCode::OK);
    assert_eq!(status.1["node_count"], 0);
    assert_eq!(status.1["llm_adapter"], "mock");

    // JSON text ingest.
    let text_ingest = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(json!({
                "name": "예약정책.md",
                "text": "# 주문 부분 예약 정책\n\n가용 재고가 부족하면 가용 수량만큼 먼저 예약한다.\n"
            }))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(text_ingest.0, StatusCode::OK);
    assert_eq!(text_ingest.1["queued"], true);
    assert!(text_ingest.1["run_id"].as_str().is_some());
    let text_source = text_ingest.1["source"]["id"]
        .as_str()
        .expect("source id")
        .to_owned();

    // Multipart file upload ingest.
    let boundary = "----KSBoundaryPR07";
    let upload_body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"upload.md\"\r\nContent-Type: text/markdown\r\n\r\n# 업로드 문서\n\n업로드된 예약 규칙입니다.\n\r\n--{boundary}--\r\n"
    );
    let upload = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(Body::from(upload_body)),
            Some(&format!("multipart/form-data; boundary={boundary}")),
        )
        .await,
    )
    .await;
    assert_eq!(upload.0, StatusCode::OK);
    assert_eq!(upload.1["queued"], true);
    assert_eq!(upload.1["source"]["original_name"], "upload.md");
    let upload_source = upload.1["source"]["id"]
        .as_str()
        .expect("upload id")
        .to_owned();

    // Arbitrary local path ingest is rejected by the HTTP API.
    let path_doc = temp.path.join("path-doc.md");
    fs::write(
        &path_doc,
        "# 경로 문서\n\n파일 경로로 수집한 예약 정책입니다.\n",
    )
    .expect("write path doc");
    let path_rejected = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(json!({"path": path_doc.display().to_string()}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(path_rejected.0, StatusCode::BAD_REQUEST);
    // The CLI reads local files itself and sends their named text content.
    let path_ingest = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(json!({
                "name": "path-doc.md",
                "text": "# 경로 문서\n\n파일 경로로 수집한 예약 정책입니다.\n"
            }))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(path_ingest.0, StatusCode::OK);
    assert_eq!(path_ingest.1["queued"], true);
    assert_eq!(path_ingest.1["source"]["original_name"], "path-doc.md");

    // Compile 3 sources into one batch.
    let compile = json_response(
        send(
            &app,
            Method::POST,
            "/api/compile",
            Some(TOKEN),
            Some(json_body(json!({}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(compile.0, StatusCode::OK);
    assert_eq!(compile.1["batches"].as_array().expect("batches").len(), 1);
    assert_eq!(compile.1["summary"]["added"], 3);
    assert_eq!(compile.1["summary"]["conflicts"], 0);
    assert!(compile.1["summary"]["commit"].as_str().is_some());
    assert_eq!(compile.1["remaining_pending"], 0);

    // Map endpoint and topic view.
    let map =
        json_response(send(&app, Method::GET, "/api/map", Some(TOKEN), None, None).await).await;
    assert_eq!(map.0, StatusCode::OK);
    assert!(
        map.1["root"]
            .as_str()
            .unwrap_or("")
            .contains("Knowledge Map")
    );
    let topics = map.1["topics"].as_array().expect("topics");
    assert_eq!(topics.len(), 1);
    assert_eq!(topics[0]["slug"], "inventory-policy");
    assert_eq!(topics[0]["node_count"], 3);
    let nodes = map.1["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 3);
    let topic = json_response(
        send(
            &app,
            Method::GET,
            "/api/map?topic=inventory-policy",
            Some(TOKEN),
            None,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(topic.0, StatusCode::OK);
    assert!(
        topic.1["topic_content"]
            .as_str()
            .expect("topic content")
            .contains("inventory-policy")
    );

    // Deterministic search.
    let search = json_response(
        send(
            &app,
            Method::GET,
            "/api/search?q=예약",
            Some(TOKEN),
            None,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(search.0, StatusCode::OK);
    assert!(!search.1["hits"].as_array().expect("hits").is_empty());

    // Ask with trace.
    let ask = json_response(
        send(
            &app,
            Method::POST,
            "/api/ask",
            Some(TOKEN),
            Some(json_body(
                json!({"question": "주문 부분 예약 정책은 무엇인가?"}),
            )),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(ask.0, StatusCode::OK);
    let answer = ask.1["answer_markdown"].as_str().expect("answer");
    assert!(
        answer.contains("[1:"),
        "answer missing citation badge: {answer}"
    );
    assert!(!ask.1["used_nodes"].as_array().expect("used").is_empty());
    assert!(
        !ask.1["trace"]["read_nodes"]
            .as_array()
            .expect("read")
            .is_empty()
    );
    assert!(
        !ask.1["trace"]["search_queries"]
            .as_array()
            .expect("queries")
            .is_empty()
    );
    assert!(ask.1["gaps"].as_array().expect("gaps").is_empty());

    // Source slice.
    let node = &nodes[0];
    let node_id = node["id"].as_str().expect("node id");
    let citation = &node["citations"][0];
    let source_id = citation["source_id"].as_str().expect("citation source");
    let anchor = citation["anchor"].as_str().expect("citation anchor");
    let slice = json_response(
        send(
            &app,
            Method::GET,
            &format!("/api/sources/{source_id}/slice?anchor={anchor}"),
            Some(TOKEN),
            None,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(slice.0, StatusCode::OK);
    assert_eq!(slice.1["source_id"], source_id);
    assert_eq!(slice.1["matches_citations"], true);
    assert!(!slice.1["excerpt"].as_str().expect("excerpt").is_empty());
    assert!(node_id.len() == 26);

    let conflicts =
        json_response(send(&app, Method::GET, "/api/conflicts", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(conflicts.0, StatusCode::OK);
    assert_eq!(conflicts.1["total"], 0);

    // Loopback URL ingest is blocked, then a named text source is compiled.
    let body = "# URL 문서\n\nURL로 가져온 예약 안내입니다.\n";
    let blocked_url = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(json!({"url": "http://127.0.0.1:9/notes.md"}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(blocked_url.0, StatusCode::BAD_REQUEST);
    assert!(
        blocked_url.1["error"]
            .as_str()
            .unwrap_or("")
            .contains("blocked")
    );
    let url_ingest = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(json!({
                "name": "url-notes.md",
                "text": body
            }))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(url_ingest.0, StatusCode::OK);
    assert_eq!(url_ingest.1["queued"], true);
    let url_source = url_ingest.1["source"]["id"]
        .as_str()
        .expect("url source")
        .to_owned();
    assert_ne!(url_source, text_source);
    assert_ne!(upload_source, url_source);

    let source_count_before_revert = fs::read_dir(temp.vault_path().join("sources"))
        .expect("sources dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .count();
    let compile2 =
        json_response(send(&app, Method::POST, "/api/compile", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(compile2.0, StatusCode::OK);
    assert_eq!(compile2.1["summary"]["added"], 1);

    // Git sync against a local bare remote.
    let bare = temp.path.join("remote.git");
    let bare_str = bare.display().to_string();
    let init_bare = Command::new("git")
        .args(["init", "--bare", "--quiet", &bare_str])
        .output()
        .expect("git init bare");
    assert!(init_bare.status.success());
    let vault_root = temp.vault_path();
    git(&vault_root, &["remote", "add", "origin", &bare_str]);
    let sync =
        json_response(send(&app, Method::POST, "/api/sync", Some(TOKEN), None, None).await).await;
    assert_eq!(sync.0, StatusCode::OK);
    assert_eq!(sync.1["pushed"], true);
    assert_eq!(sync.1["worktree_clean"], true);

    // One-click revert of the last compile batch.
    let revert =
        json_response(send(&app, Method::POST, "/api/revert", Some(TOKEN), None, None).await).await;
    assert_eq!(revert.0, StatusCode::OK);
    assert_eq!(revert.1["reverted_commit"], compile2.1["summary"]["commit"]);
    assert!(revert.1["revert_commit"].as_str().is_some());
    let status_after =
        json_response(send(&app, Method::GET, "/api/status", Some(TOKEN), None, None).await).await;
    assert_eq!(status_after.1["node_count"], 3);
    let source_count_after_revert = fs::read_dir(temp.vault_path().join("sources"))
        .expect("sources dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(source_count_before_revert, source_count_after_revert);
    // A second revert rolls back the previous compile batch and still keeps sources.
    let second_revert =
        json_response(send(&app, Method::POST, "/api/revert", Some(TOKEN), None, None).await).await;
    assert_eq!(second_revert.0, StatusCode::OK);
    let status_after_second =
        json_response(send(&app, Method::GET, "/api/status", Some(TOKEN), None, None).await).await;
    assert_eq!(status_after_second.1["node_count"], 0);
    let source_count_after_second = fs::read_dir(temp.vault_path().join("sources"))
        .expect("sources dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(source_count_before_revert, source_count_after_second);
    let third_revert =
        json_response(send(&app, Method::POST, "/api/revert", Some(TOKEN), None, None).await).await;
    assert_eq!(third_revert.0, StatusCode::BAD_REQUEST);
    assert!(
        third_revert.1["error"]
            .as_str()
            .unwrap_or("")
            .contains("no compile batch")
    );
}

#[tokio::test]
async fn conflicts_resolve_and_sse_emits_four_stage_events() {
    let temp = TestDir::new();
    let service = mock_service(&temp, conflict_responder);
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    // Open the SSE stream before triggering ingest + compile.
    let sse_response = send(&app, Method::GET, "/api/events", Some(TOKEN), None, None).await;
    assert_eq!(sse_response.status(), StatusCode::OK);
    let mut stream = sse_response.into_body().into_data_stream();

    // Two conflicting sources.
    let ingest_a = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(
                json!({"name": "a.md", "text": "# 정책 A\n\n가용 수량만 먼저 예약한다.\n"}),
            )),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(ingest_a.0, StatusCode::OK);
    let ingest_b = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(json!({"name": "b.md", "text": "# 정책 B\n\n재고가 부족하면 주문 전체를 거절한다.\n"}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(ingest_b.0, StatusCode::OK);

    let compile =
        json_response(send(&app, Method::POST, "/api/compile", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(compile.0, StatusCode::OK);
    assert_eq!(compile.1["summary"]["conflicts"], 1);
    assert_eq!(compile.1["summary"]["added"], 2);

    let mut buffer = String::new();
    let mut events: Vec<Value> = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("SSE event timeout");
        let Some(chunk) = next else {
            break;
        };
        let chunk = chunk.expect("SSE chunk");
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(index) = buffer.find("\n\n") {
            let block = buffer[..index].to_owned();
            buffer = buffer[index + 2..].to_owned();
            for line in block.lines() {
                if let Some(data) = line.strip_prefix("data:")
                    && let Ok(value) = serde_json::from_str::<Value>(data.trim())
                {
                    events.push(value);
                }
            }
        }
        if events.iter().any(|event| event["type"] == "complete") {
            break;
        }
    }

    let stage_events: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "stage")
        .collect();
    let stages: std::collections::BTreeSet<u64> = stage_events
        .iter()
        .filter_map(|event| event["stage"].as_u64())
        .collect();
    assert_eq!(
        stages.into_iter().collect::<Vec<_>>(),
        vec![1, 2, 3, 4],
        "missing pipeline stages in SSE: {events:?}"
    );
    let keys: std::collections::BTreeSet<String> = stage_events
        .iter()
        .filter_map(|event| event["key"].as_str().map(str::to_owned))
        .collect();
    for expected in [
        "source_hash_saved",
        "ai_patch_generation",
        "commit_gate_validation",
        "git_commit",
    ] {
        assert!(
            keys.contains(expected),
            "missing SSE key {expected}: {events:?}"
        );
    }
    assert!(events.iter().any(|event| event["type"] == "complete"));
    assert!(
        stage_events.iter().any(|event| {
            event["stage"] == 2
                && event["status"] == "running"
                && event["message"].as_str().unwrap_or("").contains("배치")
        }),
        "expected per-batch progress event: {events:?}"
    );

    // Conflicts include claim excerpts.
    let conflicts =
        json_response(send(&app, Method::GET, "/api/conflicts", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(conflicts.0, StatusCode::OK);
    assert_eq!(conflicts.1["open"].as_array().expect("open").len(), 1);
    let conflict_id = conflicts.1["open"][0]["conflict"]["id"]
        .as_str()
        .expect("conflict id")
        .to_owned();
    let claim_a = conflicts.1["open"][0]["conflict"]["claim_a"]
        .as_str()
        .expect("claim a")
        .to_owned();
    let claims = conflicts.1["claims"].as_object().expect("claims");
    assert!(claims.contains_key(&claim_a));
    assert!(
        !claims[&claim_a]["excerpts"][0]["excerpt"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );

    // Invalid choice rejected.
    let invalid = send(
        &app,
        Method::POST,
        &format!("/api/conflicts/{conflict_id}/resolve"),
        Some(TOKEN),
        Some(json_body(json!({"choice": "nonsense"}))),
        Some("application/json"),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

    // Adopt A resolves and supersedes the loser.
    let resolved = json_response(
        send(
            &app,
            Method::POST,
            &format!("/api/conflicts/{conflict_id}/resolve"),
            Some(TOKEN),
            Some(json_body(json!({"choice": "adopt-a"}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(resolved.0, StatusCode::OK);
    assert_eq!(resolved.1["conflict"]["state"], "resolved");
    assert!(resolved.1["commit"].as_str().is_some());

    let after =
        json_response(send(&app, Method::GET, "/api/conflicts", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(after.1["open"].as_array().expect("open").len(), 0);
    assert_eq!(after.1["resolved"].as_array().expect("resolved").len(), 1);
    let status =
        json_response(send(&app, Method::GET, "/api/status", Some(TOKEN), None, None).await).await;
    assert_eq!(status.1["open_conflicts"], 0);
    let map =
        json_response(send(&app, Method::GET, "/api/map", Some(TOKEN), None, None).await).await;
    assert_eq!(map.1["open_conflicts"], 0);
}

#[test]
fn cairnd_starts_loopback_server_and_prints_token_url() {
    let temp = TestDir::new();
    let vault = temp.vault_path();
    let vault_str = vault.display().to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cairnd"))
        .args(["--no-open", "--port", "0", "--vault", &vault_str])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cairnd");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = std::io::BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read url line");
    let url = line.trim();
    assert!(
        url.starts_with("http://127.0.0.1:"),
        "unexpected url: {url}"
    );
    assert!(
        !url.contains("?token="),
        "session token must not be in a query string: {url}"
    );
    let (base, token) = url.split_once("/#token=").expect("url fragment");
    let port: u16 = base
        .rsplit(':')
        .next()
        .expect("port")
        .parse()
        .expect("port number");

    let index = http_get(port, "/");
    assert!(
        index.starts_with("HTTP/1.1 200") || index.starts_with("HTTP/1.0 200"),
        "index response: {index}"
    );
    let query_attempt = http_get(port, &format!("/api/status?token={token}"));
    assert!(
        query_attempt.starts_with("HTTP/1.1 401") || query_attempt.starts_with("HTTP/1.0 401"),
        "query token must be rejected: {query_attempt}"
    );
    let authorized = http_get_with_header(port, "/api/status", &format!("X-Cairn-Token: {token}"));
    assert!(
        authorized.starts_with("HTTP/1.1 200") || authorized.starts_with("HTTP/1.0 200"),
        "status response: {authorized}"
    );
    let unauthorized = http_get(port, "/api/status");
    assert!(
        unauthorized.starts_with("HTTP/1.1 401") || unauthorized.starts_with("HTTP/1.0 401"),
        "unauthorized response: {unauthorized}"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn multipart_upload_rejects_non_utf8_and_allows_large_text() {
    let temp = TestDir::new();
    let service = mock_service(&temp, answer_responder);
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    let boundary = "----KSBoundaryInvalidUtf8";
    let mut invalid = Vec::new();
    invalid.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"broken.md\"\r\nContent-Type: text/markdown\r\n\r\n"
        )
        .as_bytes(),
    );
    invalid.extend_from_slice(&[0xff, 0xfe, 0x00]);
    invalid.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = send(
        &app,
        Method::POST,
        "/api/ingest",
        Some(TOKEN),
        Some(Body::from(invalid)),
        Some(&format!("multipart/form-data; boundary={boundary}")),
    )
    .await;
    let (status, body) = json_response(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("UTF-8"),
        "body={body}"
    );

    let large_boundary = "----KSBoundaryLargeUpload";
    let payload = format!("# 큰 문서\n\n{}", "예약 정책 ".repeat(400_000));
    let large_body = format!(
        "--{large_boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"large.md\"\r\nContent-Type: text/markdown\r\n\r\n{payload}\r\n--{large_boundary}--\r\n"
    );
    assert!(large_body.len() > 2 * 1024 * 1024);
    let response = send(
        &app,
        Method::POST,
        "/api/ingest",
        Some(TOKEN),
        Some(Body::from(large_body)),
        Some(&format!("multipart/form-data; boundary={large_boundary}")),
    )
    .await;
    let (status, body) = json_response(response).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(body["queued"], true);
    assert_eq!(body["source"]["original_name"], "large.md");
}

fn http_get(port: u16, path: &str) -> String {
    http_get_with_optional_header(port, path, None)
}

fn http_get_with_header(port: u16, path: &str, header_line: &str) -> String {
    http_get_with_optional_header(port, path, Some(header_line))
}

fn http_get_with_optional_header(port: u16, path: &str, header_line: Option<&str>) -> String {
    use std::net::TcpStream;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let extra = header_line
        .map(|line| format!("{line}\r\n"))
        .unwrap_or_default();
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{extra}\r\n");
    stream.write_all(request.as_bytes()).expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}

struct SlowLlm {
    started: Arc<AtomicBool>,
}

impl LlmProvider for SlowLlm {
    fn id(&self) -> &'static str {
        "slow"
    }

    fn probe(&self) -> Result<Vec<String>, LlmError> {
        Ok(vec!["slow-model".to_owned()])
    }

    fn complete(
        &self,
        _model: &str,
        _req: LlmRequest,
        cancel: CancelFlag,
    ) -> Result<String, LlmError> {
        self.started.store(true, Ordering::SeqCst);
        for _ in 0..200 {
            if cancel.load(Ordering::SeqCst) {
                return Err(LlmError::ProcessFailed("cancelled".to_owned()));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(LlmError::Timeout)
    }
}

#[tokio::test]
async fn compile_cancel_keeps_source_pending_and_reads_are_not_blocked() {
    let temp = TestDir::new();
    let root = temp.vault_path();
    Vault::init(&root, "pr07-cancel").expect("init vault");
    let vault = Vault::open(&root).expect("open vault");
    let started = Arc::new(AtomicBool::new(false));
    let service = VaultService::with_provider(
        vault,
        Box::new(SlowLlm {
            started: Arc::clone(&started),
        }),
    );
    service
        .vault_ingest(&IngestInput::Text {
            name: "slow.md".to_owned(),
            text: "# 느린 문서\n\n예약 정책 한 줄\n".to_owned(),
        })
        .expect("ingest");
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    let compile_app = app.clone();
    let compile_task = tokio::spawn(async move {
        let response = send(
            &compile_app,
            Method::POST,
            "/api/compile",
            Some(TOKEN),
            Some(json_body(json!({"run_id": "run-cancel-test"}))),
            Some("application/json"),
        )
        .await;
        json_response(response).await
    });

    for _ in 0..200 {
        if started.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        started.load(Ordering::SeqCst),
        "slow provider did not start"
    );

    let map = tokio::time::timeout(
        Duration::from_secs(2),
        send(&app, Method::GET, "/api/map", Some(TOKEN), None, None),
    )
    .await
    .expect("map must not wait for compile");
    assert_eq!(map.status(), StatusCode::OK);

    let cancel = json_response(
        send(
            &app,
            Method::POST,
            "/api/compile/cancel",
            Some(TOKEN),
            Some(json_body(json!({"run_id": "run-cancel-test"}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(cancel.0, StatusCode::OK);
    assert_eq!(cancel.1["cancelled"], true);

    let (status, body) = tokio::time::timeout(Duration::from_secs(5), compile_task)
        .await
        .expect("compile finishes after cancel")
        .expect("compile task join");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cancelled"], true);
    assert_eq!(body["batches"][0]["status"], "failed");
    assert!(
        body["batches"][0]["error"]
            .as_str()
            .unwrap_or("")
            .contains("취소")
    );

    let status =
        json_response(send(&app, Method::GET, "/api/status", Some(TOKEN), None, None).await).await;
    assert_eq!(status.0, StatusCode::OK);
    assert_eq!(status.1["pending_queue"], 1);
    assert_eq!(
        status.1["failed_queue"].as_array().expect("failed").len(),
        0
    );
}

#[tokio::test]
async fn queue_retry_and_discard_endpoints_manage_failed_sources() {
    let temp = TestDir::new();
    let service = mock_service(&temp, |_index, req| {
        let blocks = source_blocks(&req.user_prompt);
        if blocks
            .iter()
            .any(|(_, content)| content.to_lowercase().contains("bad"))
        {
            Ok("not json at all".to_owned())
        } else {
            patch_for_prompt(req)
        }
    });
    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);

    let ingest = json_response(
        send(
            &app,
            Method::POST,
            "/api/ingest",
            Some(TOKEN),
            Some(json_body(
                json!({"name": "bad.md", "text": "# 나쁜 문서\n\nbad\n"}),
            )),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(ingest.0, StatusCode::OK);
    let source_id = ingest.1["sources"][0]["id"]
        .as_str()
        .expect("source id")
        .to_owned();

    let compile =
        json_response(send(&app, Method::POST, "/api/compile", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(compile.0, StatusCode::OK);
    assert_eq!(compile.1["batches"][0]["status"], "failed");

    let status =
        json_response(send(&app, Method::GET, "/api/status", Some(TOKEN), None, None).await).await;
    assert_eq!(status.1["pending_queue"], 1);
    assert_eq!(
        status.1["failed_queue"].as_array().expect("failed").len(),
        1
    );
    assert_eq!(status.1["failed_queue"][0]["source_id"], source_id.as_str());
    assert_eq!(status.1["failed_queue"][0]["attempts"], 1);

    let retried = json_response(
        send(
            &app,
            Method::POST,
            "/api/queue/retry",
            Some(TOKEN),
            Some(json_body(json!({"source_id": source_id}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(retried.0, StatusCode::OK);
    assert_eq!(retried.1["affected"][0], source_id.as_str());
    assert_eq!(retried.1["pending_queue"], 1);
    assert_eq!(
        retried.1["failed_queue"].as_array().expect("failed").len(),
        0
    );

    let compile_again =
        json_response(send(&app, Method::POST, "/api/compile", Some(TOKEN), None, None).await)
            .await;
    assert_eq!(compile_again.1["batches"][0]["status"], "failed");

    let discarded = json_response(
        send(
            &app,
            Method::POST,
            "/api/queue/discard",
            Some(TOKEN),
            Some(json_body(json!({"source_id": source_id}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(discarded.0, StatusCode::OK);
    assert_eq!(discarded.1["affected"][0], source_id.as_str());
    assert_eq!(discarded.1["pending_queue"], 0);
    assert_eq!(
        discarded.1["failed_queue"]
            .as_array()
            .expect("failed")
            .len(),
        0
    );

    let missing = send(
        &app,
        Method::POST,
        "/api/queue/discard",
        Some(TOKEN),
        Some(json_body(json!({"source_id": source_id}))),
        Some("application/json"),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn map_exposes_backlinks_and_unlinked_mentions_and_recover_endpoint_commits() {
    let temp = TestDir::new();
    let service = mock_service(&temp, |_index, _req| Ok("{}".to_owned()));
    let root = temp.vault_path();
    let vault = service.vault();
    let source = vault
        .ingest_source("relations.md", b"# relations\n\nbody\n", 1)
        .expect("ingest source");
    let mut node_a = node_for_source(
        &source.id,
        "# 예약 정책\n\n예약 정책 요약",
        Some("예약 정책"),
    );
    let mut node_b = node_for_source(
        &source.id,
        "# 반품 정책\n\n반품 정책 요약",
        Some("반품 정책"),
    );
    node_a.links = vec![Edge {
        target: node_b.id.clone(),
        rel: EdgeRel::Supports,
    }];
    node_b.body = format!("반품 정책은 {}와 함께 검토한다.", node_a.title);
    vault.write_node(&node_a).expect("write node a");
    vault.write_node(&node_b).expect("write node b");
    assert!(vault_status_dirty(&root));

    let state = server::AppState::new(service, TOKEN);
    let app = server::router(state);
    let recovered = json_response(
        send(
            &app,
            Method::POST,
            "/api/recover",
            Some(TOKEN),
            Some(json_body(json!({}))),
            Some("application/json"),
        )
        .await,
    )
    .await;
    assert_eq!(recovered.0, StatusCode::OK);
    assert_eq!(recovered.1["recovered"], true);
    assert!(recovered.1["commit"].as_str().is_some());
    assert!(!vault_status_dirty(&root));

    let map = json_response(
        send(
            &app,
            Method::GET,
            "/api/map?topic=inventory-policy",
            Some(TOKEN),
            None,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(map.0, StatusCode::OK);
    let backlinks = map.1["backlinks"][node_b.id.as_str()]
        .as_array()
        .expect("backlinks for node b");
    assert!(
        backlinks
            .iter()
            .any(|item| item["node_id"] == node_a.id.as_str() && item["rel"] == "supports"),
        "backlinks: {backlinks:?}"
    );
    let mentions = map.1["unlinked_mentions"][node_b.id.as_str()]
        .as_array()
        .expect("mentions for node b");
    assert!(
        mentions
            .iter()
            .any(|item| item["node_id"] == node_a.id.as_str()),
        "mentions: {mentions:?}"
    );
}

fn vault_status_dirty(root: &Path) -> bool {
    !cairn_core::git::porcelain_status(root)
        .expect("status")
        .is_empty()
}
