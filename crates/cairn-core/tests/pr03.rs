use cairn_core::index::{self, SearchIndex, index_db_path};
use cairn_core::{
    CitationAnchor, Confidence, Edge, EdgeRel, ExcerptHash, KnowledgeNode, NodeId, NodeKind,
    NodeStatus, SourceId, TopicSlug, Vault,
};
use std::fs;
use std::path::PathBuf;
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
            "cairn-core-pr03-{}-{nanos}-{sequence}",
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

fn make_node(title: &str, summary: &str, body: &str, links: Vec<Edge>) -> KnowledgeNode {
    let source_id = SourceId::from_bytes(b"pr03-fixture-source");
    let citation = CitationAnchor {
        source_id: source_id.clone(),
        anchor: "L1".to_owned(),
        excerpt_hash: ExcerptHash::from_bytes(b"excerpt"),
    };
    KnowledgeNode {
        id: NodeId::new(),
        kind: NodeKind::Decision,
        title: title.to_owned(),
        summary: summary.to_owned(),
        status: NodeStatus::Active,
        confidence: Confidence::High,
        valid_until: None,
        topics: vec![TopicSlug::parse("inventory-policy").expect("valid topic")],
        entities: vec!["주문 예약".to_owned()],
        citations: vec![citation],
        links,
        body: body.to_owned(),
        updated_at: 1,
    }
}

#[test]
fn korean_spacing_and_josa_variation_matches() {
    let (_directory, vault) = test_vault();
    let target = make_node(
        "주문 부분 예약 정책",
        "가용 재고가 주문량보다 부족할 때 가용 수량만큼 먼저 예약한다.",
        "가용 재고는 입고 수량에서 파손 격리 수량을 뺀 값이다.",
        Vec::new(),
    );
    let other = make_node(
        "반품 처리 절차",
        "반품은 입고 후 7일 이내에만 접수한다.",
        "반품 접수는 고객센터에서 처리한다.",
        Vec::new(),
    );
    vault.write_node(&target).expect("write target");
    vault.write_node(&other).expect("write other");
    index::sync(&vault).expect("sync index");

    let hits = index::search(&vault, "부분예약을", 10).expect("search josa variant");

    assert!(
        hits.iter().any(|hit| hit.node_id == target.id),
        "expected target in hits: {hits:?}"
    );
    assert!(
        hits.iter().all(|hit| hit.node_id != other.id),
        "unrelated node should not match: {hits:?}"
    );
    let hit = hits
        .iter()
        .find(|hit| hit.node_id == target.id)
        .expect("target hit");
    assert_eq!(hit.summary, target.summary);
    assert!(hit.score > 0.0);
}

#[test]
fn two_char_keyword_search_uses_word_and_like() {
    let (_directory, vault) = test_vault();
    let titled = make_node(
        "재고 관리 원칙",
        "재고는 실사 기준으로 관리한다.",
        "매월 말 재고 실사를 수행한다.",
        Vec::new(),
    );
    let body_only = make_node(
        "입고 검수 절차",
        "입고 수량을 검수하고 파손을 분리한다.",
        "검수 후 안전 재고량을 함께 기록한다.",
        Vec::new(),
    );
    let unrelated = make_node(
        "배송 정책",
        "배송은 영업일 기준 2일이 걸린다.",
        "제주 지역은 추가 요금이 붙는다.",
        Vec::new(),
    );
    vault.write_node(&titled).expect("write titled");
    vault.write_node(&body_only).expect("write body only");
    vault.write_node(&unrelated).expect("write unrelated");
    index::sync(&vault).expect("sync index");

    let hits = index::search(&vault, "재고", 10).expect("search two char keyword");
    let ids: Vec<_> = hits.iter().map(|hit| hit.node_id.clone()).collect();

    assert!(ids.contains(&titled.id), "hits: {hits:?}");
    assert!(ids.contains(&body_only.id), "hits: {hits:?}");
    assert!(!ids.contains(&unrelated.id), "hits: {hits:?}");
}

#[test]
fn one_hop_expands_depends_on_and_contradicts_only() {
    let (_directory, vault) = test_vault();
    let dep = make_node(
        "의존 대상 노드",
        "재고 계산 규칙을 담은 의존 문서다.",
        "재고 계산 규칙 본문.",
        Vec::new(),
    );
    let contra = make_node(
        "모순 주장 노드",
        "반대되는 주장을 담은 문서다.",
        "반대 주장 본문.",
        Vec::new(),
    );
    let supports = make_node(
        "보조 노드",
        "지지하는 참고 자료 문서다.",
        "보조 자료 본문.",
        Vec::new(),
    );
    let unrelated = make_node(
        "무관한 노드",
        "배송 일정에 대한 내용이다.",
        "배송 본문.",
        Vec::new(),
    );
    let seed = make_node(
        "예약 정책 핵심 노드",
        "예약 정책의 기준을 정의한다.",
        "예약 정책은 가용 재고 범위에서만 적용한다.",
        vec![
            Edge {
                rel: EdgeRel::DependsOn,
                target: dep.id.clone(),
            },
            Edge {
                rel: EdgeRel::Contradicts,
                target: contra.id.clone(),
            },
            Edge {
                rel: EdgeRel::Supports,
                target: supports.id.clone(),
            },
        ],
    );
    for node in [&dep, &contra, &supports, &unrelated, &seed] {
        vault.write_node(node).expect("write node");
    }
    index::sync(&vault).expect("sync index");

    let hits = index::search(&vault, "예약정책", 10).expect("search seed");
    let ids: Vec<_> = hits.iter().map(|hit| hit.node_id.clone()).collect();

    assert_eq!(
        ids.first(),
        Some(&seed.id),
        "seed should rank first: {hits:?}"
    );
    assert!(
        ids.contains(&dep.id),
        "depends_on neighbor missing: {hits:?}"
    );
    assert!(
        ids.contains(&contra.id),
        "contradicts neighbor missing: {hits:?}"
    );
    assert!(
        !ids.contains(&supports.id),
        "supports should not expand: {hits:?}"
    );
    assert!(
        !ids.contains(&unrelated.id),
        "unrelated should not expand: {hits:?}"
    );
    assert!(
        hits.iter()
            .find(|hit| hit.node_id == dep.id)
            .unwrap()
            .expanded,
        "dependency hit should be marked expanded"
    );
    assert!(
        !hits
            .iter()
            .find(|hit| hit.node_id == seed.id)
            .unwrap()
            .expanded
    );

    let contra_score = hits
        .iter()
        .find(|hit| hit.node_id == contra.id)
        .unwrap()
        .score;
    let seed_score = hits
        .iter()
        .find(|hit| hit.node_id == seed.id)
        .unwrap()
        .score;
    assert!(contra_score < seed_score, "expanded score should be lower");
}

#[test]
fn corrupt_index_is_deleted_and_rebuilt() {
    let (_directory, vault) = test_vault();
    let node = make_node(
        "부패 복구 노드",
        "인덱스 손상 후에도 검색되어야 한다.",
        "손상 복구는 재구축으로 처리한다.",
        Vec::new(),
    );
    vault.write_node(&node).expect("write node");
    let first = index::sync(&vault).expect("initial sync");
    assert_eq!(first.indexed, 1);

    let db_path = index_db_path(vault.root());
    assert!(db_path.is_file());
    fs::write(
        &db_path,
        b"not a sqlite database; deliberate corruption bytes",
    )
    .expect("corrupt db");

    let second = index::sync(&vault).expect("sync after corruption");
    assert!(
        second.rebuilt,
        "corruption should trigger rebuild: {second:?}"
    );
    assert_eq!(second.indexed, 1);
    assert_eq!(second.scanned, 1);

    let index = SearchIndex::open(vault.root()).expect("reopen rebuilt index");
    assert_eq!(index.node_count().expect("node count"), 1);
    let hits = index.search("복구", 10).expect("search rebuilt index");
    assert!(hits.iter().any(|hit| hit.node_id == node.id));
}

#[test]
fn incremental_sync_reindexes_only_modified_file() {
    let (_directory, vault) = test_vault();
    let mut first = make_node(
        "증분 노드 하나",
        "처음에는 알파토큰을 포함한다.",
        "본문 하나.",
        Vec::new(),
    );
    let second = make_node(
        "증분 노드 둘",
        "두 번째 노드는 변경되지 않는다.",
        "본문 둘.",
        Vec::new(),
    );
    let third = make_node(
        "증분 노드 셋",
        "세 번째 노드도 변경되지 않는다.",
        "본문 셋.",
        Vec::new(),
    );
    vault.write_node(&first).expect("write first");
    vault.write_node(&second).expect("write second");
    vault.write_node(&third).expect("write third");

    let initial = index::sync(&vault).expect("initial sync");
    assert_eq!(initial.scanned, 3);
    assert_eq!(initial.indexed, 3);

    first.summary = "수정 후 베타토큰을 포함한다.".to_owned();
    vault.write_node(&first).expect("rewrite first");

    let incremental = index::sync(&vault).expect("incremental sync");
    assert_eq!(incremental.scanned, 3);
    assert_eq!(incremental.indexed, 1);
    assert_eq!(incremental.unchanged, 2);
    assert_eq!(incremental.removed, 0);
    assert!(!incremental.rebuilt);

    let old_hits = index::search(&vault, "알파토큰", 10).expect("search old token");
    assert!(
        old_hits.is_empty(),
        "old token should be gone: {old_hits:?}"
    );
    let new_hits = index::search(&vault, "베타토큰", 10).expect("search new token");
    assert!(new_hits.iter().any(|hit| hit.node_id == first.id));
}

#[test]
fn live_fifty_mixed_nodes_survive_cairn_deletion_with_same_order() {
    let (_directory, vault) = test_vault();
    for position in 0..50_usize {
        let korean_title = format!("예약 정책 노드 {position:02}");
        let english_title = format!("Reservation Policy Node {position:02}");
        let title = if position % 2 == 0 {
            korean_title.as_str()
        } else {
            english_title.as_str()
        };
        let summary = if position % 2 == 0 {
            format!("예약 정책과 가용 재고를 설명하는 한국어 노드 {position}.")
        } else {
            format!("English reservation policy summary with available stock {position}.")
        };
        let body =
            format!("예약 정책 본문 {position} reservation policy body {position} 재고 확인 절차.");
        let node = make_node(title, &summary, &body, Vec::new());
        vault.write_node(&node).expect("write live node");
    }

    let initial = index::sync(&vault).expect("initial live sync");
    assert_eq!(initial.scanned, 50);
    assert_eq!(initial.indexed, 50);
    let before = index::search(&vault, "예약 정책", 50).expect("search before delete");
    assert!(!before.is_empty());
    let before_ids: Vec<NodeId> = before.iter().map(|hit| hit.node_id.clone()).collect();

    fs::remove_dir_all(vault.root().join(".cairn")).expect("delete .cairn directory");
    assert!(!index_db_path(vault.root()).exists());

    let rebuilt = index::sync(&vault).expect("sync after .cairn deletion");
    assert_eq!(rebuilt.scanned, 50);
    assert_eq!(rebuilt.indexed, 50);
    let after = index::search(&vault, "예약 정책", 50).expect("search after rebuild");
    let after_ids: Vec<NodeId> = after.iter().map(|hit| hit.node_id.clone()).collect();

    assert_eq!(
        after_ids, before_ids,
        "ID order must be identical after rebuild"
    );
    assert_eq!(after.len(), before.len());
    let index = SearchIndex::open(vault.root()).expect("open rebuilt index");
    assert_eq!(index.node_count().expect("node count"), 50);
    println!(
        "live_fifty_mixed_nodes: nodes=50 results_after_rebuild={} order_identical=true",
        after_ids.len()
    );
}

#[test]
fn bench_fts_1000_nodes() {
    let (_directory, vault) = test_vault();
    let topics = [
        "예약 정책",
        "재고 관리",
        "주문 처리",
        "반품 절차",
        "배송 규정",
        "출고 검수",
        "입고 등록",
        "파손 격리",
        "가용 수량",
        "안전 재고",
        "Reservation Policy",
        "Inventory Control",
        "Order Fulfillment",
        "Return Process",
        "Shipping Rules",
        "Dispatch Review",
        "Inbound Registry",
        "Damage Quarantine",
        "Available Quantity",
        "Safety Stock",
    ];
    for position in 0..1000_usize {
        let topic = topics[position % topics.len()];
        let title = format!("{topic} 문서 {position:04}");
        let summary = format!("{topic}에 대한 한국어와 English 혼합 요약 {position}.");
        let body = format!(
            "{topic} 본문입니다. 예약 정책과 재고 관리 절차를 설명하고 reservation policy inventory control 내용을 포함한다. 문서 번호 {position}."
        );
        let node = make_node(&title, &summary, &body, Vec::new());
        vault.write_node(&node).expect("write benchmark node");
    }

    let reindex_start = Instant::now();
    let report = index::sync(&vault).expect("full reindex");
    let reindex_elapsed = reindex_start.elapsed();
    assert_eq!(report.indexed, 1000);

    let index = SearchIndex::open(vault.root()).expect("open benchmark index");
    let queries = [
        "예약 정책",
        "재고 관리",
        "주문 처리",
        "반품 절차",
        "배송 규정",
        "출고 검수",
        "입고 등록",
        "파손 격리",
        "가용 수량",
        "안전 재고",
        "Reservation Policy",
        "Inventory Control",
        "Order Fulfillment",
        "Return Process",
        "Shipping Rules",
        "Dispatch Review",
        "Inbound Registry",
        "Damage Quarantine",
        "Available Quantity",
        "Safety Stock",
    ];
    let mut timings = Vec::new();
    for round in 0..3 {
        for query in queries {
            let start = Instant::now();
            let hits = index.search(query, 12).expect("benchmark search");
            let elapsed = start.elapsed();
            assert!(!hits.is_empty(), "query {query} returned no hits");
            if round > 0 {
                timings.push(elapsed);
            }
        }
    }
    let mut sorted = timings.clone();
    sorted.sort();
    let p95_index = (sorted.len() * 95).div_ceil(100).saturating_sub(1);
    let p95 = sorted[p95_index];
    let median = sorted[sorted.len() / 2];

    println!(
        "bench_fts_1000_nodes reindex_ms={:.2} search_p95_ms={:.2} search_median_ms={:.2} samples={} reindex_limit_ms=2000 p95_limit_ms=50",
        reindex_elapsed.as_secs_f64() * 1000.0,
        p95.as_secs_f64() * 1000.0,
        median.as_secs_f64() * 1000.0,
        sorted.len(),
    );
    assert!(
        reindex_elapsed < Duration::from_millis(2000),
        "1000 node full reindex took {reindex_elapsed:?}"
    );
    assert!(p95 < Duration::from_millis(50), "search P95 took {p95:?}");
}

#[test]
fn search_excludes_retired_nodes_and_readonly_matches_index() {
    let (_directory, vault) = test_vault();
    let active = make_node(
        "주문 부분 예약 정책",
        "가용 재고가 부족하면 부분 예약한다.",
        "부분 예약 규칙 본문.",
        Vec::new(),
    );
    let mut superseded = make_node(
        "폐기된 부분 예약 정책",
        "이전 부분 예약 정책이다.",
        "부분 예약 이전 규칙.",
        Vec::new(),
    );
    superseded.status = NodeStatus::Superseded {
        by: active.id.clone(),
    };
    let mut archived = make_node(
        "보관된 부분 예약 정책",
        "보관된 부분 예약 정책이다.",
        "부분 예약 보관 규칙.",
        Vec::new(),
    );
    archived.status = NodeStatus::Archived;
    for node in [&active, &superseded, &archived] {
        vault.write_node(node).expect("write node");
    }
    index::sync(&vault).expect("sync index");

    let hits = index::search(&vault, "부분예약을", 10).expect("indexed search");
    let ids: Vec<_> = hits.iter().map(|hit| hit.node_id.clone()).collect();
    assert!(ids.contains(&active.id), "active node missing: {hits:?}");
    assert!(
        !ids.contains(&superseded.id),
        "superseded node returned: {hits:?}"
    );
    assert!(
        !ids.contains(&archived.id),
        "archived node returned: {hits:?}"
    );

    let readonly = cairn_core::pipeline::vault_search_readonly(&vault, "부분예약을", 10)
        .expect("readonly search with index");
    let readonly_ids: Vec<_> = readonly.iter().map(|hit| hit.node_id.clone()).collect();
    assert_eq!(readonly_ids, vec![active.id.clone()]);

    fs::remove_file(index_db_path(vault.root())).expect("remove index");
    let fallback = cairn_core::pipeline::vault_search_readonly(&vault, "부분예약을", 10)
        .expect("readonly in-memory fallback");
    let fallback_ids: Vec<_> = fallback.iter().map(|hit| hit.node_id.clone()).collect();
    assert_eq!(fallback_ids, vec![active.id]);
}

#[test]
fn bench_topic_routing_accuracy_1000_nodes() {
    let (_directory, vault) = test_vault();
    let topics = [
        "예약 정책",
        "재고 관리",
        "주문 처리",
        "반품 절차",
        "배송 규정",
        "출고 검수",
        "입고 등록",
        "파손 격리",
        "가용 수량",
        "안전 재고",
        "예약 확정",
        "재고 실사",
        "주문 취소",
        "반품 회수",
        "배송 지연",
        "출고 지시",
        "입고 검수",
        "파손 보상",
        "가용 재고",
        "안전 점검",
    ];
    let mut node_topics = std::collections::BTreeMap::new();
    for position in 0..1000_usize {
        let topic = topics[position % topics.len()];
        let topic_slug = format!("topic-{:02}", position % topics.len());
        let title = format!("{topic} 문서 {position:04}");
        let summary = format!("{topic}에 대한 절차와 기준을 정리한다. 번호 {position}.");
        let body = format!("{topic}을 처리하는 방법과 예외 조건을 설명한다. 문서 {position}.");
        let mut node = make_node(&title, &summary, &body, Vec::new());
        node.topics = vec![TopicSlug::parse(&topic_slug).expect("topic")];
        node.entities = Vec::new();
        node_topics.insert(node.id.clone(), topic_slug);
        vault.write_node(&node).expect("write routing node");
    }
    index::sync(&vault).expect("index routing nodes");
    let index = SearchIndex::open(vault.root()).expect("open routing index");

    let mut routed_at_12 = 0_usize;
    let mut top1 = 0_usize;
    let mut timings = Vec::new();
    for (topic_index, topic) in topics.iter().enumerate() {
        let expected_topic = format!("topic-{topic_index:02}");
        let query = if topic_index % 2 == 0 {
            format!("{topic}을")
        } else {
            format!("{}은", topic.replace(' ', ""))
        };
        let start = Instant::now();
        let hits = index.search(&query, 12).expect("routing search");
        timings.push(start.elapsed());
        let hit_topics: Vec<&str> = hits
            .iter()
            .filter_map(|hit| node_topics.get(&hit.node_id).map(String::as_str))
            .collect();
        if hit_topics.iter().any(|slug| *slug == expected_topic) {
            routed_at_12 += 1;
        }
        if hit_topics
            .first()
            .is_some_and(|slug| *slug == expected_topic)
        {
            top1 += 1;
        }
    }
    timings.sort();
    let p95 = timings[(timings.len() * 95).div_ceil(100).saturating_sub(1)];
    let recall = routed_at_12 as f64 / topics.len() as f64;
    let top1_rate = top1 as f64 / topics.len() as f64;
    println!(
        "bench_topic_routing_accuracy_1000_nodes recall_at_12={:.2} top1={:.2} queries={} p95_ms={:.2}",
        recall,
        top1_rate,
        topics.len(),
        p95.as_secs_f64() * 1000.0
    );
    assert!(
        recall >= 0.9,
        "topic routing recall@12 dropped to {recall:.2}"
    );
    assert!(p95 < Duration::from_millis(50), "routing P95 took {p95:?}");
}

#[test]
fn section_search_and_topic_context_index_are_available() {
    let (_directory, vault) = test_vault();
    let mut node = make_node(
        "주제 없는 문서",
        "별도 요약",
        "# 부분 예약\n\n재고가 부족하면 부분 예약한다.",
        Vec::new(),
    );
    node.topics = vec![TopicSlug::parse("hidden-topic").expect("topic")];
    node.entities = Vec::new();
    vault.write_node(&node).expect("write section node");
    index::sync(&vault).expect("sync sections");

    let search_index = SearchIndex::open(vault.root()).expect("open index");
    let sections = search_index
        .search_sections("부분 예약", 5)
        .expect("search sections");
    assert!(
        sections
            .iter()
            .any(|section| section.node_id == node.id && section.heading.contains("부분 예약")),
        "sections: {sections:?}"
    );
    let topic_hits = search_index
        .search("hidden-topic", 10)
        .expect("topic search");
    assert!(
        topic_hits.iter().any(|hit| hit.node_id == node.id),
        "topic context should be indexed: {topic_hits:?}"
    );
}
