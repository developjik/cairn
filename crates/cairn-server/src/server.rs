//! Local loopback HTTP/SSE server for Cairn.
//!
//! The server binds `127.0.0.1` only, serves the embedded static UI, and protects
//! `/api/*` with a per-run session token carried by the `X-Cairn-Token` header, the
//! `cairn_session` HttpOnly cookie, or both. The browser bootstraps the cookie from
//! a URL fragment, so the token is never sent in a query string or HTTP request
//! line.

use axum::body::Body;
use axum::extract::multipart::Multipart;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cairn_core::SearchHit;
use cairn_core::agent::{AgentHealth, check_health};
use cairn_core::domain::{EdgeRel, KnowledgeNode, NodeId, NodeStatus, SourceRecord};
use cairn_core::git;
use cairn_core::llm::CancelFlag;
use cairn_core::pipeline::{
    AskResult, CompileProgressSink, CompileResult, ConflictResolutionChoice, ConflictsReport,
    IngestInput, LintReport, MapView, PipelineError, QueueActionReport, ResolveConflictResult,
    StaleNode, StatusReport, VaultService, vault_ask_multi, vault_ask_registry,
    vault_search_readonly,
};
use cairn_core::registry::Registry;
use futures_util::Stream;
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::path::Path as FsPath;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const EXPIRE_WINDOW_DAYS: i64 = 30;

static RUN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

#[derive(Clone, Debug, Serialize)]
pub struct PipelineEvent {
    pub run_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub status: String,
    pub message: String,
    pub ts: u64,
    pub data: Value,
}

#[derive(Clone)]
pub struct AppState {
    pub service: Arc<VaultService>,
    pub token: String,
    pub events: broadcast::Sender<PipelineEvent>,
    pub runs: Arc<Mutex<HashMap<String, CancelFlag>>>,
}

impl AppState {
    pub fn new(service: VaultService, token: impl Into<String>) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            service: Arc::new(service),
            token: token.into(),
            events,
            runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn emit(&self, event: PipelineEvent) {
        let _ = self.events.send(event);
    }

    fn register_run(&self, run_id: &str) -> CancelFlag {
        let flag = CancelFlag::default();
        if let Ok(mut runs) = self.runs.lock() {
            runs.insert(run_id.to_owned(), flag.clone());
        }
        flag
    }

    fn finish_run(&self, run_id: &str) {
        if let Ok(mut runs) = self.runs.lock() {
            runs.remove(run_id);
        }
    }

    fn cancel_run(&self, run_id: &str) -> bool {
        match self.runs.lock() {
            Ok(runs) => match runs.get(run_id) {
                Some(flag) => {
                    flag.store(true, Ordering::SeqCst);
                    true
                }
                None => false,
            },
            Err(_) => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit_stage(
        &self,
        run_id: &str,
        stage: u8,
        key: &str,
        label: &str,
        status: &str,
        message: impl Into<String>,
        data: Value,
    ) {
        self.emit(PipelineEvent {
            run_id: run_id.to_owned(),
            kind: "stage".to_owned(),
            stage: Some(stage),
            key: Some(key.to_owned()),
            label: Some(label.to_owned()),
            status: status.to_owned(),
            message: message.into(),
            ts: now_unix(),
            data,
        });
    }
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
}

impl From<PipelineError> for ApiError {
    fn from(error: PipelineError) -> Self {
        let status = match &error {
            PipelineError::InvalidArgument(_) => StatusCode::BAD_REQUEST,
            PipelineError::Vault(cairn_core::vault::VaultError::Domain(_)) => {
                StatusCode::BAD_REQUEST
            }
            PipelineError::NotFound(_) | PipelineError::VaultNotFound { .. } => {
                StatusCode::NOT_FOUND
            }
            PipelineError::Git(
                git::GitError::NoRemote { .. }
                | git::GitError::DirtyWorktree(_)
                | git::GitError::NoCompileCommit
                | git::GitError::RevertConflict { .. }
                | git::GitError::MergeConflict { .. },
            ) => StatusCode::BAD_REQUEST,
            PipelineError::Llm(cairn_core::llm::LlmError::RateLimited { .. }) => {
                StatusCode::TOO_MANY_REQUESTS
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            status,
            message: error.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

#[derive(Clone, Debug, Serialize)]
struct TopicCard {
    slug: String,
    title: String,
    node_count: usize,
    map_file: Option<String>,
    updated_at: Option<u64>,
    conflict_count: usize,
    summary: String,
    node_ids: Vec<NodeId>,
}

#[derive(Clone, Debug, Serialize)]
struct EdgeView {
    from: String,
    to: String,
    rel: String,
    weight: usize,
}

#[derive(Clone, Debug, Serialize)]
struct LinkView {
    node_id: String,
    title: String,
    rel: String,
}

#[derive(Clone, Debug, Serialize)]
struct MentionView {
    node_id: String,
    title: String,
}

#[derive(Clone, Debug, Serialize)]
struct MapResponse {
    root: String,
    root_tokens: usize,
    selected_topic: Option<String>,
    topic_content: Option<String>,
    topics: Vec<TopicCard>,
    nodes: Vec<KnowledgeNode>,
    edges: Vec<EdgeView>,
    backlinks: BTreeMap<String, Vec<LinkView>>,
    unlinked_mentions: BTreeMap<String, Vec<MentionView>>,
    open_conflicts: usize,
    generated_at: u64,
}

#[derive(Clone, Debug, Serialize)]
struct StatusResponse {
    #[serde(flatten)]
    status: StatusReport,
    expiring_soon: Vec<StaleNode>,
}

#[derive(Clone, Debug, Serialize)]
struct DiffSummary {
    cancelled: bool,
    added: usize,
    updated: usize,
    superseded: usize,
    conflicts: usize,
    commit: Option<String>,
    batches: usize,
    compiled_sources: usize,
    remaining_pending: usize,
    rate_limited: bool,
    errors: Vec<String>,
    message: String,
}

#[derive(Clone, Debug, Serialize)]
struct CompileHttpResponse {
    run_id: String,
    #[serde(flatten)]
    compile: CompileResult,
    summary: DiffSummary,
}

#[derive(Debug, Serialize)]
struct IngestResponse {
    run_id: String,
    sources: Vec<SourceRecord>,
    source: Option<SourceRecord>,
    queued: bool,
}

#[derive(Clone, Debug, Serialize)]
struct ClaimExcerpt {
    source_id: String,
    anchor: String,
    excerpt_hash: String,
    excerpt: Option<String>,
    matches_citations: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
struct ClaimDetail {
    node: KnowledgeNode,
    excerpts: Vec<ClaimExcerpt>,
}

#[derive(Clone, Debug, Serialize)]
struct ConflictsResponse {
    #[serde(flatten)]
    report: ConflictsReport,
    claims: BTreeMap<String, ClaimDetail>,
}

#[derive(Debug, Deserialize)]
struct IngestJson {
    #[serde(alias = "content")]
    text: Option<String>,
    name: Option<String>,
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AskRequest {
    #[serde(alias = "q", alias = "question")]
    question: String,
    #[serde(default)]
    vaults: Vec<String>,
    #[serde(default)]
    read_only: bool,
}

#[derive(Debug, Deserialize)]
struct CompileRequest {
    run_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResolveRequest {
    choice: String,
    condition: Option<String>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn next_run_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let seq = RUN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("run-{millis}-{seq}")
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| {
            use std::io::Read;
            file.read_exact(&mut bytes)
        })
        .is_ok();
    if !filled {
        let mut seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0)
            ^ (std::process::id() as u64).rotate_left(17);
        for byte in &mut bytes {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *byte = (seed & 0xff) as u8;
        }
    }
    let mut token = String::with_capacity(32);
    for byte in bytes {
        token.push_str(&format!("{byte:02x}"));
    }
    token
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        axum::http::HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        "x-content-type-options",
        axum::http::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "x-frame-options",
        axum::http::HeaderValue::from_static("DENY"),
    );
    headers.insert(
        "referrer-policy",
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn require_token(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if !request.uri().path().starts_with("/api/") {
        return next.run(request).await;
    }
    let header_ok = request
        .headers()
        .get("x-cairn-token")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == state.token);
    let cookie_ok = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|cookies| {
            cookies.split(';').any(|pair| {
                pair.trim()
                    .strip_prefix("cairn_session=")
                    .is_some_and(|value| value == state.token)
            })
        });
    if header_ok || cookie_ok {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized: missing or invalid Cairn session" })),
        )
            .into_response()
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/styles.css", get(styles))
        .route("/app.js", get(app_js))
        .route("/favicon.svg", get(favicon))
        .route("/api/session", post(post_session))
        .route("/api/setup", get(get_setup).post(post_setup))
        .route("/api/map", get(get_map))
        .route("/api/ingest", post(post_ingest))
        .route("/api/compile", post(post_compile))
        .route("/api/compile/cancel", post(post_cancel_compile))
        .route("/api/queue/retry", post(post_queue_retry))
        .route("/api/queue/discard", post(post_queue_discard))
        .route("/api/search", get(get_search))
        .route("/api/ask", post(post_ask))
        .route("/api/sources/{id}/slice", get(get_source_slice))
        .route("/api/conflicts", get(get_conflicts))
        .route("/api/conflicts/{id}/resolve", post(post_resolve_conflict))
        .route("/api/sync", post(post_sync))
        .route("/api/status", get(get_status))
        .route("/api/lint", get(get_lint))
        .route("/api/health", get(get_health))
        .route("/api/revert", post(post_revert))
        .route("/api/recover", post(post_recover))
        .route("/api/events", get(get_events))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), require_token))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn serve_asset(name: &str, content_type: &'static str) -> Response {
    let Some(file) = Assets::get(name) else {
        return (
            StatusCode::NOT_FOUND,
            format!("missing embedded asset: {name}"),
        )
            .into_response();
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(file.data.into_owned()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn index() -> Response {
    serve_asset("index.html", "text/html; charset=utf-8").await
}

async fn styles() -> Response {
    serve_asset("styles.css", "text/css; charset=utf-8").await
}

async fn app_js() -> Response {
    serve_asset("app.js", "text/javascript; charset=utf-8").await
}

async fn favicon() -> Response {
    serve_asset("favicon.svg", "image/svg+xml").await
}

async fn post_session(State(state): State<AppState>) -> Response {
    let mut response = Json(json!({ "ok": true })).into_response();
    let cookie = format!(
        "cairn_session={}; HttpOnly; SameSite=Strict; Path=/",
        state.token
    );
    if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

async fn run_blocking<T, F>(state: &AppState, f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&VaultService) -> Result<T, PipelineError> + Send + 'static,
{
    let service = state.service.clone();
    let joined = tokio::task::spawn_blocking(move || f(service.as_ref()))
        .await
        .map_err(|error| ApiError::internal(format!("blocking task failed: {error}")))?;
    joined.map_err(ApiError::from)
}

fn slug_title(slug: &str) -> String {
    let words: Vec<String> = slug
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        slug.to_owned()
    } else {
        words.join(" ")
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    let mut out: String = value.chars().take(max).collect();
    if value.chars().count() > max {
        out.push('…');
    }
    out
}

fn edge_rel_label(rel: &EdgeRel) -> &'static str {
    match rel {
        EdgeRel::Supports => "supports",
        EdgeRel::Contradicts => "contradicts",
        EdgeRel::RelatesTo => "relates_to",
        EdgeRel::DependsOn => "depends_on",
    }
}

fn build_map_response(
    service: &VaultService,
    topic: Option<&str>,
) -> Result<MapResponse, PipelineError> {
    let view: MapView = service.vault_map(topic)?;
    let nodes_map = service.vault().read_nodes()?;
    let conflicts = service.vault_conflicts()?;
    let visible = |node: &KnowledgeNode| {
        matches!(
            &node.status,
            NodeStatus::Active | NodeStatus::Conflicting { .. }
        )
    };
    let mut conflict_counts: BTreeMap<String, usize> = BTreeMap::new();
    for open in &conflicts.open {
        *conflict_counts
            .entry(open.conflict.topic.as_str().to_owned())
            .or_insert(0) += 1;
    }
    let mut nodes: Vec<KnowledgeNode> = nodes_map.values().cloned().collect();
    nodes.sort_by(|left, right| left.id.cmp(&right.id));

    let mut topics = Vec::new();
    for topic in &view.topics {
        let mut topic_nodes: Vec<&KnowledgeNode> = nodes
            .iter()
            .filter(|node| {
                visible(node) && node.topics.iter().any(|slug| slug.as_str() == topic.slug)
            })
            .collect();
        topic_nodes.sort_by_key(|node| std::cmp::Reverse(node.updated_at));
        let updated_at = topic_nodes.iter().map(|node| node.updated_at).max();
        let summary = topic_nodes
            .first()
            .map(|node| truncate_chars(&node.summary, 140))
            .unwrap_or_default();
        let node_ids = topic_nodes.iter().map(|node| node.id.clone()).collect();
        topics.push(TopicCard {
            slug: topic.slug.clone(),
            title: slug_title(&topic.slug),
            node_count: topic.node_count,
            map_file: topic.map_file.clone(),
            updated_at,
            conflict_count: *conflict_counts.get(&topic.slug).unwrap_or(&0),
            summary,
            node_ids,
        });
    }

    let mut edge_weights: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for node in &nodes {
        if !visible(node) {
            continue;
        }
        let from_topics: BTreeSet<&str> = node.topics.iter().map(|slug| slug.as_str()).collect();
        for link in &node.links {
            let Some(target) = nodes_map.get(&link.target) else {
                continue;
            };
            if !visible(target) {
                continue;
            }
            let rel = match link.rel {
                EdgeRel::Supports => "supports",
                EdgeRel::Contradicts => "contradicts",
                EdgeRel::RelatesTo => "relates_to",
                EdgeRel::DependsOn => "depends_on",
            };
            for from in &from_topics {
                for to in target.topics.iter().map(|slug| slug.as_str()) {
                    if *from != to {
                        *edge_weights
                            .entry(((*from).to_owned(), to.to_owned(), rel.to_owned()))
                            .or_insert(0) += 1;
                    }
                }
            }
        }
    }
    let edges = edge_weights
        .into_iter()
        .map(|((from, to, rel), weight)| EdgeView {
            from,
            to,
            rel,
            weight,
        })
        .collect();

    let mut backlinks: BTreeMap<String, Vec<LinkView>> = BTreeMap::new();
    for node in &nodes {
        if !visible(node) {
            continue;
        }
        for link in &node.links {
            let Some(target) = nodes_map.get(&link.target) else {
                continue;
            };
            if !visible(target) {
                continue;
            }
            let rel = edge_rel_label(&link.rel).to_owned();
            let entry = backlinks.entry(target.id.as_str().to_owned()).or_default();
            if !entry
                .iter()
                .any(|item| item.node_id == node.id.as_str() && item.rel == rel)
            {
                entry.push(LinkView {
                    node_id: node.id.as_str().to_owned(),
                    title: node.title.clone(),
                    rel,
                });
            }
        }
    }
    let mut unlinked_mentions: BTreeMap<String, Vec<MentionView>> = BTreeMap::new();
    if let Some(selected) = topic {
        for node in &nodes {
            if !visible(node) || !node.topics.iter().any(|slug| slug.as_str() == selected) {
                continue;
            }
            let text = format!("{} {}", node.summary, node.body).to_lowercase();
            let mut mentions = Vec::new();
            for other in &nodes {
                if other.id == node.id || !visible(other) || other.title.chars().count() < 2 {
                    continue;
                }
                if node.links.iter().any(|link| link.target == other.id) {
                    continue;
                }
                let title_lower = other.title.to_lowercase();
                if text.contains(&title_lower)
                    && !mentions
                        .iter()
                        .any(|item: &MentionView| item.node_id == other.id.as_str())
                {
                    mentions.push(MentionView {
                        node_id: other.id.as_str().to_owned(),
                        title: other.title.clone(),
                    });
                }
            }
            mentions.truncate(8);
            if !mentions.is_empty() {
                unlinked_mentions.insert(node.id.as_str().to_owned(), mentions);
            }
        }
    }

    Ok(MapResponse {
        root: view.root,
        root_tokens: view.root_tokens,
        selected_topic: view.selected_topic,
        topic_content: view.topic_content,
        topics,
        nodes,
        edges,
        backlinks,
        unlinked_mentions,
        open_conflicts: conflicts.open.len(),
        generated_at: now_unix(),
    })
}

async fn get_map(
    State(state): State<AppState>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Result<Json<MapResponse>, ApiError> {
    let topic = params.get("topic").cloned();
    let response = run_blocking(&state, move |service| {
        build_map_response(service, topic.as_deref())
    })
    .await?;
    Ok(Json(response))
}

async fn get_setup(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let status = state.service.vault_status()?;
    let config = state.service.vault().config();
    Ok(Json(json!({
        "vault_name": config.name,
        "default_language": config.default_language,
        "llm": config.llm,
        "ingest": config.ingest,
        "first_run": status.node_count == 0 && status.pending_queue == 0,
    })))
}

#[derive(Deserialize)]
struct SetupUpdate {
    primary_adapter: String,
    provider: String,
    model: String,
    fallback_adapter: String,
    pi_profile: String,
    doc_converter: String,
    default_language: String,
}

async fn post_setup(
    State(state): State<AppState>,
    Json(payload): Json<SetupUpdate>,
) -> Result<Json<Value>, ApiError> {
    const ADAPTERS: [&str; 6] = [
        "pi",
        "claude_cli",
        "codex_cli",
        "gemini_cli",
        "http",
        "ollama",
    ];
    let primary = payload.primary_adapter.trim();
    if !ADAPTERS.contains(&primary) {
        return Err(ApiError::bad_request("unsupported primary_adapter"));
    }
    let fallback = payload.fallback_adapter.trim();
    if !fallback.is_empty() && !ADAPTERS.contains(&fallback) {
        return Err(ApiError::bad_request("unsupported fallback_adapter"));
    }
    let language = payload.default_language.trim().to_ascii_lowercase();
    if language.is_empty()
        || language.len() > 20
        || !language
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(ApiError::bad_request("invalid default_language"));
    }
    let vault = state.service.vault();
    let mut config = vault.config().clone();
    config.llm.primary_adapter = primary.to_owned();
    config.llm.provider = payload.provider.trim().to_owned();
    config.llm.model = payload.model.trim().to_owned();
    config.llm.fallback_adapter = fallback.to_owned();
    config.llm.pi_profile = if payload.pi_profile.trim().is_empty() {
        "isolated".to_owned()
    } else {
        payload.pi_profile.trim().to_owned()
    };
    config.ingest.doc_converter = payload.doc_converter.trim().to_owned();
    config.default_language = language;
    config
        .validate()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let serialized = toml::to_string_pretty(&config)
        .map_err(|error| ApiError::internal(format!("failed to serialize config: {error}")))?;
    cairn_core::atomic_write(&vault.root().join("vault.toml"), serialized.as_bytes())
        .map_err(|error| ApiError::internal(format!("failed to write vault.toml: {error}")))?;
    Ok(Json(json!({
        "ok": true,
        "restart_required": true,
        "message": "설정을 저장했습니다. 앱을 다시 시작하면 적용됩니다."
    })))
}

async fn get_status(State(state): State<AppState>) -> Result<Json<StatusResponse>, ApiError> {
    let response = run_blocking(&state, |service| {
        let status = service.vault_status()?;
        let nodes = service.vault().read_nodes()?;
        let today = today_ymd();
        let today_days = parse_ymd_days(&today).unwrap_or(0);
        let stale_ids: BTreeSet<String> = status
            .stale_nodes
            .iter()
            .map(|node| node.node_id.as_str().to_owned())
            .collect();
        let mut expiring_soon = Vec::new();
        for node in nodes.values() {
            if !matches!(
                &node.status,
                NodeStatus::Active | NodeStatus::Conflicting { .. }
            ) {
                continue;
            }
            let Some(valid_until) = &node.valid_until else {
                continue;
            };
            if stale_ids.contains(node.id.as_str()) {
                continue;
            }
            let Some(days) = parse_ymd_days(valid_until) else {
                continue;
            };
            let delta = days - today_days;
            if (0..=EXPIRE_WINDOW_DAYS).contains(&delta) {
                expiring_soon.push(StaleNode {
                    node_id: node.id.clone(),
                    title: node.title.clone(),
                    valid_until: valid_until.clone(),
                });
            }
        }
        expiring_soon.sort_by(|left, right| {
            left.valid_until
                .cmp(&right.valid_until)
                .then_with(|| left.node_id.cmp(&right.node_id))
        });
        Ok(StatusResponse {
            status,
            expiring_soon,
        })
    })
    .await?;
    Ok(Json(response))
}

async fn get_health(State(state): State<AppState>) -> Result<Json<AgentHealth>, ApiError> {
    let health = run_blocking(&state, |service| {
        check_health(service).map_err(|error| PipelineError::InvalidArgument(error.to_string()))
    })
    .await?;
    Ok(Json(health))
}

async fn get_lint(State(state): State<AppState>) -> Result<Json<LintReport>, ApiError> {
    let report = run_blocking(&state, |service| service.vault_lint()).await?;
    Ok(Json(report))
}

async fn post_ingest(
    State(state): State<AppState>,
    request: Request,
) -> Result<Json<IngestResponse>, ApiError> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let run_id = next_run_id();
    let inputs = if content_type.starts_with("multipart/form-data") {
        parse_multipart_inputs(request).await?
    } else {
        let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|error| ApiError::bad_request(format!("failed to read body: {error}")))?;
        let payload: IngestJson = serde_json::from_slice(&bytes)
            .map_err(|error| ApiError::bad_request(format!("invalid JSON body: {error}")))?;
        json_ingest_inputs(payload)
    };
    if inputs.is_empty() {
        return Err(ApiError::bad_request(
            "ingest requires text, url, or an uploaded file",
        ));
    }

    let service = state.service.clone();
    let joined = tokio::task::spawn_blocking(
        move || -> Result<Vec<(SourceRecord, bool)>, PipelineError> {
            let mut records = Vec::new();
            for input in &inputs {
                let record = service.vault_ingest(input)?;
                let queued = service.is_pending(&record.id)?;
                records.push((record, queued));
            }
            Ok(records)
        },
    )
    .await
    .map_err(|error| ApiError::internal(format!("ingest task failed: {error}")))?;
    let records = joined.map_err(ApiError::from)?;

    for (record, _) in &records {
        state.emit_stage(
            &run_id,
            1,
            "source_hash_saved",
            "원본 해시 저장",
            "done",
            format!(
                "{} 저장 · {}",
                record.original_name,
                &record.id.as_str()[..8]
            ),
            json!({
                "source_id": record.id,
                "name": record.original_name,
                "byte_len": record.byte_len,
            }),
        );
    }

    let queued = records.iter().any(|(_, queued)| *queued);
    let sources: Vec<SourceRecord> = records.into_iter().map(|(record, _)| record).collect();
    let source = sources.first().cloned();
    Ok(Json(IngestResponse {
        run_id,
        sources,
        source,
        queued,
    }))
}

async fn parse_multipart_inputs(request: Request) -> Result<Vec<IngestInput>, ApiError> {
    let mut multipart = Multipart::from_request(request, &())
        .await
        .map_err(|error| ApiError::bad_request(format!("invalid multipart body: {error}")))?;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut text: Option<String> = None;
    let mut name: Option<String> = None;
    let mut url: Option<String> = None;
    loop {
        let field = multipart
            .next_field()
            .await
            .map_err(|error| ApiError::bad_request(format!("invalid multipart field: {error}")))?;
        let Some(field) = field else {
            break;
        };
        let field_name = field.name().unwrap_or("").to_owned();
        let file_name = field.file_name().map(str::to_owned);
        if field_name == "file" || field_name == "files" || file_name.is_some() {
            let uploaded_name = file_name.unwrap_or_else(|| "upload.txt".to_owned());
            let bytes = field
                .bytes()
                .await
                .map_err(|error| ApiError::bad_request(format!("failed to read file: {error}")))?;
            files.push((uploaded_name, bytes.to_vec()));
        } else if field_name == "text" || field_name == "content" {
            text =
                Some(field.text().await.map_err(|error| {
                    ApiError::bad_request(format!("invalid text field: {error}"))
                })?);
        } else if field_name == "name" {
            name =
                Some(field.text().await.map_err(|error| {
                    ApiError::bad_request(format!("invalid name field: {error}"))
                })?);
        } else if field_name == "url" {
            url =
                Some(field.text().await.map_err(|error| {
                    ApiError::bad_request(format!("invalid url field: {error}"))
                })?);
        } else {
            let _ = field.bytes().await;
        }
    }

    let mut inputs = Vec::new();
    for (file_name, content) in files {
        inputs.push(IngestInput::Bytes {
            name: file_name,
            bytes: content,
        });
    }
    if let Some(text) = text {
        inputs.push(IngestInput::Text {
            name: name.unwrap_or_else(|| "pasted.txt".to_owned()),
            text,
        });
    }
    if let Some(url) = url {
        inputs.push(IngestInput::Url(url.trim().to_owned()));
    }
    Ok(inputs)
}

fn json_ingest_inputs(payload: IngestJson) -> Vec<IngestInput> {
    let mut inputs = Vec::new();
    if let Some(url) = payload.url
        && !url.trim().is_empty()
    {
        inputs.push(IngestInput::Url(url.trim().to_owned()));
    }
    if let Some(text) = payload.text {
        inputs.push(IngestInput::Text {
            name: payload
                .name
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "pasted.txt".to_owned()),
            text,
        });
    }
    inputs
}

fn summarize_compile(result: &CompileResult) -> DiffSummary {
    let added: usize = result
        .batches
        .iter()
        .map(|batch| batch.created_nodes.len())
        .sum();
    let updated: usize = result
        .batches
        .iter()
        .map(|batch| batch.updated_nodes.len())
        .sum();
    let superseded: usize = result
        .batches
        .iter()
        .map(|batch| batch.superseded_nodes.len())
        .sum();
    let conflicts: usize = result
        .batches
        .iter()
        .map(|batch| batch.conflicts.len())
        .sum();
    let commit = result
        .batches
        .iter()
        .rev()
        .find_map(|batch| batch.commit.clone());
    let errors: Vec<String> = result
        .batches
        .iter()
        .filter_map(|batch| batch.error.clone())
        .collect();
    let message = if result.cancelled {
        "컴파일이 취소되었습니다.".to_owned()
    } else if result.batches.is_empty() {
        "대기열이 비어 있어 컴파일할 원본이 없습니다.".to_owned()
    } else if !errors.is_empty() {
        errors.first().cloned().unwrap_or_default()
    } else {
        format!(
            "노드 {}개 추가 · {}개 대체 · 모순 {}건",
            added, superseded, conflicts
        )
    };
    DiffSummary {
        cancelled: result.cancelled,
        added,
        updated,
        superseded,
        conflicts,
        commit,
        batches: result.batches.len(),
        compiled_sources: result.compiled_sources.len(),
        remaining_pending: result.remaining_pending,
        rate_limited: result.rate_limited,
        errors,
        message,
    }
}

async fn post_compile(
    State(state): State<AppState>,
    request: Request,
) -> Result<Json<CompileHttpResponse>, ApiError> {
    let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|error| ApiError::bad_request(format!("failed to read body: {error}")))?;
    let payload: CompileRequest = if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        CompileRequest { run_id: None }
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|error| ApiError::bad_request(format!("invalid JSON body: {error}")))?
    };
    let run_id = payload.run_id.unwrap_or_else(next_run_id);
    let cancel = state.register_run(&run_id);
    state.emit_stage(
        &run_id,
        2,
        "ai_patch_generation",
        "AI 패치 생성",
        "running",
        "대기열 원본을 배치로 컴파일하는 중입니다.",
        json!({}),
    );

    let service = state.service.clone();
    let progress_state = state.clone();
    let progress_run_id = run_id.clone();
    let progress: CompileProgressSink = Arc::new(move |event| {
        progress_state.emit_stage(
            &progress_run_id,
            event.stage,
            event.key,
            event.label,
            event.status,
            event.message,
            event.data,
        );
    });
    let joined = tokio::task::spawn_blocking(move || -> Result<CompileResult, PipelineError> {
        service.vault_compile_with_progress(cancel, Some(progress))
    })
    .await
    .map_err(|error| ApiError::internal(format!("compile task failed: {error}")));
    state.finish_run(&run_id);

    let compile = match joined {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            let api = ApiError::from(error);
            state.emit(PipelineEvent {
                run_id: run_id.clone(),
                kind: "error".to_owned(),
                stage: Some(2),
                key: Some("ai_patch_generation".to_owned()),
                label: Some("AI 패치 생성".to_owned()),
                status: "error".to_owned(),
                message: api.message.clone(),
                ts: now_unix(),
                data: json!({}),
            });
            return Err(api);
        }
        Err(error) => {
            state.emit(PipelineEvent {
                run_id: run_id.clone(),
                kind: "error".to_owned(),
                stage: Some(2),
                key: Some("ai_patch_generation".to_owned()),
                label: Some("AI 패치 생성".to_owned()),
                status: "error".to_owned(),
                message: error.message.clone(),
                ts: now_unix(),
                data: json!({}),
            });
            return Err(error);
        }
    };

    let summary = summarize_compile(&compile);
    let has_errors = !summary.errors.is_empty() || compile.cancelled;
    let first_error = summary.errors.first().cloned().unwrap_or_else(|| {
        if compile.cancelled {
            "컴파일이 취소되었습니다.".to_owned()
        } else {
            String::new()
        }
    });
    state.emit_stage(
        &run_id,
        2,
        "ai_patch_generation",
        "AI 패치 생성",
        if has_errors { "error" } else { "done" },
        if has_errors {
            first_error.clone()
        } else {
            format!(
                "{}개 배치 처리 · {}개 원본",
                compile.batches.len(),
                compile.compiled_sources.len()
            )
        },
        json!({
            "batches": compile.batches.len(),
            "compiled_sources": compile.compiled_sources.len(),
        }),
    );
    state.emit_stage(
        &run_id,
        3,
        "commit_gate_validation",
        "커밋 게이트 검증",
        if has_errors { "error" } else { "done" },
        if has_errors {
            first_error.clone()
        } else {
            format!(
                "노드 {}개 생성 · {}개 갱신 · {}개 대체 · 모순 {}건",
                summary.added, summary.updated, summary.superseded, summary.conflicts
            )
        },
        json!({
            "added": summary.added,
            "updated": summary.updated,
            "superseded": summary.superseded,
            "conflicts": summary.conflicts,
        }),
    );
    let stage4_status = if compile.rate_limited || compile.cancelled || has_errors {
        "error"
    } else {
        "done"
    };
    let stage4_message = if compile.cancelled {
        "컴파일이 취소되었습니다.".to_owned()
    } else if compile.rate_limited {
        "구독 한도로 일부 배치가 대기 상태로 남았습니다.".to_owned()
    } else if has_errors {
        first_error.clone()
    } else if let Some(commit) = &summary.commit {
        format!("커밋 {}", &commit[..commit.len().min(10)])
    } else {
        "새 커밋 없음".to_owned()
    };
    state.emit_stage(
        &run_id,
        4,
        "git_commit",
        "Git 커밋",
        stage4_status,
        stage4_message,
        json!({ "commit": summary.commit }),
    );
    state.emit(PipelineEvent {
        run_id: run_id.clone(),
        kind: "complete".to_owned(),
        stage: None,
        key: None,
        label: Some("컴파일 완료".to_owned()),
        status: stage4_status.to_owned(),
        message: summary.message.clone(),
        ts: now_unix(),
        data: serde_json::to_value(&summary).unwrap_or(Value::Null),
    });

    Ok(Json(CompileHttpResponse {
        run_id,
        compile,
        summary,
    }))
}

#[derive(Debug, Deserialize)]
struct CancelRequest {
    run_id: String,
}

#[derive(Debug, Serialize)]
struct CancelResponse {
    run_id: String,
    cancelled: bool,
}

async fn post_cancel_compile(
    State(state): State<AppState>,
    Json(payload): Json<CancelRequest>,
) -> Result<Json<CancelResponse>, ApiError> {
    let run_id = payload.run_id.trim().to_owned();
    if run_id.is_empty() {
        return Err(ApiError::bad_request("run_id is required"));
    }
    let cancelled = state.cancel_run(&run_id);
    Ok(Json(CancelResponse { run_id, cancelled }))
}

#[derive(Debug, Deserialize)]
struct QueueRetryRequest {
    #[serde(default)]
    source_id: Option<String>,
}

async fn post_queue_retry(
    State(state): State<AppState>,
    Json(payload): Json<QueueRetryRequest>,
) -> Result<Json<QueueActionReport>, ApiError> {
    let source_id = payload
        .source_id
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let report = run_blocking(&state, move |service| {
        service.retry_failed_sources(source_id.as_deref())
    })
    .await?;
    Ok(Json(report))
}

#[derive(Debug, Deserialize)]
struct QueueDiscardRequest {
    source_id: String,
}

async fn post_queue_discard(
    State(state): State<AppState>,
    Json(payload): Json<QueueDiscardRequest>,
) -> Result<Json<QueueActionReport>, ApiError> {
    let source_id = payload.source_id.trim().to_owned();
    if source_id.is_empty() {
        return Err(ApiError::bad_request("source_id is required"));
    }
    let report = run_blocking(&state, move |service| {
        service.discard_queue_source(&source_id)
    })
    .await?;
    Ok(Json(report))
}

async fn get_search(
    State(state): State<AppState>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let query = params
        .get("q")
        .map(|value| value.trim().to_owned())
        .unwrap_or_default();
    if query.is_empty() {
        return Err(ApiError::bad_request("search query q is required"));
    }
    let limit = params
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 200);
    let read_only = params
        .get("read_only")
        .is_some_and(|value| value == "1" || value == "true");
    let search_query = query.clone();
    let hits: Vec<SearchHit> = run_blocking(&state, move |service| {
        if read_only {
            vault_search_readonly(service.vault(), &search_query, limit)
        } else {
            service.vault_search(&search_query, limit)
        }
    })
    .await?;
    Ok(Json(json!({ "query": query, "hits": hits })))
}

async fn post_ask(
    State(state): State<AppState>,
    Json(payload): Json<AskRequest>,
) -> Result<Json<AskResult>, ApiError> {
    let question = payload.question.trim().to_owned();
    if question.is_empty() {
        return Err(ApiError::bad_request("question is required"));
    }
    let vaults = payload.vaults;
    let read_only = payload.read_only;
    let result = run_blocking(&state, move |service| {
        if !vaults.is_empty() {
            let registry = Registry::load_default()
                .map_err(|error| PipelineError::InvalidArgument(error.to_string()))?;
            vault_ask_registry(&question, &registry, &vaults)
        } else if read_only {
            let vault_id = service.vault().config().vault_id.clone();
            vault_ask_multi(&question, &[(vault_id, service)])
        } else {
            service.vault_ask(&question)
        }
    })
    .await?;
    Ok(Json(result))
}

async fn get_source_slice(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Result<Json<cairn_core::pipeline::SourceSlice>, ApiError> {
    let anchor = params
        .get("anchor")
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::bad_request("anchor query parameter is required"))?;
    let slice = run_blocking(&state, move |service| {
        service.vault_source_slice(&id, &anchor)
    })
    .await?;
    Ok(Json(slice))
}

fn build_conflicts_response(service: &VaultService) -> Result<ConflictsResponse, PipelineError> {
    let report = service.vault_conflicts()?;
    let mut claim_ids: BTreeSet<NodeId> = BTreeSet::new();
    for view in report.open.iter().chain(report.resolved.iter()) {
        claim_ids.insert(view.conflict.claim_a.clone());
        claim_ids.insert(view.conflict.claim_b.clone());
    }
    let mut claims = BTreeMap::new();
    for id in claim_ids {
        let Ok(node) = service.vault().read_node(&id) else {
            continue;
        };
        let mut excerpts = Vec::new();
        for citation in &node.citations {
            let slice = service
                .vault_source_slice(citation.source_id.as_str(), &citation.anchor)
                .ok();
            excerpts.push(ClaimExcerpt {
                source_id: citation.source_id.as_str().to_owned(),
                anchor: citation.anchor.clone(),
                excerpt_hash: citation.excerpt_hash.as_str().to_owned(),
                excerpt: slice.as_ref().map(|value| value.excerpt.clone()),
                matches_citations: slice.as_ref().and_then(|value| value.matches_citations),
            });
        }
        claims.insert(id.as_str().to_owned(), ClaimDetail { node, excerpts });
    }
    Ok(ConflictsResponse { report, claims })
}

async fn get_conflicts(State(state): State<AppState>) -> Result<Json<ConflictsResponse>, ApiError> {
    let response = run_blocking(&state, build_conflicts_response).await?;
    Ok(Json(response))
}

async fn post_resolve_conflict(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<ResolveRequest>,
) -> Result<Json<ResolveConflictResult>, ApiError> {
    let choice = ConflictResolutionChoice::parse(&payload.choice).map_err(ApiError::from)?;
    let condition = payload
        .condition
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let result = run_blocking(&state, move |service| {
        service.resolve_conflict_with_condition(&id, choice, condition)
    })
    .await?;
    Ok(Json(result))
}

async fn post_sync(State(state): State<AppState>) -> Result<Json<git::SyncReport>, ApiError> {
    let report = run_blocking(&state, |service| service.vault_sync()).await?;
    Ok(Json(report))
}

async fn post_revert(State(state): State<AppState>) -> Result<Json<git::RevertReport>, ApiError> {
    let report = run_blocking(&state, |service| service.vault_revert()).await?;
    Ok(Json(report))
}

async fn post_recover(
    State(state): State<AppState>,
) -> Result<Json<git::RecoveryReport>, ApiError> {
    let report = run_blocking(&state, |service| service.vault_recover()).await?;
    Ok(Json(report))
}

async fn get_events(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let receiver = state.events.subscribe();
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    let data = serde_json::to_string(&event).unwrap_or_else(|_| "{}".to_owned());
                    return Some((Ok::<_, Infallible>(Event::default().data(data)), receiver));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

pub async fn serve(service: VaultService, port: u16, open_browser: bool) -> Result<(), String> {
    let token = generate_token();
    let state = AppState::new(service, token.clone());
    let app = router(state);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|error| format!("failed to bind 127.0.0.1:{port}: {error}"))?;
    let actual_port = listener
        .local_addr()
        .map_err(|error| format!("failed to read local address: {error}"))?
        .port();
    let url = format!("http://127.0.0.1:{actual_port}/#token={token}");
    println!("{url}");
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    if open_browser {
        open_url(&url);
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|error| format!("server error: {error}"))
}

fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    if result.is_err() {
        eprintln!("could not open a browser automatically; open the URL above manually");
    }
}

fn today_ymd() -> String {
    let days = (now_unix() / 86_400) as i64;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn parse_ymd_days(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year = value[0..4].parse::<i64>().ok()?;
    let month = value[5..7].parse::<u32>().ok()?;
    let day = value[8..10].parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u64;
    let month = month as u64;
    let day = day as u64;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// Prepare a vault for the UI server, initializing a new vault when the folder
/// has no `vault.toml` yet.
pub fn open_or_init_service(root: &FsPath) -> Result<VaultService, PipelineError> {
    if root.join("vault.toml").is_file() {
        VaultService::open(root)
    } else {
        let name = root
            .file_name()
            .and_then(|value| value.to_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("knowledge-vault")
            .to_owned();
        VaultService::init(root, &name)
    }
}
