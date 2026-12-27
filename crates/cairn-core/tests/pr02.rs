use cairn_core::{
    ApplyReport, CitationAnchor, Confidence, ConflictRecord, Edge, EdgeRel, ExcerptHash, GateError,
    KnowledgeNode, NodeId, NodeKind, NodeStatus, PatchOp, SourceId, TopicSlug, ValidationError,
    Vault, VaultPatch, approx_tokens, atomic_write, conflict_id_for, extract_anchor,
    normalize_excerpt, normalized_excerpt_hash, parse_node_document, rebuild_maps, sha256_hex,
    validate_and_apply, validate_maps,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SOURCE_TEXT: &str = "alpha\nbeta\ngamma\n";
const BETA_GAMMA_SHA256: &str = "5b65a8162f2d2f6962a81f9e798cb1ec0d6d4744755e51b96551389a02aa0bcf";
const BETA_SHA256: &str = "f44e64e75f3948e9f73f8dfa94721c4ce8cbb4f265c4790c702b2d41cfbf2753";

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
            "cairn-core-pr02-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        Self { path }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn test_vault() -> (TestDir, Vault) {
    let directory = TestDir::new();
    let vault = Vault::init(&directory.path, "test-vault").expect("vault init");
    (directory, vault)
}

fn ingest_fixture(vault: &Vault) -> SourceId {
    vault
        .ingest_source("fixture.md", SOURCE_TEXT.as_bytes(), 1)
        .expect("ingest fixture")
        .id
}

fn valid_citation(source_id: &SourceId) -> CitationAnchor {
    CitationAnchor {
        source_id: source_id.clone(),
        anchor: "L2-L3".to_owned(),
        excerpt_hash: ExcerptHash::parse(BETA_GAMMA_SHA256).expect("valid fixture hash"),
    }
}

fn make_node(source_id: &SourceId, topic: &str, updated_at: u64) -> KnowledgeNode {
    KnowledgeNode {
        id: NodeId::new(),
        kind: NodeKind::Decision,
        title: format!("주문 예약 결정 {updated_at}"),
        summary: "가용 재고 범위 안에서만 주문을 예약한다.".to_owned(),
        status: NodeStatus::Active,
        confidence: Confidence::High,
        valid_until: Some("2027-01-01".to_owned()),
        topics: vec![TopicSlug::parse(topic).expect("valid topic")],
        entities: vec!["주문 예약".to_owned()],
        citations: vec![valid_citation(source_id)],
        links: Vec::new(),
        body: "가용 재고가 부족하면 주문 전체를 예약하지 않는다.\n".to_owned(),
        updated_at,
    }
}

fn patch_create(node: KnowledgeNode, source_id: &SourceId) -> VaultPatch {
    VaultPatch {
        batch_sources: vec![source_id.clone()],
        summary: "create knowledge node".to_owned(),
        ops: vec![PatchOp::CreateNode(node)],
    }
}

fn fingerprint(root: &Path) -> String {
    let mut output = String::new();
    collect_fingerprint(root, root, &mut output);
    output
}

fn collect_fingerprint(root: &Path, path: &Path, output: &mut String) {
    if path.is_dir() {
        let mut entries = fs::read_dir(path)
            .expect("read fingerprint directory")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect fingerprint directory");
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            collect_fingerprint(root, &entry.path(), output);
        }
        return;
    }
    let bytes = fs::read(path).expect("read fingerprint file");
    let relative = path.strip_prefix(root).expect("fingerprint child path");
    output.push_str(&format!(
        "{}:{}:{}\n",
        relative.display(),
        bytes.len(),
        sha256_hex(&bytes)
    ));
}

#[test]
fn empty_citations_are_rejected() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let mut node = make_node(&source_id, "inventory-policy", 1);
    node.citations.clear();

    let result = validate_and_apply(&vault, &patch_create(node, &source_id));

    assert!(matches!(
        result,
        Err(GateError::Validation(
            ValidationError::EmptyCitations { .. }
        ))
    ));
}

#[test]
fn excerpt_hash_mismatch_is_rejected_without_changing_disk() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let mut node = make_node(&source_id, "inventory-policy", 1);
    node.citations[0].excerpt_hash =
        ExcerptHash::parse(BETA_SHA256).expect("valid wrong fixture hash");
    let before = fingerprint(vault.root());

    let result = validate_and_apply(&vault, &patch_create(node, &source_id));

    assert!(matches!(
        result,
        Err(GateError::Validation(
            ValidationError::ExcerptHashMismatch { .. }
        ))
    ));
    assert_eq!(before, fingerprint(vault.root()));
}

#[test]
fn nonexistent_link_target_is_rejected() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let mut node = make_node(&source_id, "inventory-policy", 1);
    let target = NodeId::new();
    node.links.push(Edge {
        rel: EdgeRel::DependsOn,
        target: target.clone(),
    });

    let result = validate_and_apply(&vault, &patch_create(node.clone(), &source_id));

    assert!(matches!(
        result,
        Err(GateError::Validation(
            ValidationError::UnknownLinkTarget { node_id, target: rejected_target }
        )) if node_id == node.id && rejected_target == target
    ));
}

#[test]
fn supersede_preserves_old_node_as_superseded_by() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let old_node = make_node(&source_id, "inventory-policy", 1);
    validate_and_apply(&vault, &patch_create(old_node.clone(), &source_id))
        .expect("create old node");
    let new_node = make_node(&source_id, "inventory-policy", 2);
    let patch = VaultPatch {
        batch_sources: vec![source_id.clone()],
        summary: "replace reservation decision".to_owned(),
        ops: vec![PatchOp::SupersedeNode {
            old_id: old_node.id.clone(),
            new_node: new_node.clone(),
            reason: "updated policy evidence".to_owned(),
        }],
    };

    validate_and_apply(&vault, &patch).expect("apply supersede");

    let persisted_old = vault.read_node(&old_node.id).expect("read old node");
    assert_eq!(
        persisted_old.status,
        NodeStatus::Superseded {
            by: new_node.id.clone()
        }
    );
    assert_eq!(persisted_old.title, old_node.title);
    assert_eq!(persisted_old.body, old_node.body);
    assert_eq!(persisted_old.citations, old_node.citations);
    assert_eq!(
        vault.read_node(&new_node.id).expect("read replacement"),
        new_node
    );
}

#[test]
fn duplicate_ingest_returns_same_source_id_without_duplicate_directory() {
    let (_directory, vault) = test_vault();
    let first = vault
        .ingest_source("first.md", SOURCE_TEXT.as_bytes(), 1)
        .expect("first ingest");
    let second = vault
        .ingest_source("second.md", SOURCE_TEXT.as_bytes(), 2)
        .expect("second ingest");

    assert_eq!(first.id, second.id);
    let directories = fs::read_dir(vault.root().join("sources"))
        .expect("read sources")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .count();
    assert_eq!(directories, 1);
    assert_eq!(second.original_name, "first.md");
}

#[test]
fn root_map_splits_when_it_exceeds_3000_token_budget() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    for index in 0..60 {
        let mut node = make_node(&source_id, &format!("topic-{:02}", index % 10), index + 1);
        node.summary = format!(
            "{} {}",
            node.summary,
            "분할 검사를 위해 충분히 긴 결정적 요약 문장입니다.".repeat(3)
        );
        vault.write_node(&node).expect("write map fixture node");
    }

    let report = rebuild_maps(&vault).expect("rebuild maps");

    assert!(report.split);
    assert!(
        report.root_tokens <= 3000,
        "root tokens: {}",
        report.root_tokens
    );
    assert!(report.topic_count >= 10);
    assert!(vault.maps_dir().join("topic-00.md").is_file());
    validate_maps(&vault).expect("generated maps validate");
}

#[test]
fn live_vault_round_trips_node_frontmatter_and_root_map() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let node = make_node(&source_id, "inventory-policy", 1);

    validate_and_apply(&vault, &patch_create(node.clone(), &source_id)).expect("apply valid patch");

    let node_path = vault.node_path(&node.id);
    let raw = fs::read_to_string(node_path).expect("read node markdown from disk");
    let reloaded = parse_node_document(&raw).expect("parse node markdown from disk");
    assert_eq!(reloaded, node);
    assert!(vault.source_dir(&source_id).join("raw.md").is_file());
    assert!(vault.source_extracted_path(&source_id).is_file());
    assert!(vault.source_dir(&source_id).join("meta.json").is_file());
    let map_raw = fs::read_to_string(vault.maps_dir().join("MAP.md")).expect("read root map");
    assert!(map_raw.contains("inventory-policy"));
    validate_maps(&vault).expect("validate rebuilt maps");
}

#[test]
fn frontmatter_round_trip_preserves_all_node_statuses() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let replacement = make_node(&source_id, "inventory-policy", 2);
    let mut superseded = make_node(&source_id, "inventory-policy", 1);
    superseded.status = NodeStatus::Superseded {
        by: replacement.id.clone(),
    };
    let conflict_id = conflict_id_for(
        &TopicSlug::parse("inventory-policy").expect("topic"),
        &superseded.id,
        &replacement.id,
        "round trip",
    );
    let mut conflicting = make_node(&source_id, "inventory-policy", 3);
    conflicting.status = NodeStatus::Conflicting {
        conflict_id: conflict_id.clone(),
    };

    for node in [superseded, conflicting] {
        vault.write_node(&node).expect("write node");
        let raw = fs::read_to_string(vault.node_path(&node.id)).expect("read node");
        assert_eq!(parse_node_document(&raw).expect("round trip"), node);
    }
}

#[test]
fn same_patch_link_target_is_accepted() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let target = make_node(&source_id, "inventory-policy", 1);
    let mut dependent = make_node(&source_id, "inventory-policy", 2);
    dependent.links.push(Edge {
        rel: EdgeRel::DependsOn,
        target: target.id.clone(),
    });
    let patch = VaultPatch {
        batch_sources: vec![source_id.clone()],
        summary: "create linked nodes".to_owned(),
        ops: vec![
            PatchOp::CreateNode(dependent.clone()),
            PatchOp::CreateNode(target.clone()),
        ],
    };

    validate_and_apply(&vault, &patch).expect("same-patch references are valid");

    assert_eq!(
        vault.read_node(&dependent.id).expect("dependent"),
        dependent
    );
    assert_eq!(vault.read_node(&target.id).expect("target"), target);
}

#[test]
fn create_conflict_marks_both_claims_and_writes_record() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let claim_a = make_node(&source_id, "inventory-policy", 1);
    let claim_b = make_node(&source_id, "inventory-policy", 2);
    let create_patch = VaultPatch {
        batch_sources: vec![source_id.clone()],
        summary: "create claims".to_owned(),
        ops: vec![
            PatchOp::CreateNode(claim_a.clone()),
            PatchOp::CreateNode(claim_b.clone()),
        ],
    };
    validate_and_apply(&vault, &create_patch).expect("create claims");
    let topic = TopicSlug::parse("inventory-policy").expect("topic");
    let reason = "two sources disagree".to_owned();
    let conflict_patch = VaultPatch {
        batch_sources: vec![source_id.clone()],
        summary: "open conflict".to_owned(),
        ops: vec![PatchOp::CreateConflict {
            topic: topic.clone(),
            claim_a: claim_a.id.clone(),
            claim_b: claim_b.id.clone(),
            reason: reason.clone(),
        }],
    };

    let report = validate_and_apply(&vault, &conflict_patch).expect("create conflict");

    let conflict_id = conflict_id_for(&topic, &claim_a.id, &claim_b.id, &reason);
    assert_eq!(report.conflicts, vec![conflict_id.clone()]);
    let record = vault.read_conflict(&conflict_id).expect("read conflict");
    assert_eq!(
        record,
        ConflictRecord {
            id: conflict_id.clone(),
            topic,
            claim_a: claim_a.id.clone(),
            claim_b: claim_b.id.clone(),
            reason,
        }
    );
    for claim in [claim_a.id, claim_b.id] {
        assert_eq!(
            vault.read_node(&claim).expect("claim").status,
            NodeStatus::Conflicting {
                conflict_id: conflict_id.clone()
            }
        );
    }
}

#[test]
fn missing_source_is_rejected() {
    let (_directory, vault) = test_vault();
    let batch_source = ingest_fixture(&vault);
    let missing = SourceId::from_bytes(b"never ingested");
    let node = make_node(&missing, "inventory-policy", 1);

    let result = validate_and_apply(&vault, &patch_create(node, &batch_source));

    assert!(matches!(
        result,
        Err(GateError::Validation(ValidationError::MissingSource { source_id }))
            if source_id == missing
    ));
    assert!(
        fs::read_dir(vault.nodes_dir())
            .expect("read nodes")
            .next()
            .is_none()
    );
}

#[test]
fn frontmatter_without_optional_fields_parses() {
    let source = "# Alpha\nfirst\n## Beta\nsecond\n";
    let raw = format!(
        "---\nid: {id}\nkind: fact\ntitle: t\nsummary: s\nstatus: active\nconfidence: high\ntopics:\n  - topic-a\ncitations:\n  - source_id: {sid}\n    anchor: L1\n    excerpt_hash: {hash}\nupdated_at: 7\n---\n\nbody\n",
        id = NodeId::new(),
        sid = SourceId::from_bytes(source.as_bytes()),
        hash = sha256_hex(b"# Alpha"),
    );

    let node = parse_node_document(&raw).expect("parse minimal frontmatter");

    assert_eq!(node.status, NodeStatus::Active);
    assert!(node.valid_until.is_none());
    assert!(node.entities.is_empty());
    assert!(node.links.is_empty());
    assert_eq!(node.body, "body\n");
}

#[test]
fn unknown_conflict_claim_is_rejected() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let claim = make_node(&source_id, "inventory-policy", 1);
    validate_and_apply(&vault, &patch_create(claim.clone(), &source_id)).expect("create claim");
    let missing = NodeId::new();
    let patch = VaultPatch {
        batch_sources: vec![source_id.clone()],
        summary: "open conflict".to_owned(),
        ops: vec![PatchOp::CreateConflict {
            topic: TopicSlug::parse("inventory-policy").expect("topic"),
            claim_a: claim.id,
            claim_b: missing.clone(),
            reason: "missing claim".to_owned(),
        }],
    };

    let result = validate_and_apply(&vault, &patch);

    assert!(matches!(
        result,
        Err(GateError::Validation(ValidationError::UnknownNode { node_id })) if node_id == missing
    ));
}

#[test]
fn anchors_extract_line_and_section_slices() {
    let source = "# Alpha\nfirst\n## Beta\nsecond\nthird\n# Gamma\nfourth\n";
    assert_eq!(
        extract_anchor(source, "L2-L3").expect("line slice"),
        "first\n## Beta"
    );
    let section = extract_anchor(source, "Alpha > Beta").expect("section slice");
    assert_eq!(section, "## Beta\nsecond\nthird");
    assert_eq!(
        normalized_excerpt_hash("beta\ngamma").as_str(),
        BETA_GAMMA_SHA256
    );
    assert_eq!(normalize_excerpt("\r\nbeta  \r\ngamma\r\n"), "beta\ngamma");
}

#[test]
fn ids_and_topic_slugs_are_validated_at_the_boundary() {
    assert!(SourceId::parse(&"A".repeat(64)).is_err());
    assert!(SourceId::parse(&"a".repeat(64)).is_ok());
    assert!(NodeId::parse("not-a-ulid").is_err());
    assert!(TopicSlug::parse("Inventory").is_err());
    assert!(TopicSlug::parse("-inventory").is_err());
    assert!(TopicSlug::parse("inventory--policy").is_err());
    assert!(TopicSlug::parse("inventory-policy").is_ok());
}

#[test]
fn validate_maps_detects_tampering() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    let node = make_node(&source_id, "inventory-policy", 1);
    validate_and_apply(&vault, &patch_create(node, &source_id)).expect("apply patch");
    validate_maps(&vault).expect("maps initially valid");
    fs::write(vault.maps_dir().join("MAP.md"), "# tampered\n").expect("tamper map");

    assert!(validate_maps(&vault).is_err());
}

#[test]
fn vault_write_lock_blocks_another_handle_until_release() {
    let (directory, vault) = test_vault();
    let other = Vault::open(&directory.path).expect("open second handle");
    let first = vault.lock_writes().expect("first lock");
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _second = other.lock_writes().expect("second lock");
        tx.send(()).expect("signal second lock");
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "second writer acquired the lock while the first still held it"
    );
    drop(first);
    rx.recv_timeout(Duration::from_secs(2))
        .expect("second writer should acquire after release");
    handle.join().expect("join writer thread");
}

#[test]
fn atomic_write_leaves_no_temp_files() {
    let (_directory, vault) = test_vault();
    let path = vault.root().join("atomic.txt");
    atomic_write(&path, b"one").expect("first atomic write");
    atomic_write(&path, b"two").expect("second atomic write");
    assert_eq!(fs::read(&path).expect("read atomic file"), b"two");
    let temp_files = fs::read_dir(vault.root())
        .expect("read root")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".tmp-"))
        .count();
    assert_eq!(temp_files, 0);
}

#[test]
fn bench_gate_and_map_1000_nodes() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    for index in 0..1000_u64 {
        let node = make_node(&source_id, &format!("topic-{:02}", index % 20), index + 1);
        vault.write_node(&node).expect("write benchmark node");
    }

    let map_start = Instant::now();
    let map_report = rebuild_maps(&vault).expect("rebuild benchmark maps");
    let map_elapsed = map_start.elapsed();

    let mut samples = Vec::new();
    let mut apply_report: Option<ApplyReport> = None;
    for sequence in 0..3_u64 {
        let patch_node = make_node(&source_id, "topic-00", 1001 + sequence);
        let patch = patch_create(patch_node, &source_id);
        let patch_start = Instant::now();
        let report = validate_and_apply(&vault, &patch).expect("apply benchmark patch");
        samples.push(patch_start.elapsed());
        apply_report = Some(report);
    }
    samples.sort();
    let patch_elapsed = samples[samples.len() / 2];
    let apply_report = apply_report.expect("three benchmark patches");

    println!(
        "bench_gate_and_map_1000_nodes map_rebuild_ms={} patch_validate_apply_median_ms={} patch_samples_ms={:?} map_split={} root_tokens={} map_limit_ms=500 patch_limit_ms=50",
        map_elapsed.as_secs_f64() * 1000.0,
        patch_elapsed.as_secs_f64() * 1000.0,
        samples
            .iter()
            .map(|sample| sample.as_secs_f64() * 1000.0)
            .collect::<Vec<_>>(),
        map_report.split,
        map_report.root_tokens,
    );
    assert!(
        map_elapsed < Duration::from_millis(500),
        "map rebuild took {map_elapsed:?}"
    );
    assert!(
        patch_elapsed < Duration::from_millis(50),
        "patch validate_and_apply median took {patch_elapsed:?}"
    );
    assert_eq!(apply_report.created_nodes.len(), 1);
    assert!(
        approx_tokens(&fs::read_to_string(vault.maps_dir().join("MAP.md")).expect("root map"))
            <= 3000
    );
}

#[test]
fn ingest_html_extracts_readable_text_and_preserves_raw() {
    let (_directory, vault) = test_vault();
    let html = "\u{feff}<!doctype html><html><head><title>예약 안내</title><style>.x{color:red}</style><script>alert('x')</script></head><body><h1>재고 정책</h1><p>가용 재고가 &lt; 10이면 &amp; 부분 예약한다.</p><ul><li>첫째</li><li>둘째</li></ul></body></html>";
    let record = vault
        .ingest_source("policy.html", html.as_bytes(), 1)
        .expect("ingest html");
    assert_eq!(record.extension, "html");
    let extracted = vault
        .read_source_extracted(&record.id)
        .expect("read extracted html");
    assert!(extracted.contains("재고 정책"), "extracted={extracted}");
    assert!(
        extracted.contains("가용 재고가 < 10이면 & 부분 예약한다."),
        "extracted={extracted}"
    );
    assert!(extracted.contains("첫째") && extracted.contains("둘째"));
    assert!(!extracted.contains("<h1>"));
    assert!(!extracted.contains("alert"));
    assert!(!extracted.contains("color:red"));
    let raw = fs::read(vault.source_dir(&record.id).join("raw.html")).expect("raw html");
    assert_eq!(raw, html.as_bytes());
}

#[test]
fn generated_maps_are_deterministic() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    for index in 0..20 {
        let node = make_node(&source_id, &format!("topic-{:02}", index % 4), index + 1);
        vault.write_node(&node).expect("write node");
    }
    rebuild_maps(&vault).expect("first rebuild");
    let first = fingerprint(&vault.maps_dir());
    rebuild_maps(&vault).expect("second rebuild");
    assert_eq!(first, fingerprint(&vault.maps_dir()));
    let root = fs::read_to_string(vault.maps_dir().join("MAP.md")).expect("read root");
    let files = fs::read_dir(vault.maps_dir())
        .expect("read maps")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<BTreeSet<_>>();
    assert!(files.contains("MAP.md"));
    assert!(!root.is_empty());
}

#[test]
fn map_writes_are_incremental_when_content_is_unchanged() {
    let (_directory, vault) = test_vault();
    let source_id = ingest_fixture(&vault);
    for index in 0..3_u64 {
        let node = make_node(&source_id, &format!("topic-{:02}", index), index + 1);
        vault.write_node(&node).expect("write node");
    }
    let nodes = vault.read_nodes().expect("read nodes");
    let first = cairn_core::map_gen::plan_map_writes(&vault, &nodes).expect("first plan");
    assert!(!first.files.is_empty());
    cairn_core::map_gen::write_map_plan(&first).expect("write first plan");
    let second = cairn_core::map_gen::plan_map_writes(&vault, &nodes).expect("second plan");
    assert!(
        second.files.is_empty(),
        "unchanged maps should not be rewritten: {:?}",
        second.files
    );
}
