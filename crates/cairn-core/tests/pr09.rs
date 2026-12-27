use cairn_core::Vault;
use cairn_core::agent::{
    AgentError, AgentLock, Backoff, HealthStatus, WatchOptions, check_health, run_agent,
};
use cairn_core::domain::{
    CitationAnchor, Confidence, KnowledgeNode, NodeId, NodeKind, NodeStatus, PatchOp, SourceId,
    TopicSlug, VaultPatch,
};
use cairn_core::gate::normalized_excerpt_hash;
use cairn_core::llm::{CancelFlag, LlmError, LlmProvider, LlmRequest};
use cairn_core::pipeline::{IngestInput, VaultService, vault_ask_multi, vault_search_readonly};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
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
            .expect("system time is after epoch")
            .as_nanos();
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cairn-core-pr09-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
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
    calls: Arc<Mutex<Vec<LlmRequest>>>,
    responder: Responder,
}

impl MockLlm {
    fn new<F>(responder: F) -> Self
    where
        F: Fn(usize, &LlmRequest) -> Result<String, LlmError> + Send + Sync + 'static,
    {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            responder: Box::new(responder),
        }
    }

    fn calls(&self) -> Arc<Mutex<Vec<LlmRequest>>> {
        Arc::clone(&self.calls)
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
    valid_until: Option<&str>,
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
    let title = content
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("Untitled");
    let title: String = title.chars().take(80).collect();
    let summary: String = format!("{title} summary").chars().take(400).collect();
    KnowledgeNode {
        id: NodeId::new(),
        kind: NodeKind::Decision,
        title,
        summary,
        status: NodeStatus::Active,
        confidence: Confidence::High,
        valid_until: valid_until.map(str::to_owned),
        topics: vec![TopicSlug::parse("general").expect("topic")],
        entities: vec!["지식".to_owned()],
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

fn patch_for_prompt(req: &LlmRequest, valid_until: Option<&str>) -> Result<String, LlmError> {
    let blocks = source_blocks(&req.user_prompt);
    if blocks.is_empty() {
        return Err(LlmError::InvalidOutput(
            "no source blocks in prompt".to_owned(),
        ));
    }
    let batch_sources: Vec<SourceId> = blocks.iter().map(|(id, _)| id.clone()).collect();
    let ops: Vec<PatchOp> = blocks
        .iter()
        .map(|(id, content)| PatchOp::CreateNode(node_for_source(id, content, valid_until)))
        .collect();
    let patch = VaultPatch {
        batch_sources,
        summary: format!("compile {} source(s)", blocks.len()),
        ops,
    };
    Ok(serde_json::to_string(&patch).expect("serialize patch"))
}

fn answer_node_ids(prompt: &str) -> Vec<NodeId> {
    let mut ids = Vec::new();
    let mut rest = prompt;
    const OPEN: &str = "<node id=\"";
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        if let Ok(id) = NodeId::parse(&after[..end])
            && !ids.contains(&id)
        {
            ids.push(id);
        }
        rest = &after[end + 1..];
    }
    ids
}

fn full_responder(_index: usize, req: &LlmRequest) -> Result<String, LlmError> {
    if req
        .user_prompt
        .contains("Compile the following new sources")
    {
        return patch_for_prompt(req, None);
    }
    if req
        .user_prompt
        .contains("Return only JSON: {\"topic_maps\"")
    {
        return Ok("{\"topic_maps\":[],\"queries\":[]}".to_owned());
    }
    if req.user_prompt.contains("answer_markdown") {
        let ids = answer_node_ids(&req.user_prompt);
        let used: Vec<String> = ids.iter().map(|id| id.as_str().to_owned()).collect();
        let answer = serde_json::json!({
            "answer_markdown": format!("여러 저장소 근거를 확인했습니다. [1:{}]", used.first().cloned().unwrap_or_default()),
            "used_nodes": used,
            "gaps": [],
            "trace": {}
        });
        return Ok(answer.to_string());
    }
    Err(LlmError::InvalidOutput(format!(
        "unexpected prompt: {}",
        req.user_prompt.chars().take(80).collect::<String>()
    )))
}

fn count_nodes(vault_root: &Path) -> usize {
    let nodes_dir = vault_root.join("nodes");
    fs::read_dir(nodes_dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    entry
                        .path()
                        .extension()
                        .and_then(|value| value.to_str())
                        .is_some_and(|ext| ext == "md")
                })
                .count()
        })
        .unwrap_or(0)
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn snapshot_dir(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, current: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if let Ok(bytes) = fs::read(&path) {
                let relative = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
                out.insert(relative, bytes);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn watcher_debounces_three_files_into_single_batch_compile() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let provider = MockLlm::new(full_responder);
    let calls = provider.calls();
    let vault = Vault::init(&vault_root, "agent-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));
    let watch_dir = temp.path.join("watch");
    fs::create_dir_all(&watch_dir).expect("create watch dir");

    let options = WatchOptions {
        watch_dir: Some(watch_dir.clone()),
        interval_ms: 20,
        debounce_ms: 180,
        backoff_base_ms: 20,
        backoff_max_ms: 100,
        health_interval_ms: 10_000,
    };
    let cancel = CancelFlag::default();
    let cancel_thread = cancel.clone();
    let handle = thread::spawn(move || run_agent(&service, &options, cancel_thread));

    assert!(
        wait_until(Duration::from_secs(2), || {
            vault_root.join(".cairn").join("agent.lock").is_file()
        }),
        "agent lock should be acquired"
    );

    for index in 0..3 {
        let path = watch_dir.join(format!("doc-{index}.md"));
        fs::write(
            &path,
            format!("# 문서 {index}\n\n예약 정책 배치 테스트 내용 {index}\n"),
        )
        .expect("write watched doc");
        thread::sleep(Duration::from_millis(30));
    }

    assert!(
        wait_until(Duration::from_secs(6), || count_nodes(&vault_root) == 3),
        "all three files should compile into nodes"
    );
    assert!(
        vault_root.join(".cairn").join("agent.lock").is_file(),
        "lock remains while agent runs"
    );

    cancel.store(true, Ordering::Relaxed);
    let report = handle.join().expect("join agent").expect("agent ok");
    assert!(!vault_root.join(".cairn").join("agent.lock").exists());
    assert_eq!(report.sources_ingested, 3);
    assert_eq!(report.batches_compiled, 1);
    assert_eq!(report.sources_compiled, 3);
    assert!(report.commits >= 1);

    let compile_calls = calls
        .lock()
        .expect("calls lock")
        .iter()
        .filter(|req| {
            req.user_prompt
                .contains("Compile the following new sources")
        })
        .count();
    assert_eq!(
        compile_calls, 1,
        "three files in one quiet window must trigger one batch compile call"
    );
    let leftovers: Vec<_> = fs::read_dir(&watch_dir)
        .expect("read watch dir")
        .filter_map(|entry| entry.ok())
        .collect();
    assert_eq!(
        leftovers.len(),
        3,
        "external watched files must be preserved after ingest"
    );
}

#[test]
fn watcher_consumes_files_dropped_into_default_inbox() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let provider = MockLlm::new(full_responder);
    let vault = Vault::init(&vault_root, "agent-inbox-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));
    let inbox = vault_root.join("inbox");
    let options = WatchOptions {
        watch_dir: None,
        interval_ms: 20,
        debounce_ms: 80,
        backoff_base_ms: 20,
        backoff_max_ms: 100,
        health_interval_ms: 10_000,
    };
    let cancel = CancelFlag::default();
    let cancel_thread = cancel.clone();
    let handle = thread::spawn(move || run_agent(&service, &options, cancel_thread));

    assert!(
        wait_until(Duration::from_secs(2), || {
            vault_root.join(".cairn").join("agent.lock").is_file()
        }),
        "agent lock should be acquired"
    );
    let doc = inbox.join("inbox-doc.md");
    fs::write(&doc, "# 수신 문서\n\n기본 inbox에 넣은 예약 정책입니다.\n")
        .expect("write inbox doc");

    assert!(
        wait_until(Duration::from_secs(4), || count_nodes(&vault_root) == 1),
        "inbox file should be ingested and compiled"
    );
    cancel.store(true, Ordering::Relaxed);
    let report = handle.join().expect("join agent").expect("agent ok");
    assert_eq!(report.sources_ingested, 1);
    assert!(
        !doc.exists(),
        "default inbox files are consumed after ingest"
    );
}

#[test]
fn health_report_marks_past_valid_until_nodes_stale() {
    let temp = TestDir::new();
    let provider = MockLlm::new(|_index, req| patch_for_prompt(req, Some("2000-01-01")));
    let vault = Vault::init(temp.vault_path(), "stale-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));

    service
        .vault_ingest(&IngestInput::Text {
            name: "policy.md".to_owned(),
            text: "# 만료 정책\n\n예약 정책은 2000년에 만료되었다.\n".to_owned(),
        })
        .expect("ingest");
    service.vault_compile().expect("compile");
    let node = service
        .vault()
        .read_nodes()
        .expect("read nodes")
        .into_values()
        .next()
        .expect("compiled node");

    let health = check_health(&service).expect("health report");
    assert_eq!(health.vault_id, service.vault().config().vault_id);
    assert_eq!(health.stale_nodes.len(), 1);
    let stale = &health.stale_nodes[0];
    assert_eq!(stale.node_id, node.id);
    assert_eq!(stale.valid_until.as_deref(), Some("2000-01-01"));
    assert_eq!(stale.status, HealthStatus::Stale);
    let report_entry = health
        .nodes
        .iter()
        .find(|item| item.node_id == node.id)
        .expect("node health entry");
    assert_eq!(report_entry.status, HealthStatus::Stale);
    let json = serde_json::to_value(&health).expect("serialize health");
    assert_eq!(json["stale_nodes"][0]["status"], "stale");
}

#[test]
fn multi_vault_ask_is_read_only_and_preserves_vault_ids() {
    let temp = TestDir::new();
    let vault_a_root = temp.path.join("vault-a");
    let vault_b_root = temp.path.join("vault-b");

    let vault_a = Vault::init(&vault_a_root, "vault-a").expect("init vault a");
    let service_a = VaultService::with_provider(vault_a, Box::new(MockLlm::new(full_responder)));
    service_a
        .vault_ingest(&IngestInput::Text {
            name: "booking.md".to_owned(),
            text: "# 예약 정책\n\n가용 재고가 부족하면 예약 정책에 따라 부분 예약한다.\n"
                .to_owned(),
        })
        .expect("ingest a");
    service_a.vault_compile().expect("compile a");
    let node_a = service_a
        .vault()
        .read_nodes()
        .expect("nodes a")
        .into_values()
        .next()
        .expect("node a");

    let vault_b = Vault::init(&vault_b_root, "vault-b").expect("init vault b");
    let service_b = VaultService::with_provider(vault_b, Box::new(MockLlm::new(full_responder)));
    service_b
        .vault_ingest(&IngestInput::Text {
            name: "returns.md".to_owned(),
            text: "# 반품 정책\n\n구매 후 7일 이내라면 반품 정책에 따라 반품할 수 있다.\n"
                .to_owned(),
        })
        .expect("ingest b");
    service_b.vault_compile().expect("compile b");
    let node_b = service_b
        .vault()
        .read_nodes()
        .expect("nodes b")
        .into_values()
        .next()
        .expect("node b");

    let before_a = snapshot_dir(&vault_a_root);
    let before_b = snapshot_dir(&vault_b_root);

    let targets: Vec<(String, &VaultService)> =
        vec![("a".to_owned(), &service_a), ("b".to_owned(), &service_b)];
    let result =
        vault_ask_multi("예약 정책과 반품 정책은 어떻게 다른가?", &targets).expect("multi ask");
    assert_eq!(result.vault_ids, vec!["a".to_owned(), "b".to_owned()]);
    assert!(result.used_nodes.contains(&node_a.id));
    assert!(result.used_nodes.contains(&node_b.id));
    assert_eq!(result.citations.len(), 2);

    let citation_a = result
        .citations
        .iter()
        .find(|citation| citation.node_id == node_a.id)
        .expect("citation for vault a node");
    assert_eq!(citation_a.vault_id, "a");
    assert!(!citation_a.source_ids.is_empty());
    let citation_b = result
        .citations
        .iter()
        .find(|citation| citation.node_id == node_b.id)
        .expect("citation for vault b node");
    assert_eq!(citation_b.vault_id, "b");
    assert!(!citation_b.source_ids.is_empty());

    let after_a = snapshot_dir(&vault_a_root);
    let after_b = snapshot_dir(&vault_b_root);
    assert_eq!(
        before_a.keys().collect::<Vec<_>>(),
        after_a.keys().collect::<Vec<_>>(),
        "multi-vault ask must not create files in vault A"
    );
    assert_eq!(
        before_a, after_a,
        "multi-vault ask must not write into vault A"
    );
    assert_eq!(
        before_b.keys().collect::<Vec<_>>(),
        after_b.keys().collect::<Vec<_>>(),
        "multi-vault ask must not create files in vault B"
    );
    assert_eq!(
        before_b, after_b,
        "multi-vault ask must not write into vault B"
    );
}

#[test]
fn rate_limit_backoff_doubles_caps_and_resets() {
    let mut backoff = Backoff::new(10, 35);
    assert_eq!(backoff.next_delay(None), Duration::from_millis(10));
    assert_eq!(backoff.next_delay(None), Duration::from_millis(20));
    assert_eq!(backoff.next_delay(None), Duration::from_millis(35));
    assert_eq!(backoff.next_delay(None), Duration::from_millis(35));
    backoff.reset();
    assert_eq!(backoff.next_delay(None), Duration::from_millis(10));

    let mut with_retry_after = Backoff::new(10, 5_000);
    assert_eq!(with_retry_after.next_delay(Some(2)), Duration::from_secs(2));
    assert_eq!(with_retry_after.next_delay(None), Duration::from_secs(4));
}

#[test]
fn gardener_waits_with_backoff_on_rate_limit_without_crashing() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let provider = MockLlm::new(|index, req| {
        if index == 0 {
            Err(LlmError::RateLimited {
                retry_after_secs: None,
            })
        } else {
            patch_for_prompt(req, None)
        }
    });
    let calls = provider.calls();
    let vault = Vault::init(&vault_root, "backoff-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));
    let watch_dir = temp.path.join("watch");
    fs::create_dir_all(&watch_dir).expect("create watch dir");

    let options = WatchOptions {
        watch_dir: Some(watch_dir.clone()),
        interval_ms: 15,
        debounce_ms: 60,
        backoff_base_ms: 120,
        backoff_max_ms: 1_000,
        health_interval_ms: 10_000,
    };
    let cancel = CancelFlag::default();
    let cancel_thread = cancel.clone();
    let handle = thread::spawn(move || run_agent(&service, &options, cancel_thread));

    assert!(wait_until(Duration::from_secs(2), || {
        vault_root.join(".cairn").join("agent.lock").is_file()
    }));
    let started = Instant::now();
    fs::write(
        watch_dir.join("rate-limited.md"),
        "# 한도 초과 문서\n\n예약 정책 한도 테스트 문서.\n",
    )
    .expect("write watched doc");
    assert!(
        wait_until(Duration::from_secs(6), || count_nodes(&vault_root) == 1),
        "agent should retry after backoff and compile"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(120),
        "backoff wait should be observed before retry, elapsed={elapsed:?}"
    );
    cancel.store(true, Ordering::Relaxed);
    let report = handle.join().expect("join agent").expect("agent ok");
    assert!(report.rate_limit_retries >= 1);
    assert_eq!(report.batches_compiled, 1);
    assert_eq!(count_nodes(&vault_root), 1);
    let compile_calls = calls
        .lock()
        .expect("calls lock")
        .iter()
        .filter(|req| {
            req.user_prompt
                .contains("Compile the following new sources")
        })
        .count();
    assert_eq!(
        compile_calls, 2,
        "first compile is rate limited, second succeeds"
    );
    assert!(!vault_root.join(".cairn").join("agent.lock").exists());
}

#[test]
fn readonly_search_ignores_stale_index_entries_without_writing() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let provider = MockLlm::new(full_responder);
    let vault = Vault::init(&vault_root, "readonly-search-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));
    service
        .vault_ingest(&IngestInput::Text {
            name: "policy.md".to_owned(),
            text: "# 예약 정책\n\n재고가 부족하면 부분 예약한다.\n".to_owned(),
        })
        .expect("ingest");
    service.vault_compile().expect("compile");

    let node_files: Vec<PathBuf> = fs::read_dir(vault_root.join("nodes"))
        .expect("read nodes dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("md"))
        .collect();
    assert_eq!(node_files.len(), 1);
    fs::remove_file(&node_files[0]).expect("remove node while index keeps it");

    let index_path = vault_root.join(".cairn").join("index.sqlite");
    let before = fs::read(&index_path).expect("read index bytes");
    let hits = vault_search_readonly(service.vault(), "예약", 10).expect("readonly search");
    assert!(
        hits.is_empty(),
        "stale index hit must not be returned: {hits:?}"
    );
    assert_eq!(
        before,
        fs::read(&index_path).expect("read index bytes after"),
        "readonly search must not modify the index"
    );
}

#[test]
fn agent_lock_is_exclusive_and_removed_on_release() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    fs::create_dir_all(&vault_root).expect("create vault root");
    let lock_path = vault_root.join(".cairn").join("agent.lock");

    let lock = AgentLock::acquire(&vault_root).expect("acquire lock");
    assert!(lock_path.is_file());
    assert_eq!(lock.path(), lock_path.as_path());
    let second = AgentLock::acquire(&vault_root).expect_err("second lock must fail");
    assert!(matches!(second, AgentError::Locked { .. }));
    drop(lock);
    assert!(!lock_path.exists());

    let again = AgentLock::acquire(&vault_root).expect("reacquire after release");
    drop(again);
    assert!(!lock_path.exists());
}

#[test]
fn agent_lock_recovers_stale_lock_file() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let lock_dir = vault_root.join(".cairn");
    fs::create_dir_all(&lock_dir).expect("create .cairn");
    fs::write(
        lock_dir.join("agent.lock"),
        "pid=4294967295\nstarted_at=1\n",
    )
    .expect("write stale lock");
    let lock = AgentLock::acquire(&vault_root).expect("stale lock must be recovered");
    let content = fs::read_to_string(lock.path()).expect("read lock");
    assert!(content.contains(&format!("pid={}", std::process::id())));
    drop(lock);
    assert!(!lock_dir.join("agent.lock").exists());
}

#[test]
fn watcher_rejects_vault_root_as_watch_dir() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let provider = MockLlm::new(full_responder);
    let vault = Vault::init(&vault_root, "root-watch-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));
    let options = WatchOptions {
        watch_dir: Some(vault_root.clone()),
        interval_ms: 20,
        debounce_ms: 40,
        backoff_base_ms: 20,
        backoff_max_ms: 100,
        health_interval_ms: 10_000,
    };
    let error = run_agent(&service, &options, CancelFlag::default())
        .expect_err("vault root must not be watched");
    assert!(matches!(error, AgentError::InvalidWatchDir { .. }));
    assert!(!vault_root.join(".cairn").join("agent.lock").exists());
}

#[test]
fn watcher_compiles_pending_queue_on_startup() {
    let temp = TestDir::new();
    let vault_root = temp.vault_path();
    let provider = MockLlm::new(full_responder);
    let vault = Vault::init(&vault_root, "pending-vault").expect("init vault");
    let service = VaultService::with_provider(vault, Box::new(provider));
    service
        .vault_ingest(&IngestInput::Text {
            name: "pending.md".to_owned(),
            text: "# 대기 문서\n\n시작 시 컴파일되어야 한다.\n".to_owned(),
        })
        .expect("ingest pending source");
    assert_eq!(service.vault_status().expect("status").pending_queue, 1);
    let watch_dir = temp.path.join("watch");
    fs::create_dir_all(&watch_dir).expect("create watch dir");
    let options = WatchOptions {
        watch_dir: Some(watch_dir),
        interval_ms: 20,
        debounce_ms: 40,
        backoff_base_ms: 20,
        backoff_max_ms: 100,
        health_interval_ms: 10_000,
    };
    let cancel = CancelFlag::default();
    let cancel_thread = cancel.clone();
    let handle = thread::spawn(move || run_agent(&service, &options, cancel_thread));
    assert!(
        wait_until(Duration::from_secs(3), || count_nodes(&vault_root) == 1),
        "pending source should compile on startup"
    );
    cancel.store(true, Ordering::Relaxed);
    let report = handle.join().expect("join agent").expect("agent ok");
    assert_eq!(report.sources_ingested, 0);
    assert_eq!(report.batches_compiled, 1);
    assert_eq!(service_pending(&vault_root), 0);
}

fn service_pending(vault_root: &std::path::Path) -> usize {
    let queue_path = vault_root.join(".cairn").join("queue.json");
    let Ok(text) = fs::read_to_string(queue_path) else {
        return 0;
    };
    let value: serde_json::Value = serde_json::from_str(&text).expect("queue json");
    value["entries"]
        .as_array()
        .map(|items| items.len())
        .unwrap_or(0)
}
