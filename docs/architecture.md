# Cairn 아키텍처 설계

이 문서는 vectorless AI 지식 관리 시스템의 전체 기술 명세다. 임베딩과 벡터 데이터베이스를 쓰지 않고, 로컬 폴더나 외부 Git 저장소 위에 AI가 컴파일하고 유지보수하는 지식 저장소(Vault)를 구축한다. 사람은 개별 지식 파일을 일일이 관리하지 않으며, 4개 시각 화면과 예외적 모순 확인만으로 시스템을 통제한다. 모든 핵심 연산은 CLI, MCP, 로컬 HTTP API로 동일하게 노출해 추후 독립된 지식 에이전트로 확장한다.

## 1. 시스템 목표와 비목표

### 목표
- 별도 데이터베이스 설치나 임베딩 파이프라인 없이 Rust 바이너리 두 개(`cairn` CLI, `cairnd` UI 서버)로 실행한다.
- 지식 저장소(Vault)를 앱 바이너리와 분리해 로컬 폴더, 개인 Git 저장소, 외부 프로젝트 Git 저장소 어디서나 동일 포맷으로 관리한다.
- 구독 요금제(Pi RPC, 공식 구독 CLI)를 1급 기본 AI 연결로 지원하고, 표준 API와 로컬 Ollama를 보조 어댑터로 분리한다.
- 사람이 개별 노트를 읽지 않아도 환각, 출처 유실, 조용한 덮어쓰기를 막는 결정적 커밋 게이트를 강제한다.
- 1단계부터 4개 시각 화면(지식 지도, 투입·컴파일, 근거 추적 질문, 모순·건강 상태)을 제공한다.

### 비목표
- Phase 1에서 수동 마크다운 편집기나 Obsidian 스타일 파일 트리를 만들지 않는다.
- 임베딩 모델, 벡터 인덱스, 클라우드 전용 데이터베이스를 도입하지 않는다.
- 앱이 사용자의 구독 OAuth 토큰을 직접 저장하거나 추출하지 않는다.
- Phase 1에서 상시 백그라운드 데몬이나 팀 권한 관리 서버를 구축하지 않는다.

## 2. 아키텍처 결정

두 구조를 비교한 뒤 안 A를 채택한다.

- **안 A (채택). Git 네이티브 컴파일 위키 + 폐기 가능한 로컬 인덱스.** 원본(`sources/`), 원자적 지식 노드(`nodes/`), 라우팅 목차(`maps/`), 열린 모순(`conflicts/`)을 항목당 1파일 평문으로 Git에 저장한다. 검색과 역링크 그래프(`.cairn/index.sqlite`)는 `.gitignore`에 두고 커밋된 평문 파일에서 언제든 재생성한다.
- **안 B (기각). 이벤트 소싱 JSONL 로그 + 로컬 투영.** 행위자별 JSONL 이벤트만 Git에 저장하고 로컬 SQLite로 투영한다. 전용 투영기 없이는 GitHub나 외부 에이전트가 저장소 내용을 직접 읽지 못하고 이벤트 스키마 진화 비용이 계속 커진다.

안 A를 기본 구조로 삼되, 안 B에서 비파괴적 대체(`Superseded`)와 충돌 기록 분리 패턴만 가져온다.

### UI 껍데기 결정

기존 macOS 전용 Rune UI 대신 **Rust 바이너리에 내장된 로컬 웹 UI(`axum` + 임베드된 정적 자산)** 를 채택한다.

- macOS, Windows, Linux에서 동일하게 동작한다.
- 줌·패닝 지식 지도, 탐색 경로 하이라이트, 파일 드래그앤드롭, 원문 인용 하이라이트를 별도 GUI 프레임워크 구현 없이 제공한다.
- UI가 호출하는 로컬 HTTP/SSE API가 Phase 3 지식 에이전트 API와 1:1로 일치해 중복 계층이 없다.
- 추후 네이티브 데스크톱 창(`.app`)이 필요하면 같은 정적 UI와 `cairn-core`를 Tauri로 감싼다.

## 3. Cargo 워크스페이스와 모듈 경계

크레이트는 `cairn-core`, `cairn-cli`, `cairn-server` 세 개로 나눈다. CLI와 UI 서버는 별도 바이너리이며 `cairn-core`만 공유한다. 같은 저장소를 나누지 않고 한 워크스페이스에 두어 도메인 변경과 API 계약을 한 커밋에서 검증한다.

```text
cairn/
├── Cargo.toml
├── rust-toolchain.toml         # Rust 1.99.1, edition 2024
├── crates/
│   ├── cairn-core/                # 순수 도메인, Vault 스토리지, FTS5, 게이트, Git, LLM 어댑터
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── domain.rs       # 핵심 도메인 타입과 불변 조건
│   │       ├── vault.rs        # 파일 레이아웃, YAML frontmatter 파서, 원자적 쓰기
│   │       ├── index.rs        # SQLite FTS5(bundled) + 역링크 테이블 + 증분 갱신
│   │       ├── gate.rs         # 결정적 커밋 게이트 (출처, 비파괴 대체, MAP 예산)
│   │       ├── map_gen.rs      # MAP.md 및 하위 주제 맵 결정적 생성·검사
│   │       ├── git.rs          # git init, 구조화 커밋, safe sync, 맵 충돌 재생성
│   │       ├── pipeline.rs     # 8개 핵심 연산 오케스트레이션 + 재개 큐
│   │       └── llm/
│   │           ├── mod.rs      # LlmProvider trait, 공통 요청·응답·오류 타입
│   │           ├── pi.rs       # Pi RPC 어댑터 (최소 버전 + 핸드셰이크)
│   │           ├── cli.rs      # 공식 구독 CLI 어댑터 (claude, codex, gemini)
│   │           └── http.rs     # 보조 어댑터 (OpenAI 호환 API, Ollama)
│   ├── cairn-cli/                 # 바이너리 `cairn`: CLI, MCP, agent
│   │   ├── src/
│   │   │   ├── main.rs         # CLI 파서 (init, add, compile, ask, status, lint, sync, mcp, agent)
│   │   │   └── mcp.rs          # stdio JSON-RPC 2.0 MCP 서버
│   │   └── tests/              # CLI와 MCP 종단 테스트
│   └── cairn-server/              # 바이너리 `cairnd`: 로컬 UI 서버
│       ├── src/
│       │   ├── main.rs         # 서버 실행 옵션 (--vault, --port, --no-open, --init-only)
│       │   ├── lib.rs          # 서버 라이브러리 노출
│       │   └── server.rs       # 127.0.0.1 HTTP/SSE API + 내장 정적 UI 서빙
│       ├── tests/              # HTTP/SSE 서버 종단 테스트
│       └── web/                # 빌드 시 서버 바이너리에 포함되는 정적 UI 자산
└── docs/
    ├── architecture.md
    └── plan.md
```

경계 규칙은 아래 여섯 가지를 따른다.
1. `cairn-core`는 웹 프레임워크(`axum`), 터미널 UI, MCP 전송 계층에 의존하지 않는다.
2. `cairn-cli`는 웹 서버와 정적 UI 자산에 의존하지 않는다. `cairn-server`는 CLI 파서와 MCP 전송 계층에 의존하지 않는다.
3. Vault를 직접 여는 프로세스는 `cairn-server`(`cairnd`) 하나다. `cairn` CLI, `cairn mcp`, `cairn agent watch`는 짧거나 긴 수명의 `cairnd` 자식 프로세스를 시작하고 로컬 HTTP API로만 작업한다. UI도 같은 HTTP API를 호출한다.
4. `cairnd`가 `cairn-core::pipeline::VaultService`의 공개 메서드를 호출한다. CLI와 MCP는 같은 연산을 HTTP 응답 타입으로 받는다.
5. 같은 Vault를 여러 `cairnd` 프로세스나 UI 서버가 동시에 열 수 있으므로 변경 연산은 `.cairn/vault.lock` 파일 잠금으로 직렬화한다. 읽기 연산은 잠금 없이 동작한다.
6. 외부 데이터(파일, JSON, LLM 응답, HTTP 본문, CLI 인자)는 경계에서 도메인 타입으로 파싱하고, 내부 함수는 검증된 도메인 타입만 받는다.

## 4. Vault 저장소 레이아웃과 파일 형식

Vault 하나는 독립된 디렉터리이자 표준 Git 저장소다.

```text
<vault-root>/
├── .gitignore                 # `.cairn/` 무시 규칙 자동 생성
├── vault.toml                 # Vault 설정과 스키마 버전
├── inbox/                     # 드롭된 원본 파일 대기 영역 (처리 후 sources로 이동)
├── sources/
│   └── <sha256-hex>/
│       ├── raw.<ext>          # 원본 불변 보관 (AI 수정 금지)
│       ├── extracted.txt      # 텍스트 추출 결과 (HTML은 태그 제거, 그 외 UTF-8 텍스트는 줄바꿈 정규화)
│       └── meta.json          # SourceRecord 직렬화
├── nodes/
│   └── <ulid>.md              # YAML frontmatter + 마크다운 본문 (노드당 1파일)
├── maps/
│   ├── MAP.md                 # 최상위 라우팅 목차 (토큰 상한 3,000)
│   └── <topic-slug>.md        # 하위 주제 라우팅 목차
├── conflicts/
│   └── <ulid>.json            # ConflictRecord 직렬화
└── .cairn/                       # .gitignore 대상, 로컬 전용 폐기 가능 상태
    ├── index.sqlite           # SQLite FTS5 + 그래프 + 파일 해시 캐시
    ├── queue.json             # 미완료 컴파일 대기열 (한도 초과·중단 복구용)
    ├── vault.lock             # 프로세스 간 쓰기 직렬화용 파일 잠금 (OS advisory lock)
    └── runs/
        └── <run-id>.json      # 실행 로그와 감사 추적
```

### `vault.toml` 스키마

```toml
schema_version = 1
vault_id = "01JXXXXXXXXXXXXXXXXXXXXXXX"
name = "personal-kb"
default_language = "ko"

[budgets]
root_map_max_tokens = 3000
topic_map_max_tokens = 2500
compile_context_max_nodes = 15
ask_max_read_nodes = 8

[git]
auto_commit = true
remote = ""
branch = "main"

[llm]
primary_adapter = "pi"         # "pi" | "claude_cli" | "codex_cli" | "gemini_cli" | "http"
provider = "openai-codex"
model = ""
fallback_adapter = ""
pi_profile = "isolated"        # "isolated" | "user" | "<path>" (Pi CLI profile directory)
```

### `nodes/<ulid>.md` 형식

```markdown
---
id: 01JXYZ00000000000000000001
kind: decision
title: "주문 부분 예약 정책"
summary: "가용 재고가 주문량보다 부족할 때 가용 수량만큼 먼저 예약하고 나머지는 미예약으로 남긴다."
status: active
superseded_by: null
confidence: high
valid_until: null
topics:
  - inventory-policy
entities:
  - 주문 예약
  - 가용 재고
citations:
  - source_id: "a1b2c3d4e5f6..."
    anchor: "L12-L18"
    excerpt_hash: "9f8e7d6c..."
links:
  - rel: depends_on
    target: 01JXYZ00000000000000000000
updated_at: 1766707200
---

가용 재고는 입고 수량에서 파손 격리 수량을 뺀 값이다. 주문량이 가용 재고를 넘으면 가용 수량 전체를 예약한다.
```

## 5. 핵심 도메인 타입과 불변 조건

모든 타입은 `crates/cairn-core/src/domain.rs`에 정의한다. 잘못된 상태는 타입 단계에서 표현할 수 없게 만든다.

```rust
pub struct SourceId(String);   // 소문자 64자 SHA-256 hex, 생성 시 검증
pub struct NodeId(String);     // 26자 ULID, 생성 시 검증
pub struct TopicSlug(String);  // 소문자 영숫자와 하이픈만 허용

pub enum NodeKind { Fact, Concept, Decision, Procedure, Entity }
pub enum Confidence { High, Medium, Low }
pub enum EdgeRel { Supports, Contradicts, RelatesTo, DependsOn }

pub enum NodeStatus {
	Active,
	Superseded { by: NodeId },
	Conflicting { conflict_id: String },
	Archived,
}

pub struct CitationAnchor {
	pub source_id: SourceId,
	pub anchor: String,        // "L10-L24" 또는 섹션 경로
	pub excerpt_hash: String,  // 정규화 발췌 문자열의 SHA-256
}

pub struct KnowledgeNode {
	pub id: NodeId,
	pub kind: NodeKind,
	pub title: String,         // 1..=120자, 개행 금지
	pub summary: String,       // 1..=400자
	pub status: NodeStatus,
	pub confidence: Confidence,
	pub valid_until: Option<String>, // YYYY-MM-DD
	pub topics: Vec<TopicSlug>,      // 비어 있지 않음
	pub entities: Vec<String>,
	pub citations: Vec<CitationAnchor>, // 1건 이상 필수 (게이트 강제)
	pub links: Vec<Edge>,
	pub body: String,
	pub updated_at: u64,
}

pub enum PatchOp {
	CreateNode(KnowledgeNode),
	UpdateNode { id: NodeId, next: KnowledgeNode, reason: String },
	SupersedeNode { old_id: NodeId, new_node: KnowledgeNode, reason: String },
	CreateConflict {
		topic: TopicSlug,
		claim_a: NodeId,
		claim_b: NodeId,
		reason: String,
	},
}

pub struct VaultPatch {
	pub batch_sources: Vec<SourceId>,
	pub summary: String,
	pub ops: Vec<PatchOp>,
}
```

### 결정적 커밋 게이트 규칙 (`gate.rs`)

AI 큐레이터는 파일을 직접 수정하지 않고 `VaultPatch` JSON만 출력한다. `gate::validate_and_apply`가 아래 조건을 모두 통과한 패치만 디스크에 반영한다.

1. **출처 실존 검증**. 모든 생성·수정 노드의 `citations`는 최소 1건 이상이어야 한다. 각 `source_id`는 `sources/<source_id>/extracted.txt`로 실제 존재해야 하고, `anchor`가 가리키는 발췌 텍스트의 해시가 `excerpt_hash`와 일치해야 한다.
2. **비파괴 수정 원칙**. 기존 `Active` 노드의 핵심 결론을 뒤집을 때는 삭제가 아니라 `SupersedeNode` 또는 `CreateConflict`를 사용해야 한다. 패치에는 `DeleteNode` 연산 자체를 두지 않는다.
3. **참조 무결성 검증**. 모든 `links[].target`, `SupersedeNode.old_id`, `CreateConflict.claim_a`, `CreateConflict.claim_b`는 기존 Vault 또는 같은 패치 안에서 생성되는 유효한 `NodeId`여야 한다.
4. **원본 불변성 검증**. 패치 적용 단계는 `sources/` 내부 파일을 수정하거나 삭제하지 않는다.
5. **맵 예산 검증**. 패치 반영 후 `map_gen::rebuild_maps`가 결정적으로 `maps/MAP.md`와 `maps/<topic>.md`를 생성하며, 루트 맵이 `root_map_max_tokens`(기본 3,000토큰, UTF-8 문자 수 근사치 기반 상한 검사)를 넘으면 하위 주제로 자동 분할한다.
6. **원자적 쓰기**. 변경 대상 파일은 같은 디렉터리의 임시 파일(`.tmp-<pid>-<seq>`)에 기록하고 `sync_all` 후 `rename`으로 교체한다.

## 6. Vectorless 검색 인덱스와 3단계 조회 파이프라인

### 로컬 SQLite FTS5 스키마 (`index.rs`)

`rusqlite`의 `bundled` 기능으로 SQLite와 FTS5를 바이너리에 내장한다. 외부 DB 설치가 필요 없다.

```sql
CREATE TABLE files (
	rel_path TEXT PRIMARY KEY,
	sha256 TEXT NOT NULL,
	kind TEXT NOT NULL
);

CREATE TABLE nodes (
	id TEXT PRIMARY KEY,
	kind TEXT NOT NULL,
	title TEXT NOT NULL,
	summary TEXT NOT NULL,
	status TEXT NOT NULL,
	superseded_by TEXT,
	confidence TEXT NOT NULL,
	valid_until TEXT,
	topics_json TEXT NOT NULL,
	entities_json TEXT NOT NULL,
	updated_at INTEGER NOT NULL
);

CREATE TABLE edges (
	from_id TEXT NOT NULL,
	rel TEXT NOT NULL,
	to_id TEXT NOT NULL,
	PRIMARY KEY (from_id, rel, to_id)
);

CREATE VIRTUAL TABLE nodes_fts_word USING fts5(
	node_id UNINDEXED, title, summary, entities, body,
	tokenize = 'unicode61 remove_diacritics 2'
);

CREATE VIRTUAL TABLE nodes_fts_trigram USING fts5(
	node_id UNINDEXED, title, summary, entities, body,
	tokenize = 'trigram'
);
```

- **증분 동기화**. `index::sync`는 디스크 파일 해시와 `files` 테이블을 비교해 변경된 파일만 다시 파싱한다. `.cairn/index.sqlite`가 없거나 손상되면 삭제 후 전체 재구축한다.
- **한국어 복합 검색**. 3자 이상 질의는 `nodes_fts_word`(정확 단어 매칭, 가중치 1.0)와 `nodes_fts_trigram`(조사·어미·띄어쓰기 변형 매칭, 가중치 0.7) 결과를 합산하고, 2자 이하 질의는 `nodes_fts_word`와 `LIKE` 접두 매칭을 쓴다.
- **1-hop 그래프 확장**. 상위 검색 노드의 `edges`를 1단계 확장해 의존 관계(`DependsOn`)와 모순 관계(`Contradicts`) 노드를 후보에 포함한다.

### 3단계 Vectorless 조회 (`pipeline::ask`)

1. **로컬 사전 탐색 (토큰 0)**. `maps/MAP.md`를 읽고, 질문 키워드로 `vault_search`를 실행해 상위 후보 노드 12건과 관련 주제 슬러그를 모은다.
2. **경로 선택 및 확장 (선택적 1회 AI 호출)**. 후보 점수가 낮거나 주제가 넓으면 `MAP.md`와 후보 요약만 AI에 보내 읽을 하위 주제 맵 1~3개와 추가 검색어를 받는다. 로컬에서 해당 하위 맵과 노드 본문(최대 `ask_max_read_nodes` = 8건)을 읽는다.
3. **근거 답변 생성 및 원본 대조 (1회 AI 호출)**. 선택된 노드 본문과 `sources/` 발췌본을 AI에 전달해 구조화된 JSON 응답을 받는다. 응답은 아래 필드를 가진다.
   - `answer_markdown`: 인용 배지(`[N:<id>]`)가 포함된 답변
   - `used_nodes`: 실제 참고한 `NodeId` 목록
   - `gaps`: 저장소에 근거가 없어 답하지 못한 항목 목록
   - `trace`: 탐색한 `MAP.md` 주제, FTS 검색어, 선택한 노드 ID 순서 (시각 UI의 지식 지도 경로 하이라이트에 직접 사용)
   - `verification`: 문장별 인용 노드·원문 발췌의 어휘 겹침·해시 일치와 LLM 기반 의미 검증 결과 (`ClaimCheck` 목록)
   - 답변 생성 후 같은 provider로 문장별 의미 검증을 추가 호출해 `supported`/`contradicted`/`unclear` 판정을 `verification[].semantic_verified`에 기록한다. 최대 12문장까지 검증한다.

## 7. 구독 요금제 우선 `LlmProvider` 설계

```rust
pub struct LlmRequest {
	pub system_prompt: String,
	pub user_prompt: String,
	pub json_schema: Option<serde_json::Value>,
	pub timeout: Duration,
}

pub enum LlmError {
	NotInstalled { adapter: String },
	AuthRequired { adapter: String, login_hint: String },
	RateLimited { retry_after_secs: Option<u64> },
	Timeout,
	InvalidOutput(String),
	ProcessFailed(String),
}

pub trait LlmProvider: Send + Sync {
	fn id(&self) -> &'static str;
	fn probe(&self) -> Result<Vec<String>, LlmError>;
	fn complete(&self, model: &str, req: LlmRequest, cancel: CancelFlag) -> Result<String, LlmError>;
}
```

### 어댑터 우선순위와 안전 경계

1. **Pi RPC 어댑터 (`llm/pi.rs`, 1급 기본)**.
   - 기존 Pi 어댑터의 격리 원칙(`--agent-dir` 앱 전용 프로필, `--no-session`, `--no-tools`, `--no-extensions`, `--no-mcp`, `--no-skills`, `--no-context-files`, `--no-approve`)을 유지한다.
   - 정확한 버전 문자열 고정(`1.11.0`)을 폐기한다. 대신 `pi --version`이 `>= 1.11.0`인지 확인하고 `get_available_models` RPC 핸드셰이크 성공 여부로 호환성을 판정한다. (이 머신에 `pi 1.12.0` 설치 확인됨.)
   - `pi auth check --provider <id> --json --no-refresh`로 OAuth 로그인 상태를 확인하고, 미로그인 시 터미널 로그인 명령을 UI에 안내한다.
2. **공식 구독 CLI 어댑터 (`llm/cli.rs`, 1급 기본)**.
   - 사용자가 이미 로그인한 `claude`, `codex`, `gemini` CLI를 탐지해 비대화형 단일 응답 모드(도구 비활성, JSON 출력)로 호출한다.
   - 앱은 어떤 CLI의 자격 증명 파일도 직접 읽거나 복사하지 않는다.
3. **표준 HTTP 어댑터 (`llm/http.rs`, 2급 보조)**.
   - OpenAI 호환 API(`/v1/chat/completions`)와 로컬 Ollama(`/api/chat`)를 지원한다.
   - Phase 3 상시 에이전트 전환 시 구독 한도 제약을 피하기 위한 경로로 사용한다.

### 구독 한도 대응과 멱등 컴파일 큐

- 자료가 들어오면 `vault_ingest`가 `sources/<sha256>/`에 먼저 불변 저장하고 `.cairn/queue.json`에 `Pending(source_id)`를 기록한다.
- `vault_compile`은 대기열의 항목을 배치 단위(최대 3개 원본 또는 합산 24,000자)로 묶어 AI를 1회 호출한다.
- `LlmError::RateLimited`나 프로세스 중단이 발생하면 완료된 배치만 Git 커밋으로 남기고 남은 항목은 `Pending` 상태로 유지한다. 재실행 시 이미 컴파일된 `source_id`는 건너뛴다.

## 8. Git 저장소 관리와 멀티 Vault 동기화

- **무설정 로컬 Git**. `cairn init <dir>` 또는 UI 첫 실행 시 `.git`이 없으면 `git init -b main`과 `.gitignore`(`.cairn/`)를 자동 생성한다.
- **외부 저장소 연결**. 사용자는 기존 Git 저장소 경로를 Vault로 열거나 `vault.toml`에 원격 URL을 등록할 수 있다.
- **안전 동기화 (`git::sync`)**.
  1. 작업 트리에 미커밋 변경이 있으면 먼저 구조화 커밋을 만들거나 중단 사유를 반환한다.
  2. `git fetch` 후 `git pull --rebase`를 실행한다.
  3. 리베이스 충돌이 `maps/*.md`에서만 발생하면 해당 파일을 자동 재생성(`map_gen::rebuild_maps`)하고 `git rebase --continue`로 수렴한다.
  4. `nodes/*.md` 또는 `vault.toml` 충돌이 발생하면 리베이스를 안전 중단(`git rebase --abort`)하고 충돌 파일 목록을 UI와 CLI에 보고한다.
  5. 로컬 `.cairn/index.sqlite`를 증분 갱신한 뒤 `git push`를 실행한다.
- **멀티 Vault 등록**. 사용자 설정 파일(`~/.config/cairn/registry.toml` 또는 macOS `~/Library/Application Support/Cairn/registry.toml`)에 여러 Vault 경로와 읽기·쓰기 권한을 등록한다.

되돌리기는 마지막 미되돌림 컴파일 배치만 취소하고 `sources/` 원본 트리는 보존한다. 되돌린 대상은 커밋 트레일러 `Cairn-Revert-Of: <commit>`으로 기록해 같은 배치를 두 번 되돌리지 않는다.

## 9. 통합 도구 계약 (CLI, MCP, 로컬 HTTP/SSE)

세 진입점은 모두 `cairn-core`의 8개 연산을 그대로 노출한다.

| 연산 | CLI (`cairn ...`) | MCP 도구 (`cairn mcp`) | HTTP/SSE (`127.0.0.1:<port>`) |
| --- | --- | --- | --- |
| 지도 조회 | `cairn map [topic]` | `kb_map` | `GET /api/map` |
| 원본 수집 | `cairn add <path\|url\|->` | `kb_ingest` | `POST /api/ingest` |
| 배치 컴파일 | `cairn compile` | `kb_compile` | `POST /api/compile` + `GET /api/events` (SSE) |
| 결정적 검색 | `cairn search <q>` | `kb_search` | `GET /api/search?q=...` |
| 근거 질문 | `cairn ask <q>` | `kb_ask` | `POST /api/ask` |
| 원본 발췌 | `cairn source <id> <anchor>` | `kb_source_slice` | `GET /api/sources/:id/slice` |
| 모순 관리 | `cairn conflicts [resolve]` | `kb_conflicts` | `GET /api/conflicts`, `POST /api/conflicts/:id/resolve` |
| 저장소 동기화 | `cairn sync` | `kb_sync` | `POST /api/sync` |

보안 경계는 아래 규칙을 고정한다.
- HTTP 서버는 `127.0.0.1` 루프백에만 바인딩하고 실행 시 생성한 세션 토큰으로 `/api/*` 요청을 보호한다. 브라우저는 URL fragment(`#token=...`)로 받은 토큰을 `POST /api/session`에서 HttpOnly·SameSite=Strict 쿠키로 교환하고 fragment를 즉시 제거한다. 쿼리 문자열 토큰은 인증에 사용하지 않으며, CLI는 `X-Cairn-Token` 헤더를 사용한다. 모든 응답에 CSP, `X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy` 헤더를 붙인다.
- HTTP 원본 수집은 텍스트, 멀티파트 업로드, 공개 `http(s)` URL만 허용한다. 임의 로컬 경로 수집 API는 두지 않으며, URL 수집은 루프백·사설망·링크 로컬·문서/브로드캐스트 주소를 해석 단계와 리다이렉트마다 차단한다. CLI는 로컬 파일을 직접 읽어 텍스트로 전송한다.
- 레지스트리에 `read_only`로 등록된 Vault는 MCP 도구뿐 아니라 `VaultService`의 모든 변경 연산과 정원사 루프에서도 거부한다.
- `cairn mcp`는 stdio 전송을 쓰며, 읽기 전용 플래그(`--read-only`)를 켜면 `kb_map`, `kb_search`, `kb_ask`, `kb_source_slice`만 노출한다.

## 10. 시각 UI 설계 (4개 관제 화면)

`cairnd` 또는 `Cairn.app` 실행 시 로컬 HTTP 서버를 띄우고 기본 브라우저로 UI를 연다. `cairn` CLI는 서버를 내장하지 않는다. 정적 자산(`crates/cairn-server/web/`)은 외부 CDN 없이 빌드 시 `cairnd` 바이너리에 임베드한다. 첫 실행에는 빈 Vault를 감지해 AI 설정 마법사를 열고, `GET/POST /api/setup`으로 `vault.toml`의 어댑터·모델·문서 변환기·기본 언어를 저장한다(저장 후 앱 재시작 필요).

1. **지식 지도(Map)**.
   - `GET /api/map` 데이터를 2단계 SVG 클러스터 지도로 렌더링한다.
   - 각 주제 카드는 노드 수, 최근 갱신 시각, 열린 모순 배지, 주제 간 연결선을 표시한다.
   - 노드를 직접 편집하는 입력창은 두지 않으며, 카드 클릭 시 요약·출처 링크·연결 관계 읽기 패널만 연다.
2. **투입과 컴파일(Ingest)**.
   - 파일 드래그앤드롭, 텍스트 붙여넣기, URL 입력창을 제공한다.
   - `GET /api/events` SSE 스트림으로 파이프라인 4단계(원본 해시 저장, AI 패치 생성, 커밋 게이트 검증, Git 커밋)를 실시간 표시한다.
   - 완료 시 추가·대체·모순 건수와 커밋 해시 카드를 보여 주고, 원클릭 되돌리기(`git revert`) 버튼을 제공한다.
3. **근거 추적 질문(Ask)**.
   - 질문 실행 시 반환된 `trace`를 왼쪽 지식 지도 위에 경로 하이라이트로 표시한다.
   - 답변 안의 `[N:<id>]` 배지를 누르면 오른쪽 패널이 `GET /api/sources/:id/slice`를 호출해 원본 문맥을 하이라이트해 보여 준다.
   - `verification`에서 실패한 문장은 "인용 근거가 약한 문장" 배너로 답변 아래에 표시한다.
   - `gaps`가 비어 있지 않으면 "저장소에서 확인되지 않은 내용" 배너를 답변 아래에 분리 표시한다.
4. **모순과 건강 상태(Review & Health)**.
   - 열린 `ConflictRecord`를 좌우 비교 카드(주장 A + 출처 발췌 vs 주장 B + 출처 발췌)로 표시한다.
   - "A 채택", "B 채택", "조건부 공존" 버튼으로 `POST /api/conflicts/:id/resolve`를 호출해 결정적 커밋을 생성한다.
   - 상단 상태 바에 총 노드 수, 대기열 건수, 만료 예정(`valid_until` 임박) 노드 수, Git 동기화 상태, 연결된 AI 구독 어댑터를 표시한다.

## 11. Phase 3 지식 에이전트 확장 설계

Phase 1과 2의 포맷과 8개 연산을 수정하지 않고 아래 모듈을 추가한다.

- **정원사 루프 (`cairn agent watch`)**. 지정 폴더(`inbox/` 또는 외부 폴더) 변경을 감지해 `vault_ingest`와 `vault_compile`을 주기 실행한다. `valid_until` 만료 노드와 과밀 주제 맵을 감지해 분할 또는 재검증 대기열에 넣는다.
- **멀티 Vault 질의 라우터**. `vault_ask` 입력에 `vault_ids` 목록을 받아 각 Vault의 `MAP.md`와 FTS5를 병렬 조회한 뒤 출처 Vault ID를 포함한 통합 답변을 반환한다. 쓰기 권한은 Vault별로 분리 유지한다.
- **외부 에이전트 연동**. 외부 에이전트는 `cairn mcp` 또는 로컬 HTTP API로 이 시스템을 기억·지식 전담 에이전트처럼 호출한다.

## 12. 의존성 정책

검증된 안정 크레이트만 사용하고 `Cargo.lock`을 커밋해 재현 빌드를 유지한다.

- 직렬화·파싱: `serde`, `serde_json`, `serde_yaml_ng`(또는 `toml` + 경량 frontmatter 파서), `toml`
- 식별자·해시: `ulid`, `sha2`, `hex`
- 검색 인덱스: `rusqlite` (`features = ["bundled"]`)
- CLI·비동기·HTTP: `clap`, `tokio`, `axum`, `rust-embed`
- 문서 텍스트 추출: 1단계 Markdown/TXT/JSON/코드 네이티브 지원, PDF는 `pdf-extract` 또는 외부 추출기 어댑터
