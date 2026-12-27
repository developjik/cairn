mod common;

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
            "cairn-cli-pr06-{}-{nanos}-{sequence}",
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

fn cairn(args: &[&str], path_env: Option<&str>) -> Output {
    common::ensure_cairnd();
    let mut command = Command::new(env!("CARGO_BIN_EXE_cairn"));
    command.args(args);
    if let Some(path_env) = path_env {
        command.env("PATH", path_env);
    }
    command.output().expect("run cairn binary")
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

fn write_doc(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, text).expect("write doc");
    path.display().to_string()
}

#[test]
fn cli_init_add_lint_search_status_source_and_missing_vault_json() {
    let temp = TestDir::new();
    let vault = temp.path.join("vault");
    let vault_str = vault.to_str().expect("utf8 vault");

    let init = json_output(&cairn(&["init", vault_str, "--json"], None));
    assert_eq!(init["initialized"], true);
    assert_eq!(init["vault"], vault_str);
    assert_eq!(init["llm_adapter"], "pi");

    let doc = write_doc(
        &temp.path,
        "policy.md",
        "# 주문 부분 예약 정책\n\n가용 재고가 부족하면 가용 수량만큼 먼저 예약한다.\n",
    );
    let add = json_output(&cairn(&["add", &doc, "--vault", vault_str, "--json"], None));
    assert_eq!(add["queued"], true);
    let source_id = add["source"]["id"].as_str().expect("source id").to_owned();
    assert_eq!(source_id.len(), 64);
    assert_eq!(add["source"]["original_name"], "policy.md");

    let source = json_output(&cairn(
        &["source", &source_id, "L1", "--vault", vault_str, "--json"],
        None,
    ));
    assert_eq!(source["source_id"], source_id);
    assert_eq!(source["anchor"], "L1");
    assert_eq!(source["excerpt"], "# 주문 부분 예약 정책");
    assert_eq!(source["excerpt_hash"].as_str().expect("hash").len(), 64);
    assert!(source["matches_citations"].is_null());

    let lint = json_output(&cairn(&["lint", "--vault", vault_str, "--json"], None));
    assert_eq!(lint["status"]["pending_queue"], 1);
    assert_eq!(lint["ok"], false);
    assert!(
        lint["issues"]
            .as_array()
            .expect("issues")
            .iter()
            .any(|issue| { issue.as_str().unwrap_or("").contains("pending compile") })
    );

    let search = json_output(&cairn(
        &["search", "예약", "--vault", vault_str, "--json"],
        None,
    ));
    assert_eq!(search["query"], "예약");
    assert!(search["hits"].as_array().expect("hits").is_empty());

    let status = json_output(&cairn(&["status", "--vault", vault_str, "--json"], None));
    assert_eq!(status["node_count"], 0);
    assert_eq!(status["pending_queue"], 1);
    assert_eq!(status["git"]["is_repo"], true);
    assert_eq!(status["git"]["branch"], "main");
    assert_eq!(status["git"]["dirty"], true);

    let map = json_output(&cairn(&["map", "--vault", vault_str, "--json"], None));
    assert!(
        map["root"]
            .as_str()
            .expect("root")
            .contains("Knowledge Map")
    );
    assert!(map["topics"].as_array().expect("topics").is_empty());

    let conflicts = json_output(&cairn(&["conflicts", "--vault", vault_str, "--json"], None));
    assert_eq!(conflicts["total"], 0);
    assert!(conflicts["open"].as_array().expect("open").is_empty());
    assert!(
        conflicts["resolved"]
            .as_array()
            .expect("resolved")
            .is_empty()
    );

    let missing = temp.path.join("missing");
    let missing_str = missing.to_str().expect("utf8 missing");
    let failed = cairn(&["status", "--vault", missing_str, "--json"], None);
    assert!(!failed.status.success());
    let error_json: Value = serde_json::from_slice(&failed.stdout).expect("error json");
    assert!(
        error_json["error"]
            .as_str()
            .expect("error message")
            .contains("vault not found")
    );
}

#[cfg(unix)]
fn install_stub_cli(bin_dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(bin_dir).expect("create bin dir");
    let stub = bin_dir.join("claude");
    fs::write(&stub, STUB_CLAUDE).expect("write stub");
    let mut permissions = fs::metadata(&stub).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&stub, permissions).expect("chmod stub");
}

#[cfg(unix)]
const STUB_CLAUDE: &str = r#"#!/usr/bin/env python3
import sys, os, json, hashlib, re, time

prompt = sys.argv[-1] if len(sys.argv) > 1 else sys.stdin.read()
CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"

def ulid():
    ms = int(time.time() * 1000)
    val = (ms << 80) | int.from_bytes(os.urandom(10), 'big')
    chars = []
    for _ in range(26):
        chars.append(CROCKFORD[val & 31])
        val >>= 5
    return ''.join(reversed(chars))

def normalize_excerpt(text):
    text = text.replace('\r\n', '\n').replace('\r', '\n')
    lines = [line.rstrip() for line in text.split('\n')]
    start = 0
    end = len(lines)
    while start < end and lines[start] == '':
        start += 1
    while end > start and lines[end - 1] == '':
        end -= 1
    return '\n'.join(lines[start:end])

def lines_of(text):
    text = text.replace('\r\n', '\n').replace('\r', '\n')
    lines = text.split('\n')
    if lines and lines[-1] == '':
        lines.pop()
    return lines

if "Compile the following new sources" in prompt:
    blocks = re.findall(r'<source id="([0-9a-f]{64})"[^>]*>\n(.*?)\n</source>', prompt, re.S)
    ops = []
    batch = []
    for sid, content in blocks:
        batch.append(sid)
        lines = lines_of(content)
        n = max(1, len(lines))
        anchor = f"L1-L{n}" if n > 1 else "L1"
        excerpt = "\n".join(lines[:n])
        h = hashlib.sha256(normalize_excerpt(excerpt).encode()).hexdigest()
        title = next((ln.strip().lstrip('#').strip() for ln in lines if ln.strip()), "untitled")
        title = title[:80]
        summary = (title + " 요약")[:400]
        node = {
            "id": ulid(),
            "kind": "decision",
            "title": title,
            "summary": summary,
            "status": {"state": "active"},
            "confidence": "high",
            "valid_until": None,
            "topics": ["general"],
            "entities": ["지식"],
            "citations": [{"source_id": sid, "anchor": anchor, "excerpt_hash": h}],
            "links": [],
            "body": "\n".join(lines),
            "updated_at": int(time.time()),
        }
        ops.append({"op": "create_node", "data": node})
    patch = {"batch_sources": batch, "summary": f"compile {len(batch)} source(s)", "ops": ops}
    out = json.dumps(patch, ensure_ascii=False)
elif "answer_markdown" in prompt:
    ids = re.findall(r'<node id="([0-9A-Z]{26})"', prompt)
    if ids:
        first = ids[0]
        answer = {
            "answer_markdown": f"저장소 근거에 따르면 해당 정책이 기록되어 있습니다. [1:{first}]",
            "used_nodes": [first],
            "gaps": [],
            "trace": {"topics": ["general"], "search_queries": [], "node_ids": [first]},
        }
    else:
        answer = {"answer_markdown": "저장소에서 근거를 찾지 못했습니다.", "used_nodes": [], "gaps": ["no evidence"], "trace": {}}
    out = json.dumps(answer, ensure_ascii=False)
elif '"topic_maps"' in prompt:
    out = json.dumps({"topic_maps": [], "queries": []})
else:
    out = json.dumps({"answer_markdown": "근거 없음", "used_nodes": [], "gaps": ["unknown prompt"], "trace": {}}, ensure_ascii=False)

print(json.dumps({"result": out}, ensure_ascii=False))
"#;

#[cfg(unix)]
#[test]
fn cli_compile_search_ask_and_source_with_stub_llm() {
    let temp = TestDir::new();
    let vault = temp.path.join("vault");
    let vault_str = vault.to_str().expect("utf8 vault");
    let bin_dir = temp.path.join("bin");
    install_stub_cli(&bin_dir);
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let init = json_output(&cairn(&["init", vault_str, "--json"], Some(&path_env)));
    assert_eq!(init["initialized"], true);
    let config_path = vault.join("vault.toml");
    let config = fs::read_to_string(&config_path)
        .expect("read config")
        .replace(
            "primary_adapter = \"pi\"",
            "primary_adapter = \"claude_cli\"",
        );
    fs::write(&config_path, config).expect("write config");

    let doc1 = write_doc(
        &temp.path,
        "booking.md",
        "# 주문 부분 예약 정책\n\n가용 재고가 부족하면 가용 수량만큼 먼저 예약하고 나머지는 미예약으로 남긴다.\n",
    );
    let doc2 = write_doc(
        &temp.path,
        "stock.md",
        "# 가용 재고 계산\n\n가용 재고는 입고 수량에서 파손 격리 수량을 뺀 값이다.\n",
    );
    let add1 = json_output(&cairn(
        &["add", &doc1, "--vault", vault_str, "--json"],
        Some(&path_env),
    ));
    let source1 = add1["source"]["id"].as_str().expect("source id").to_owned();
    json_output(&cairn(
        &["add", &doc2, "--vault", vault_str, "--json"],
        Some(&path_env),
    ));

    let compiled = json_output(&cairn(
        &["compile", "--vault", vault_str, "--json"],
        Some(&path_env),
    ));
    assert_eq!(compiled["batches"].as_array().expect("batches").len(), 1);
    assert_eq!(compiled["batches"][0]["status"], "committed");
    assert_eq!(compiled["remaining_pending"], 0);
    assert!(compiled["batches"][0]["commit"].as_str().is_some());
    assert_eq!(
        compiled["batches"][0]["created_nodes"]
            .as_array()
            .expect("nodes")
            .len(),
        2
    );

    let search = json_output(&cairn(
        &["search", "예약", "--vault", vault_str, "--json"],
        Some(&path_env),
    ));
    assert!(!search["hits"].as_array().expect("hits").is_empty());

    let ask = json_output(&cairn(
        &[
            "ask",
            "주문 부분 예약 정책은 어떻게 동작하나?",
            "--vault",
            vault_str,
            "--json",
        ],
        Some(&path_env),
    ));
    assert!(
        ask["answer_markdown"]
            .as_str()
            .expect("answer")
            .contains("[1:")
    );
    assert!(!ask["used_nodes"].as_array().expect("used").is_empty());
    assert!(ask["gaps"].as_array().expect("gaps").is_empty());
    assert_eq!(ask["trace"]["answer_ai_used"], true);
    assert!(
        !ask["trace"]["read_nodes"]
            .as_array()
            .expect("read")
            .is_empty()
    );

    let slice = json_output(&cairn(
        &["source", &source1, "L1-L3", "--vault", vault_str, "--json"],
        Some(&path_env),
    ));
    assert_eq!(slice["matches_citations"], true);
    assert_eq!(slice["excerpt_hash"].as_str().expect("hash").len(), 64);

    let lint = json_output(&cairn(
        &["lint", "--vault", vault_str, "--json"],
        Some(&path_env),
    ));
    assert_eq!(lint["status"]["node_count"], 2);
    assert_eq!(lint["status"]["pending_queue"], 0);
}

#[test]
fn cli_no_longer_contains_the_ui_server_subcommand() {
    let output = cairn(&["ui", "--no-open"], None);
    assert!(
        !output.status.success(),
        "cairn CLI must not expose the removed UI server subcommand"
    );
    let help = cairn(&["--help"], None);
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(
        !help_text.contains("\n  ui "),
        "help still lists ui: {help_text}"
    );
}
