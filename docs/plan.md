# Cairn 다단계 구현 계획

이 문서는 [아키텍처 설계](architecture.md)를 구현하기 위한 PR 단위 실행 체크리스트다. 구현 담당자는 각 PR을 순서대로 실행하며 체크박스를 증거와 함께 닫는다. 운영자는 증거와 리뷰 게이트를 확인한 뒤 다음 단계로 넘긴다.

> 현재 상태 메모 (CLI/UI 분리 이후): 구현 워크스페이스는 `cairn-core`, `cairn-cli`, `cairn-server` 세 크레이트이며, CLI는 `cairnd` HTTP 클라이언트다. 이 문서의 `cairn-app` 경로는 분리 전 계획 기준이다. 아래 구현·검증 체크박스는 자동 테스트와 프로브로 확인해 닫았고, 운영자 리뷰 게이트는 사람의 승인 전까지 열어 둔다.


## 변경 요약

기존 파도책방 데스크톱 프로토타입(커밋 `95ae726`)을 태그로 보존하고, Rust 2크레이트 워크스페이스(`cairn-core`, `cairn-app`) 기반의 vectorless AI 지식 관리 시스템으로 전환한다. 최종 산출물은 단일 바이너리 `cairn`이며 로컬·Git Vault 관리, 구독 요금제 우선 AI 컴파일, 4개 시각 웹 UI, MCP 서버, Phase 3 지식 에이전트 루프를 단계적으로 완성한다.

## PR 목록 (머지 순서)

1. `PR-01`: 서점 프로토타입 보존 및 2크레이트 워크스페이스 초기화
2. `PR-02`: `cairn-core` 도메인 타입, 평문 Vault 스토리지, 결정적 커밋 게이트, 맵 생성기
3. `PR-03`: SQLite FTS5 한국어 복합 검색 인덱스와 1-hop 그래프 확장
4. `PR-04`: 로컬·원격 Git 저장소 동기화와 `maps/*.md` 충돌 자동 재생성
5. `PR-05`: 구독 우선 `LlmProvider` 어댑터 (Pi RPC, 공식 구독 CLI, HTTP 보조)
6. `PR-06`: 8개 핵심 연산 파이프라인, 한도 초과 재개 큐, `cairn` CLI
7. `PR-07`: 로컬 HTTP/SSE 서버와 4개 시각 화면 내장 웹 UI
8. `PR-08`: stdio MCP 서버와 멀티 Vault 레지스트리
9. `PR-09`: Phase 3 지식 에이전트 정원사 루프(`cairn agent watch`)와 멀티 Vault 질의 라우터

## 의존성 그래프와 파일 소유권

```text
main (95ae726)
  └── PR-01 (워크스페이스 초기화)
        └── PR-02 (도메인 · Vault · 커밋 게이트 · 맵 생성)
              ├── PR-03 (SQLite FTS5 인덱스)      [PR-04, PR-05와 병렬 가능]
              ├── PR-04 (Git 동기화 · 충돌 해소)   [PR-03, PR-05와 병렬 가능]
              └── PR-05 (구독 우선 LLM 어댑터)     [PR-03, PR-04와 병렬 가능]
                    └── PR-06 (통합 파이프라인 · CLI)  [PR-03, PR-04, PR-05 합류]
                          ├── PR-07 (HTTP/SSE · 시각 웹 UI)  [PR-08과 병렬 가능]
                          └── PR-08 (MCP 서버 · 멀티 Vault)   [PR-07과 병렬 가능]
                                └── PR-09 (Phase 3 지식 에이전트)
```

| PR | 분기 기준 | 선행 머지 필요 | 수정·생성 허용 경로 | 리뷰 게이트 |
| --- | --- | --- | --- | --- |
| `PR-01` | `main` | 없음 | `Cargo.toml`, `Cargo.lock`, `crates/cairn-core/Cargo.toml`, `crates/cairn-core/src/lib.rs`, `crates/cairn-app/Cargo.toml`, `crates/cairn-app/src/main.rs`, 기존 `src/**`, `scripts/**`, `assets/**`, `README.md`, `docs/design.md` | 없음 |
| `PR-02` | `main` | `PR-01` | `crates/cairn-core/Cargo.toml`, `Cargo.lock`, `crates/cairn-core/src/{lib,domain,vault,gate,map_gen}.rs` | 없음 |
| `PR-03` | `main` | `PR-02` | `crates/cairn-core/Cargo.toml`, `Cargo.lock`, `crates/cairn-core/src/index.rs`, `crates/cairn-core/src/lib.rs`(모듈 노출 1줄) | 없음 |
| `PR-04` | `main` | `PR-02` | `crates/cairn-core/src/git.rs`, `crates/cairn-core/src/lib.rs`(모듈 노출 1줄) | 없음 |
| `PR-05` | `main` | `PR-02` | `crates/cairn-core/Cargo.toml`, `Cargo.lock`, `crates/cairn-core/src/llm/**`, `crates/cairn-core/src/lib.rs`(모듈 노출 1줄) | 없음 |
| `PR-06` | `main` | `PR-03`, `PR-04`, `PR-05` | `crates/cairn-core/src/pipeline.rs`, `crates/cairn-core/src/lib.rs`, `crates/cairn-app/Cargo.toml`, `Cargo.lock`, `crates/cairn-app/src/main.rs` | 운영자 리뷰 필수 (CLI UX) |
| `PR-07` | `main` | `PR-06` | `crates/cairn-app/Cargo.toml`, `Cargo.lock`, `crates/cairn-app/src/server.rs`, `crates/cairn-app/src/main.rs`(ui 연결), `crates/cairn-app/web/**` | 운영자 리뷰 필수 (시각 UI) |
| `PR-08` | `main` | `PR-06` | `crates/cairn-core/src/registry.rs`, `crates/cairn-app/src/mcp.rs`, `crates/cairn-app/src/main.rs`(mcp 연결) | 운영자 리뷰 필수 (MCP 계약) |
| `PR-09` | `main` | `PR-07`, `PR-08` | `crates/cairn-core/src/agent.rs`, `crates/cairn-core/src/pipeline.rs`(멀티 Vault 조회), `crates/cairn-app/src/main.rs`(agent 서브커맨드) | 운영자 리뷰 필수 (자율 실행) |

---

## PR-01. 서점 프로토타입 보존 및 2크레이트 워크스페이스 초기화

- [x] **선행 조건**. `main` 최신 커밋(`95ae726`)에 `git tag archive/bookstore-prototype 95ae726` 태그를 생성해 기존 프로토타입 이력을 보존한다.
- [x] **변경 파일**. 루트 `Cargo.toml`을 workspace 매니페스트로 교체하고, `crates/cairn-core`, `crates/cairn-app` 골격을 만든다. 기존 `src/**`, `scripts/macos.sh`, `scripts/check-pi.sh`, `docs/screenshots/**`를 제거하고 `README.md`와 `docs/design.md`가 [docs/architecture.md](architecture.md)를 가리키도록 정리한다.
- [x] **핵심 변경**. Rust 1.99.1(edition 2024) 기반 2크레이트 워크스페이스에서 `cairn --version`이 실행되는 최소 골격을 세운다.
- [x] **관측 결과**. `cargo run -p cairn-app -- --version`이 `cairn 0.2.0`을 출력하고 종료 코드 0으로 끝난다.
- [x] **Unit 검증**. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` 모두 통과한다.
- [x] **Live 검증**. `git show archive/bookstore-prototype:src/model.rs | head -n 5`로 기존 서점 코드 복원 가능성을 확인하고, `target/debug/cairn --version`을 직접 실행해 출력 문자열과 종료 코드 0을 확인한다.
- [x] **Perf 검증**. 지표: 클린 릴리스 빌드 시간 및 단일 바이너리 크기. 프로브: `cargo build --release -p cairn-app` 후 `ls -lh target/release/cairn`. 기준선: 이 PR에서 최초 측정해 `docs/perf-baseline.md` 또는 PR 본문에 기록한다. 실패 기준: 릴리스 빌드 실패 또는 의존성 없는 골격 바이너리가 20MB를 초과할 때.

---

## PR-02. `cairn-core` 도메인 타입, 평문 Vault 스토리지, 결정적 커밋 게이트, 맵 생성기

- [x] **선행 조건**. `PR-01` 머지 완료.
- [x] **변경 파일**. `crates/cairn-core/src/{domain,vault,gate,map_gen}.rs`, `crates/cairn-core/Cargo.toml`, `Cargo.lock`.
- [x] **핵심 변경**. `SourceId`, `NodeId`, `TopicSlug`, `KnowledgeNode`, `CitationAnchor`, `ConflictRecord`, `VaultPatch` 타입을 정의한다. `vault.rs`에 `vault.toml`, `sources/<sha256>/`, `nodes/<ulid>.md`(YAML frontmatter), `conflicts/<ulid>.json`의 파싱과 임시 파일+`rename` 원자적 쓰기를 구현한다. `gate.rs`에 출처 실존·인용 해시 일치·비파괴 대체·참조 무결성 검증기를 구현한다. `map_gen.rs`에 `maps/MAP.md`(3,000토큰 상한)와 `maps/<topic>.md` 결정적 생성기를 구현한다.
- [x] **관측 결과**. 임시 디렉터리에서 원본 등록, 유효 패치 적용, `maps/MAP.md` 생성이 외부 AI 호출 없이 결정적으로 동작한다. 출처가 빠졌거나 해시가 틀린 패치는 디스크를 단 1바이트도 바꾸지 않고 거절된다.
- [x] **Unit 검증**. 아래 실패·성공 케이스 단위 테스트 통과:
  - `citations`가 빈 노드 거절
  - `excerpt_hash` 불일치 패치 거절 및 디스크 무변경 확인
  - 존재하지 않는 `links[].target` 거절
  - `SupersedeNode` 적용 시 기존 노드 `status = Superseded { by }` 보존 확인
  - `sources/` 동일 내용 2회 수집 시 멱등성(동일 `SourceId`, 중복 디렉터리 없음) 확인
  - `MAP.md`가 3,000토큰 상한을 초과할 때 하위 주제 맵으로 자동 분할되는지 확인
- [x] **Live 검증**. `cargo test -p cairn-core -- --nocapture`에서 실제 임시 Vault를 생성한 뒤 `nodes/*.md`와 `maps/MAP.md`를 디스크에서 직접 읽어 frontmatter 파싱 재로드가 원본 구조체와 100% 일치하는지 검증한다.
- [x] **Perf 검증**. 지표: 1,000개 노드 기준 `map_gen::rebuild_maps` + `gate::validate_and_apply` 소요 시간. 프로브: `cairn-core` 벤치 테스트(`bench_gate_and_map_1000_nodes`). 기준선: PR-01 기준선 없음(이 PR에서 최초 측정). 실패 기준: 1,000노드 맵 재생성이 500ms를 초과하거나 1건 패치 검증이 50ms를 초과할 때.

---

## PR-03. SQLite FTS5 한국어 복합 검색 인덱스와 1-hop 그래프 확장

- [x] **선행 조건**. `PR-02` 머지 완료. (`PR-04`, `PR-05`와 병렬 개발 가능.)
- [x] **변경 파일**. `crates/cairn-core/src/index.rs`, `crates/cairn-core/Cargo.toml`(`rusqlite` bundled), `Cargo.lock`, `crates/cairn-core/src/lib.rs`.
- [x] **핵심 변경**. `.cairn/index.sqlite` 생성, `files`/`nodes`/`edges`/`nodes_fts_word`(`unicode61`)/`nodes_fts_trigram`(`trigram`) 스키마, 해시 기반 증분 동기화, 손상 파일 감지 시 자동 재구축, 한국어 복합 점수 합산, 1-hop 역링크·의존 관계 확장을 구현한다.
- [x] **관측 결과**. `.cairn/index.sqlite`를 삭제하고 다시 열어도 모든 노드와 링크가 100% 복구되며, 한국어 조사 변형("부분예약을"으로 "부분 예약" 검색)과 2자 키워드("재고") 검색이 정확히 적중한다.
- [x] **Unit 검증**. 아래 테스트 통과:
  - 한국어 띄어쓰기·조사 변형 질의 적중 테스트
  - 2자 이하 단문 키워드 검색 테스트
  - 1-hop `DependsOn` 및 `Contradicts` 인접 노드 확장 테스트
  - `.cairn/index.sqlite`에 임의 바이트를 덮어써 손상시킨 뒤 자동 삭제·재구축 성공 테스트
  - 파일 1건 수정 시 전체 재색인이 아닌 증분 1건만 갱신되는지 확인
- [x] **Live 검증**. 실제 Vault 폴더에 한국어·영문 혼합 노드 50건을 생성하고 `rm -rf .cairn` 실행 후 `index::sync`를 호출해 검색 결과가 삭제 전과 동일한 ID 순서로 반환되는지 검증한다.
- [x] **Perf 검증**. 지표: 1,000개 노드 전체 재색인 시간 및 복합 검색 P95 지연. 프로브: `cairn-core` 벤치 테스트(`bench_fts_1000_nodes`). 기준선: 이 PR에서 최초 측정 기록. 실패 기준: 1,000노드 전체 재색인이 2,000ms 초과 또는 검색 P95가 50ms 초과할 때.

---

## PR-04. 로컬·원격 Git 저장소 동기화와 `maps/*.md` 충돌 자동 재생성

- [x] **선행 조건**. `PR-02` 머지 완료. (`PR-03`, `PR-05`와 병렬 개발 가능.)
- [x] **변경 파일**. `crates/cairn-core/src/git.rs`, `crates/cairn-core/src/lib.rs`.
- [x] **핵심 변경**. 로컬 `git init -b main`, `.gitignore`(`.cairn/`) 보장, 배치 단위 구조화 커밋, `git::sync`(원격 `fetch` + `pull --rebase` + `push`), `maps/*.md` 전용 충돌 자동 재생성 및 `rebase --continue`, `nodes/*.md` 충돌 시 안전한 `rebase --abort`와 충돌 목록 보고를 구현한다.
- [x] **관측 결과**. 두 개의 로컬 클론이 같은 원격 bare 저장소에 서로 다른 노드를 추가하고 동시에 `maps/MAP.md`를 바꿨을 때, `git::sync`가 맵 충돌을 자동 재생성으로 풀고 두 노드를 모두 보존한 채 푸시한다.
- [x] **Unit 검증**. 실제 로컬 `git init --bare` 원격 저장소와 2개 클론(`clone-a`, `clone-b`)을 이용한 통합 테스트 통과:
  - 빈 폴더 자동 `git init` 및 `.cairn/` 미추적 확인
  - 서로 다른 노드 추가 + `MAP.md` 동시 수정 후 `sync` 자동 수렴 확인
  - 동일 `nodes/<ulid>.md` 충돌 시 `rebase --abort` 실행 및 작업 트리 손상 없음 확인
  - `revert_commit`으로 마지막 컴파일 배치를 깨끗하게 되돌리기 확인
- [x] **Live 검증**. 임시 bare 원격 저장소에 대해 `git log --oneline --graph`로 양쪽 클론의 노드가 모두 `main`에 선형 커밋으로 합쳐졌고 `git status --porcelain`이 비어 있음을 확인한다.
- [x] **Perf 검증**. 지표: 100개 노드 저장소에서 구조화 커밋 및 로컬 bare 원격 `sync` 소요 시간. 프로브: `git::tests::bench_sync_local_bare`. 기준선: 이 PR에서 최초 측정 기록. 실패 기준: 단일 커밋이 300ms 초과 또는 로컬 bare sync가 1,000ms 초과할 때.

---

## PR-05. 구독 우선 `LlmProvider` 어댑터 (Pi RPC, 공식 구독 CLI, HTTP 보조)

- [x] **선행 조건**. `PR-02` 머지 완료. (`PR-03`, `PR-04`와 병렬 개발 가능.)
- [x] **변경 파일**. `crates/cairn-core/src/llm/{mod,pi,cli,http}.rs`, `crates/cairn-core/Cargo.toml`, `Cargo.lock`, `crates/cairn-core/src/lib.rs`.
- [x] **핵심 변경**. `LlmProvider` trait, 취소 토큰(`CancelFlag`), 표준 오류(`NotInstalled`, `AuthRequired`, `RateLimited`, `Timeout`, `InvalidOutput`)를 정의한다. `pi.rs`는 `pi >= 1.11.0` + RPC 핸드셰이크 + 앱 전용 `--agent-dir` 격리를 구현한다. `cli.rs`는 `claude`, `codex`, `gemini` CLI의 도구 비활성 JSON 단일 응답 어댑터를 구현한다. `http.rs`는 OpenAI 호환 API와 로컬 Ollama 보조 어댑터를 구현한다.
- [x] **관측 결과**. 이 머신의 `pi 1.12.0` 환경에서 버전 거부 없이 RPC 핸드셰이크가 성공하고, 미설치 또는 미로그인 어댑터는 앱 크래시 없이 명확한 로그인 안내 문자열을 반환한다.
- [x] **Unit 검증**. 가짜 바이너리(stub script)와 로컬 mock HTTP 서버로 아래 케이스 통과:
  - Pi RPC `get_available_models` 및 `prompt` 스트림 파싱, 도구 호출(`tool_execution_start`) 시도 시 즉시 중단
  - `pi 1.10.0` 거절, `pi 1.12.0` 허용
  - CLI 어댑터의 429 및 한도 오류를 `LlmError::RateLimited`로 매핑
  - 취소 플래그 설정 시 자식 프로세스 종료(좀비 프로세스 없음)
  - HTTP 어댑터 로컬 mock 서버 요청·응답 파싱 및 타임아웃
- [x] **Live 검증**. 실제 설치된 `/Users/developjik/.local/bin/pi`(`1.12.0`)를 격리된 임시 `--agent-dir`로 실행해 `probe()`가 `AuthRequired`와 로그인 명령을 정확히 반환하고, 빈 프로필 RPC `get_state`가 `messageCount == 0`으로 응답하는 스모크 테스트 통과.
- [x] **Perf 검증**. 지표: 어댑터 `probe()` 및 취소 종료 지연. 프로브: `llm::tests::bench_cancel_cleanup`. 기준선: 이 PR에서 최초 측정 기록. 실패 기준: 취소 요청 후 자식 프로세스 종료가 500ms를 초과할 때.

---

## PR-06. 8개 핵심 연산 파이프라인, 한도 초과 재개 큐, `cairn` CLI

- [x] **선행 조건**. `PR-03`, `PR-04`, `PR-05` 모두 머지 완료.
- [x] **변경 파일**. `crates/cairn-core/src/pipeline.rs`, `crates/cairn-core/src/lib.rs`, `crates/cairn-app/Cargo.toml`, `Cargo.lock`, `crates/cairn-app/src/main.rs`.
- [x] **핵심 변경**. `VaultService`에 8개 핵심 연산(`vault_map`, `vault_ingest`, `vault_compile`, `vault_search`, `vault_ask`, `vault_source_slice`, `vault_conflicts`, `vault_sync`)과 `.cairn/queue.json` 멱등 재개 큐, 3단계 vectorless 조회(`AskResult` + `RetrieveTrace`)를 구현한다. `cairn-app`에 `cairn init`, `cairn add`, `cairn compile`, `cairn search`, `cairn ask`, `cairn conflicts`, `cairn lint`, `cairn sync` CLI를 연결한다.
- [x] **관측 결과**. 터미널에서 `cairn init`, `cairn add doc.md`, `cairn compile`, `cairn ask "질문"`을 순서대로 실행하면 근거 인용 배지와 탐색 경로, 미확인 빈틈을 포함한 답변이 출력된다.
- [x] **Unit 검증**. Mock `LlmProvider`로 아래 통합 시나리오 통과:
  - 자료 4건 투입 후 배치 2회 컴파일 중 2번째 배치에서 `RateLimited`를 주입하면 1번째 배치만 커밋되고 2번째 배치는 `Pending`으로 남으며, 재실행 시 중복 노드 없이 완료됨
  - 모순 자료 투입 시 `ConflictRecord` 생성 및 `resolve_conflict`로 A 채택 후 `Superseded` 전환 확인
  - 근거 없는 질문 시 `gaps` 필드에 미확인 항목 기록 확인
- [x] **Live 검증**. 실제 빌드된 `target/release/cairn` 바이너리로 임시 Vault를 만들고 한국어 마크다운 3건에 대해 `cairn add`, `cairn lint`, `cairn search`, `cairn compile`, `cairn ask`를 순서대로 실행해 종료 코드 0과 JSON 출력 스키마를 검증한다.
- [x] **Perf 검증**. 지표: `cairn search` CLI 콜드 스타트 포함 응답 시간 (500노드 Vault). 프로브: `hyperfine` 또는 10회 반복 타이머로 `target/release/cairn search "예약" --vault <dir>` 측정. 기준선: PR-03 인메모리 검색 기준선과 비교해 프로세스 기동 오버헤드 분리 기록. 실패 기준: CLI 콜드 검색 중앙값이 250ms를 초과할 때.
- [ ] **운영자 리뷰 게이트**. CLI 명령 이름, 오류 메시지, `--json` 출력 형식을 운영자가 검토하고 승인한 뒤 머지한다.

---

## PR-07. 로컬 HTTP/SSE 서버와 4개 시각 화면 내장 웹 UI

- [x] **선행 조건**. `PR-06` 머지 완료. (`PR-08`과 병렬 개발 가능.)
- [x] **변경 파일**. `crates/cairn-app/Cargo.toml`(`axum`, `tokio`, `rust-embed`), `Cargo.lock`, `crates/cairn-app/src/server.rs`, `crates/cairn-app/src/main.rs`, `crates/cairn-app/web/**`.
- [x] **핵심 변경**. `127.0.0.1` 루프백 전용 HTTP/SSE 서버(세션 토큰 `X-Cairn-Token` 검증 포함)와 바이너리 임베드 정적 UI를 구현한다. 4개 화면을 제공한다:
  1. **지식 지도(Map)**. 2단계 SVG 클러스터 지도, 노드 수·갱신 시각·모순 배지, 주제 클릭 시 요약·출처 읽기 패널.
  2. **투입과 컴파일(Ingest)**. 파일 드래그앤드롭·텍스트 붙여넣기, SSE 4단계 진행 표시, diff 요약 카드, 원클릭 `git revert`.
  3. **근거 추적 질문(Ask)**. `trace` 기반 지식 지도 탐색 경로 하이라이트, `[N:<id>]` 클릭 시 원본 발췌 패널 하이라이트, `gaps` 배너.
  4. **모순과 건강 상태(Review & Health)**. 좌우 비교 카드, 원클릭 해소 버튼, 상태 바(노드 수·대기열·만료 예정·Git 동기화·구독 어댑터 상태).
- [x] **관측 결과**. `cairn ui`(또는 `cairn`) 실행 시 별도 서버나 Node 프로세스 없이 기본 브라우저에 4개 화면이 열리고, 파일 드롭부터 질문·경로 하이라이트·원본 인용 확인·모순 해소까지 시각적으로 동작한다.
- [x] **Unit 검증**. `axum::Router` 테스트 클라이언트로 모든 API 엔드포인트(`GET /api/map`, `POST /api/ingest`, `POST /api/compile`, `POST /api/ask`, `GET /api/sources/:id/slice`, `POST /api/conflicts/:id/resolve`, `POST /api/sync`)와 토큰 누락 시 `401 Unauthorized` 차단 테스트 통과.
- [x] **Live 검증**. 실제 `target/release/cairn ui --no-open --port <p>`를 기동하고 브라우저 자동화(Playwright 또는 CDP)로 아래 종단 시나리오를 검증한다:
  - 빈 Vault 초기화 후 파일을 투입했을 때 SSE 완료 카드 표시 확인
  - 지식 지도에서 주제 카드 렌더링 및 클릭 시 읽기 패널 표시 확인
  - 질문 입력 후 지도 탐색 경로 하이라이트와 인용 배지 클릭 시 원본 문맥 표시 확인
  - 모순 카드에서 "A 채택" 클릭 후 열린 모순 건수 0으로 감소 확인
- [x] **Perf 검증**. 지표: 단일 바이너리 크기 증가량, `GET /api/map`(1,000노드) 응답 지연, 초기 페이지 로드 완료 시간. 프로브: `ls -lh target/release/cairn`, `curl` 20회 측정, 브라우저 `DOMContentLoaded` 측정. 기준선: PR-01 바이너리 크기 대비 증분 기록. 실패 기준: 릴리스 바이너리가 45MB 초과, `GET /api/map` P95가 150ms 초과, 초기 화면 로드가 500ms 초과할 때.
- [ ] **운영자 리뷰 게이트**. 4개 화면 스크린샷과 실제 인터랙션 흐름을 운영자가 직접 검토하고 승인한 뒤 머지한다.

---

## PR-08. stdio MCP 서버와 멀티 Vault 레지스트리

- [x] **선행 조건**. `PR-06` 머지 완료. (`PR-07`과 병렬 개발 가능.)
- [x] **변경 파일**. `crates/cairn-core/src/registry.rs`, `crates/cairn-app/src/mcp.rs`, `crates/cairn-app/src/main.rs`.
- [x] **핵심 변경**. 사용자 설정 폴더의 `registry.toml`로 여러 로컬·외부 Git Vault를 등록하고 전환한다. `cairn mcp [--vault <id>] [--read-only]` stdio JSON-RPC 2.0 MCP 서버를 구현해 8개 도구(`kb_map`, `kb_ingest`, `kb_compile`, `kb_search`, `kb_ask`, `kb_source_slice`, `kb_conflicts`, `kb_sync`)를 노출한다. `--read-only` 모드에서는 쓰기 도구 4종을 목록에서 제외하고 호출 시 거절한다.
- [x] **관측 결과**. 외부 AI 코딩 에이전트(Devin, Claude Code, Codex 등)가 `cairn mcp`를 등록해 지식 저장소를 직접 검색하고 근거 답변을 받아 갈 수 있다.
- [x] **Unit 검증**. JSON-RPC 요청 스트림 테스트로 `initialize`, `tools/list`, `tools/call` 정상 응답, `--read-only`에서 `kb_ingest`·`kb_compile`·`kb_sync` 거절, 잘못된 인자 에러 코드 반환 확인.
- [x] **Live 검증**. 실제 `target/release/cairn mcp --vault <dir>` 프로세스를 파이프로 실행해 `initialize`, `tools/list`, `tools/call(kb_search)`, `tools/call(kb_source_slice)`를 순서대로 호출했을 때 유효한 MCP JSON-RPC 응답과 종료 코드 0을 확인한다.
- [x] **Perf 검증**. 지표: `cairn mcp` 프로세스 기동 후 `initialize` + `tools/list` 응답 시간. 프로브: 파이프 왕복 타이머 10회 측정. 기준선: 이 PR에서 최초 측정 기록. 실패 기준: 기동 후 첫 응답이 300ms를 초과할 때.
- [ ] **운영자 리뷰 게이트**. MCP 도구 이름, 스키마, `--read-only` 기본 보안 정책을 운영자가 검토하고 승인한 뒤 머지한다.

---

## PR-09 (Phase 3). 지식 에이전트 정원사 루프와 멀티 Vault 질의 라우터

- [x] **선행 조건**. `PR-07`, `PR-08` 모두 머지 완료.
- [x] **변경 파일**. `crates/cairn-core/src/agent.rs`, `crates/cairn-core/src/pipeline.rs`, `crates/cairn-app/src/main.rs`.
- [x] **핵심 변경**. `cairn agent watch` 명령으로 지정 폴더 감시(`inbox/` 자동 수집·배치 컴파일), `valid_until` 만료 노드 탐지, 과밀 주제 맵 분할, 구독 한도 초과 시 지수 백오프 대기를 구현한다. `vault_ask`가 `vault_ids` 배열을 받아 개인 Vault와 프로젝트 Vault를 읽기 전용으로 병렬 라우팅하고 출처 Vault를 구분해 표시하게 확장한다.
- [x] **관측 결과**. 사용자가 지정 폴더에 문서를 넣기만 하면 백그라운드 정원사 루프가 자동으로 컴파일하고 Git 커밋을 남기며, 질문 시 여러 Vault의 지식을 출처 경계를 섞지 않고 통합 답변한다.
- [x] **Unit 검증**. 아래 테스트 통과:
  - 폴더에 파일 3건 연속 생성 시 디바운스 후 1회 배치 컴파일 실행
  - `valid_until`이 오늘 이전인 노드가 건강 상태 보고에 `Stale`로 표기됨
  - 멀티 Vault 조회 시 Vault A와 Vault B의 노드가 섞여 저장되지 않고 읽기 전용 인용에 각각 `vault_id`가 보존됨
- [x] **Live 검증**. 실제 `target/release/cairn agent watch`를 실행한 상태에서 임시 `inbox/`에 마크다운 파일을 복사해 5초 이내 자동 `sources/` 이동, 컴파일, Git 커밋 생성을 확인하고, `SIGINT` 전송 시 1초 이내 정상 종료(잠금 파일 미잔류)를 검증한다.
- [x] **Perf 검증**. 지표: 유휴 상태(`watch` 대기 중) CPU 사용률 및 RSS 메모리, 3개 Vault 병렬 `vault_search` 지연. 프로브: `ps -o %cpu,rss` 10초 샘플링 및 병렬 검색 타이머. 기준선: PR-03 단일 Vault 검색 기준선과 비교. 실패 기준: 유휴 CPU 1% 초과, 유휴 RSS 50MB 초과, 3개 Vault 병렬 검색이 단일 Vault P95의 2배를 초과할 때.
- [ ] **운영자 리뷰 게이트**. 백그라운드 자동 커밋 정책, 한도 초과 백오프 간격, 멀티 Vault 권한 경계를 운영자가 검토하고 승인한 뒤 머지한다.

---

## 구현 전 미검증 항목 (실행 단계에서 증명 필요)

아래 4가지는 설계와 환경 조사만으로 확정할 수 없으며, 해당 PR의 Live 검증에서 직접 측정해 확인해야 한다.

1. **실제 구독 계정 호출 품질과 지연 (`PR-05`, `PR-06`)**. 로컬에 `pi 1.12.0` 설치와 CLI 플래그는 확인했으나, 실제 Codex·Copilot·Kimi Code·Claude 구독 계정으로 `VaultPatch` JSON 스키마를 안정적으로 생성하는지, 한국어 추출 품질과 응답 지연은 어느 정도인지 실호출 측정이 필요하다.
2. **한국어 FTS5 `trigram` + `unicode61` 검색 재현율 (`PR-03`)**. SQLite 3.54.0과 `rusqlite` bundled FTS5의 동작은 표준 사양이나, 실제 한국어 업무 문서에서 복합 명사·약어·외래어 혼용 시 정밀도와 재현율 가중치(현재 설계 1.0 대 0.7)는 실데이터 평가로 조정이 필요할 수 있다.
3. **PDF 텍스트 추출 품질 (`PR-02` 이후 선택 확장)**. 1단계는 Markdown, TXT, JSON, 소스 코드를 기본 지원한다. 표나 다단 편집이 많은 한국어 PDF는 순수 Rust 크레이트(`pdf-extract`)만으로 텍스트 순서가 깨질 수 있어, 실제 샘플 PDF로 프로토타입 검증 후 외부 추출기 어댑터 전환 여부를 결정한다.
4. **대규모 Vault에서 `MAP.md` 자동 분할 임계치 (`PR-02`, `PR-06`)**. 3,000토큰 상한과 2단계 주제 맵이 노드 1,000건 이상에서도 1회 라우팅 정확도를 유지하는지는 실데이터 벤치마크로 검증해야 한다.
