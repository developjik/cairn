use cairn_core::git::{self, CommitBatch, SyncOutcome};
use cairn_core::{
    CitationAnchor, Confidence, ExcerptHash, KnowledgeNode, NodeId, NodeKind, NodeStatus, SourceId,
    TopicSlug, Vault, rebuild_maps, validate_maps,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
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
            "cairn-core-pr04-{}-{nanos}-{sequence}",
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

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed with {}: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn make_node(id: NodeId, title: &str, topic: &str, updated_at: u64) -> KnowledgeNode {
    let source_id = SourceId::from_bytes(b"pr04-fixture-source");
    KnowledgeNode {
        id,
        kind: NodeKind::Decision,
        title: title.to_owned(),
        summary: format!("{title} summary"),
        status: NodeStatus::Active,
        confidence: Confidence::High,
        valid_until: None,
        topics: vec![TopicSlug::parse(topic).expect("valid topic")],
        entities: vec!["주문 예약".to_owned()],
        citations: vec![CitationAnchor {
            source_id,
            anchor: "L1".to_owned(),
            excerpt_hash: ExcerptHash::from_bytes(b"pr04-excerpt"),
        }],
        links: Vec::new(),
        body: format!("{title} body\n"),
        updated_at,
    }
}

fn map_marker(vault: &Vault, marker: &str) {
    let path = vault.maps_dir().join("MAP.md");
    fs::write(&path, format!("# Knowledge Map\n\n{marker}\n")).expect("write manual map marker");
}

#[test]
fn empty_directory_auto_inits_git_main_and_ignores_cairn() {
    let temp = TestDir::new();
    let repo = temp.path.join("vault");
    assert!(!repo.join(".git").exists());

    let first = git::ensure_repo(&repo).expect("ensure repo");
    assert!(first.initialized);
    assert!(first.gitignore_updated);
    assert_eq!(git(&repo, &["symbolic-ref", "--short", "HEAD"]), "main");
    let gitignore = fs::read_to_string(repo.join(".gitignore")).expect("read gitignore");
    assert_eq!(gitignore, ".cairn/\n");

    fs::create_dir_all(repo.join(".cairn")).expect("create .cairn");
    fs::write(repo.join(".cairn").join("index.sqlite"), b"local state").expect("write local state");
    let status = git::porcelain_status(&repo).expect("porcelain status");
    assert!(
        !status.contains(".cairn"),
        ".cairn must stay ignored, status was: {status}"
    );
    git(&repo, &["check-ignore", "-q", ".cairn/index.sqlite"]);

    let second = git::ensure_repo(&repo).expect("ensure repo again");
    assert!(!second.initialized);
    assert!(!second.gitignore_updated);
}

struct Pair {
    _temp: TestDir,
    remote: PathBuf,
    clone_a: PathBuf,
    clone_b: PathBuf,
}

fn setup_pair() -> Pair {
    let temp = TestDir::new();
    fs::create_dir_all(&temp.path).expect("create temp root");
    let remote = temp.path.join("remote.git");
    let remote_str = remote.to_str().expect("utf8 remote path");
    git(
        &temp.path,
        &["init", "--bare", "--initial-branch=main", remote_str],
    );

    let seed = temp.path.join("seed");
    let vault = Vault::init(&seed, "pair-vault").expect("seed vault init");
    git::ensure_repo(&seed).expect("seed repo");
    git(&seed, &["remote", "add", "origin", remote_str]);
    rebuild_maps(&vault).expect("seed maps");
    let seed_report =
        git::auto_commit(&vault, &CommitBatch::new("seed vault")).expect("seed commit");
    assert!(seed_report.committed);
    let seed_sync = git::sync(&vault).expect("seed sync");
    assert!(seed_sync.pushed);
    assert!(seed_sync.worktree_clean);

    let clone_a = temp.path.join("clone-a");
    let clone_b = temp.path.join("clone-b");
    let clone_a_str = clone_a.to_str().expect("utf8 clone-a path");
    let clone_b_str = clone_b.to_str().expect("utf8 clone-b path");
    git(&temp.path, &["clone", remote_str, clone_a_str]);
    git(&temp.path, &["clone", remote_str, clone_b_str]);
    git::ensure_repo(&clone_a).expect("clone-a repo");
    git::ensure_repo(&clone_b).expect("clone-b repo");

    Pair {
        _temp: temp,
        remote,
        clone_a,
        clone_b,
    }
}

#[test]
fn sync_resolves_map_only_conflict_and_preserves_both_nodes() {
    let pair = setup_pair();
    let remote_str = pair.remote.to_str().expect("utf8 remote path");
    let vault_a = Vault::init(&pair.clone_a, "pair-vault").expect("open clone-a");
    let vault_b = Vault::init(&pair.clone_b, "pair-vault").expect("open clone-b");

    let node_a = make_node(NodeId::new(), "부분 예약 정책 A", "inventory-policy", 10);
    vault_a.write_node(&node_a).expect("write node A");
    map_marker(&vault_a, "clone a map");
    let commit_a = git::auto_commit(
        &vault_a,
        &CommitBatch {
            summary: "add node A".to_owned(),
            node_ids: vec![node_a.id.clone()],
            ..CommitBatch::default()
        },
    )
    .expect("commit A");
    assert!(commit_a.committed);
    let sync_a = git::sync(&vault_a).expect("sync A");
    assert!(sync_a.pushed);
    assert_eq!(sync_a.outcome, SyncOutcome::UpToDate);

    let node_b = make_node(NodeId::new(), "반품 검수 정책 B", "returns-policy", 20);
    vault_b.write_node(&node_b).expect("write node B");
    map_marker(&vault_b, "clone b map");
    let commit_b = git::auto_commit(
        &vault_b,
        &CommitBatch {
            summary: "add node B".to_owned(),
            node_ids: vec![node_b.id.clone()],
            ..CommitBatch::default()
        },
    )
    .expect("commit B");
    assert!(commit_b.committed);

    let report = git::sync(&vault_b).expect("sync B resolves map conflict");

    assert_eq!(report.outcome, SyncOutcome::MapConflictsResolved);
    assert!(report.rebased);
    assert!(report.pushed);
    assert!(report.worktree_clean);
    assert!(report.conflict_files.is_empty());
    assert!(
        report
            .resolved_map_conflicts
            .iter()
            .any(|path| path == "maps/MAP.md"),
        "resolved map conflicts: {:?}",
        report.resolved_map_conflicts
    );
    assert!(vault_b.node_path(&node_a.id).is_file());
    assert!(vault_b.node_path(&node_b.id).is_file());
    let map = fs::read_to_string(vault_b.maps_dir().join("MAP.md")).expect("read merged MAP.md");
    assert!(map.contains(&node_a.title));
    assert!(map.contains(&node_b.title));
    validate_maps(&vault_b).expect("merged maps are deterministic");
    assert_eq!(
        git::porcelain_status(&pair.clone_b).expect("clone-b status"),
        ""
    );

    let tree = git(
        &pair._temp.path,
        &[
            "--git-dir",
            remote_str,
            "ls-tree",
            "-r",
            "--name-only",
            "main",
        ],
    );
    assert!(tree.contains(&format!("nodes/{}.md", node_a.id)));
    assert!(tree.contains(&format!("nodes/{}.md", node_b.id)));
    let merges = git(
        &pair._temp.path,
        &[
            "--git-dir",
            remote_str,
            "log",
            "--merges",
            "--format=%H",
            "main",
        ],
    );
    assert!(merges.is_empty(), "main must stay linear, got: {merges}");
    let graph = git(
        &pair._temp.path,
        &[
            "--git-dir",
            remote_str,
            "log",
            "--oneline",
            "--graph",
            "main",
        ],
    );
    println!("live linear remote main graph:\n{graph}");
    assert_eq!(
        git::porcelain_status(&pair._temp.path.join("seed")).expect("seed status"),
        ""
    );
}

#[test]
fn node_conflict_resolves_to_newer_updated_node() {
    let pair = setup_pair();
    let vault_a = Vault::init(&pair.clone_a, "pair-vault").expect("open clone-a");
    let vault_b = Vault::init(&pair.clone_b, "pair-vault").expect("open clone-b");
    let shared_id = NodeId::new();

    let node_a = make_node(shared_id.clone(), "동일 노드 A", "inventory-policy", 10);
    vault_a.write_node(&node_a).expect("write node A");
    map_marker(&vault_a, "clone a map");
    let commit_a = git::auto_commit(
        &vault_a,
        &CommitBatch {
            summary: "add shared node A".to_owned(),
            node_ids: vec![shared_id.clone()],
            ..CommitBatch::default()
        },
    )
    .expect("commit A");
    assert!(commit_a.committed);
    git::sync(&vault_a).expect("sync A");

    let node_b = make_node(shared_id.clone(), "동일 노드 B", "inventory-policy", 20);
    vault_b.write_node(&node_b).expect("write node B");
    map_marker(&vault_b, "clone b map");
    let commit_b = git::auto_commit(
        &vault_b,
        &CommitBatch {
            summary: "add shared node B".to_owned(),
            node_ids: vec![shared_id.clone()],
            ..CommitBatch::default()
        },
    )
    .expect("commit B");
    assert!(commit_b.committed);
    let report = git::sync(&vault_b).expect("sync resolves node conflict");

    assert_eq!(report.outcome, SyncOutcome::NodeConflictsResolved);
    assert!(report.rebased);
    assert!(report.pushed);
    assert!(report.worktree_clean);
    assert!(report.index.is_some());
    let conflicting_node = format!("nodes/{shared_id}.md");
    assert!(
        report
            .resolved_node_conflicts
            .iter()
            .any(|path| path == &conflicting_node),
        "resolved node conflicts: {:?}",
        report.resolved_node_conflicts
    );
    assert!(report.conflict_files.is_empty());
    assert_eq!(
        git::porcelain_status(&pair.clone_b).expect("clone-b status"),
        ""
    );
    let restored = vault_b.read_node(&shared_id).expect("read resolved node");
    assert_eq!(restored.title, "동일 노드 B");
    validate_maps(&vault_b).expect("maps rebuilt after node resolution");
}

#[test]
fn conflict_json_conflict_prefers_resolved_record() {
    let pair = setup_pair();
    let vault_a = Vault::init(&pair.clone_a, "pair-vault").expect("open clone-a");
    let vault_b = Vault::init(&pair.clone_b, "pair-vault").expect("open clone-b");
    let rel = "conflicts/01ARZ3NDEKTSV4RRFFQ69G5FAV.json";
    let base_a = vault_a.root().join(rel);
    let base_b = vault_b.root().join(rel);
    fs::create_dir_all(base_a.parent().expect("a parent")).expect("mkdir a");
    fs::create_dir_all(base_b.parent().expect("b parent")).expect("mkdir b");
    fs::write(
        &base_a,
        r#"{"claim_a":"A","claim_b":"B","resolution":{"resolved_at":10}}"#,
    )
    .expect("write a");
    git::auto_commit(&vault_a, &CommitBatch::new("conflict A")).expect("commit a");
    git::sync(&vault_a).expect("sync a");

    fs::write(
        &base_b,
        r#"{"claim_a":"A","claim_b":"B","resolution":{"resolved_at":20}}"#,
    )
    .expect("write b");
    git::auto_commit(&vault_b, &CommitBatch::new("conflict B")).expect("commit b");
    let report = git::sync(&vault_b).expect("sync b resolves conflict");
    assert_eq!(report.outcome, SyncOutcome::NodeConflictsResolved);
    assert!(
        report
            .resolved_conflict_files
            .iter()
            .any(|path| path == rel)
    );
    assert!(report.resolved_map_conflicts.is_empty());
    assert!(report.worktree_clean);
    let text = fs::read_to_string(&base_b).expect("read resolved conflict");
    assert!(text.contains("\"resolved_at\":20"), "resolved text: {text}");
}

#[test]
fn revert_commit_reverts_last_compile_batch_cleanly() {
    let temp = TestDir::new();
    let root = temp.path.join("vault");
    let vault = Vault::init(&root, "revert-vault").expect("vault init");
    git::ensure_repo(&root).expect("ensure repo");
    rebuild_maps(&vault).expect("seed maps");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "chore: seed vault"]);

    let source = vault
        .ingest_source("revert-source.md", b"# revert source\n", 1)
        .expect("ingest source");
    let node = make_node(NodeId::new(), "되돌릴 결정", "inventory-policy", 1);
    vault.write_node(&node).expect("write node");
    rebuild_maps(&vault).expect("rebuild maps");
    let report = git::auto_commit(
        &vault,
        &CommitBatch {
            summary: "add revert target".to_owned(),
            source_ids: vec![source.id.clone()],
            node_ids: vec![node.id.clone()],
            ..CommitBatch::default()
        },
    )
    .expect("auto commit");
    assert!(report.committed);
    let compile_commit = report.commit.clone().expect("compile commit hash");
    let source_dir = vault.source_dir(&source.id);
    assert!(source_dir.join("raw.md").is_file());
    assert!(vault.node_path(&node.id).is_file());

    let revert = git::revert_commit(&vault).expect("revert compile batch");

    assert_eq!(revert.reverted_commit, compile_commit);
    assert_ne!(revert.revert_commit, compile_commit);
    assert_eq!(
        git::head_commit(&root).expect("head after revert"),
        revert.revert_commit
    );
    assert!(!vault.node_path(&node.id).exists());
    assert!(
        source_dir.join("raw.md").is_file()
            && source_dir.join("extracted.txt").is_file()
            && source_dir.join("meta.json").is_file(),
        "revert must preserve immutable sources"
    );
    assert!(
        revert
            .files
            .iter()
            .all(|path| !path.starts_with("sources/")),
        "revert should not touch sources: {:?}",
        revert.files
    );
    let map = fs::read_to_string(vault.maps_dir().join("MAP.md")).expect("read reverted map");
    assert!(!map.contains(&node.title));
    assert_eq!(
        git::porcelain_status(&root).expect("status after revert"),
        ""
    );

    let second = git::revert_commit(&vault).expect_err("only one compile batch exists");
    assert!(matches!(second, git::GitError::NoCompileCommit));
    assert_eq!(
        git::porcelain_status(&root).expect("status after second revert attempt"),
        ""
    );
}

#[test]
fn sync_uses_configured_remote_and_branch() {
    let temp = TestDir::new();
    fs::create_dir_all(&temp.path).expect("create temp root");
    let remote = temp.path.join("remote.git");
    let remote_str = remote.to_str().expect("utf8 remote path");
    git(
        &temp.path,
        &["init", "--bare", "--initial-branch=trunk", remote_str],
    );
    let root = temp.path.join("vault");
    Vault::init(&root, "configured-vault").expect("vault init");
    git::ensure_repo(&root).expect("ensure repo");
    let config_path = root.join("vault.toml");
    let config_text = fs::read_to_string(&config_path).expect("read vault.toml");
    let config_text = config_text
        .replace("remote = \"\"", "remote = \"upstream\"")
        .replace("branch = \"main\"", "branch = \"trunk\"");
    fs::write(&config_path, config_text).expect("write configured vault.toml");
    let vault = Vault::open(&root).expect("open reconfigured vault");
    git(&root, &["remote", "add", "upstream", remote_str]);

    let report =
        git::auto_commit(&vault, &CommitBatch::new("seed configured vault")).expect("auto commit");
    assert!(report.committed);
    let sync = git::sync(&vault).expect("sync configured remote and branch");

    assert_eq!(sync.remote, "upstream");
    assert_eq!(sync.branch, "trunk");
    assert!(sync.pushed);
    assert!(sync.worktree_clean);
    git(
        &temp.path,
        &[
            "--git-dir",
            remote_str,
            "show-ref",
            "--verify",
            "refs/heads/trunk",
        ],
    );
    let main_ref = Command::new("git")
        .current_dir(&temp.path)
        .args([
            "--git-dir",
            remote_str,
            "show-ref",
            "--verify",
            "refs/heads/main",
        ])
        .output()
        .expect("run git show-ref");
    assert!(!main_ref.status.success());
}

#[test]
fn bench_sync_local_bare() {
    const NODE_COUNT: usize = 100;
    let temp = TestDir::new();
    fs::create_dir_all(&temp.path).expect("create temp root");
    let remote = temp.path.join("remote.git");
    let remote_str = remote.to_str().expect("utf8 remote path");
    git(
        &temp.path,
        &["init", "--bare", "--initial-branch=main", remote_str],
    );
    let root = temp.path.join("vault");
    let vault = Vault::init(&root, "bench-vault").expect("vault init");
    git::ensure_repo(&root).expect("ensure repo");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "chore: seed vault"]);
    git(&root, &["remote", "add", "origin", remote_str]);
    git(&root, &["push", "-u", "origin", "main"]);

    let mut node_ids = Vec::with_capacity(NODE_COUNT);
    for index in 0..NODE_COUNT {
        let node = make_node(
            NodeId::new(),
            &format!("벤치 노드 {index:03}"),
            &format!("topic-{:02}", index % 10),
            index as u64 + 1,
        );
        node_ids.push(node.id.clone());
        vault.write_node(&node).expect("write benchmark node");
    }
    rebuild_maps(&vault).expect("rebuild benchmark maps");

    let batch = CommitBatch {
        summary: "benchmark 100 nodes".to_owned(),
        node_ids,
        ..CommitBatch::default()
    };
    let commit_start = Instant::now();
    let commit_report = git::auto_commit(&vault, &batch).expect("benchmark commit");
    let commit_elapsed = commit_start.elapsed();
    assert!(commit_report.committed);

    let sync_start = Instant::now();
    let sync_report = git::sync(&vault).expect("benchmark sync");
    let sync_elapsed = sync_start.elapsed();
    assert!(sync_report.pushed);
    assert!(sync_report.worktree_clean);
    assert!(sync_report.resolved_map_conflicts.is_empty());

    println!(
        "bench_sync_local_bare nodes={NODE_COUNT} commit_ms={:.3} sync_ms={:.3} commit_limit_ms=300 sync_limit_ms=1000",
        commit_elapsed.as_secs_f64() * 1000.0,
        sync_elapsed.as_secs_f64() * 1000.0,
    );
    assert!(
        commit_elapsed < Duration::from_millis(300),
        "structured commit took {commit_elapsed:?}"
    );
    assert!(
        sync_elapsed < Duration::from_millis(1000),
        "local bare sync took {sync_elapsed:?}"
    );
}
