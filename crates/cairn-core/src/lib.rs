//! Cairn 코어 라이브러리.
//!
//! 도메인 타입, Vault 스토리지, 검색 인덱스, 커밋 게이트, LLM 어댑터는
//! 이후 PR에서 이 크레이트에 추가된다. 전체 구조는 `docs/architecture.md`를 따른다.

pub mod agent;
pub mod domain;
pub mod gate;
pub mod git;
pub mod index;
pub mod llm;
pub mod map_gen;
pub mod pipeline;
pub mod registry;
pub mod vault;

pub use agent::{
    AgentError, AgentHealth, AgentLock, AgentReport, Backoff, HealthStatus, NodeHealth,
    WatchOptions, check_health, run_agent,
};
pub use domain::{
    CitationAnchor, Confidence, ConflictId, ConflictRecord, Edge, EdgeRel, ExcerptHash,
    KnowledgeNode, NodeId, NodeKind, NodeStatus, PatchOp, SourceId, SourceRecord, TopicSlug,
    ValidationError, VaultPatch, sha256_hex,
};
pub use gate::{
    ApplyReport, GateError, conflict_id_for, extract_anchor, normalize_excerpt,
    normalized_excerpt_hash, validate_and_apply,
};
pub use index::{
    GRAPH_EXPANSION_FACTOR, LIKE_WEIGHT, SearchHit, SearchIndex, SectionHit, SyncReport,
    TRIGRAM_WEIGHT, WORD_WEIGHT, index_db_path, rebuild, search, sync,
};
pub use map_gen::{
    MapBuild, MapError, MapReport, approx_tokens, build_maps, rebuild_maps, validate_maps,
};
pub use pipeline::{
    AskCitation, AskResult, BatchOutcome, BatchStatus, ClaimCheck, CompileResult,
    ConflictResolutionChoice, ConflictState, ConflictView, ConflictsReport, IngestInput,
    LintReport, MapView, PipelineError, QueueActionReport, QueueEntry, QueueStatus,
    ResolveConflictResult, RetrieveTrace, SourceSlice, StatusReport, VaultService, vault_ask_multi,
    vault_ask_registry,
};
pub use registry::{
    CONFIG_DIR_ENV, REGISTRY_FILE, Registry, RegistryError, VaultEntry, VaultPermission,
};
pub use vault::{
    Budgets, GitConfig, IngestConfig, LlmConfig, Vault, VaultConfig, VaultError, VaultLock,
    atomic_write, atomic_write_batch, parse_node_document, serialize_node_document,
};
