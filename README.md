# Knowledge Studio

임베딩과 벡터 데이터베이스 없이 동작하는 vectorless AI 지식 관리 시스템입니다. 로컬 폴더나 Git 저장소 위에 AI가 컴파일하고 유지보수하는 지식 저장소(Vault)를 구축하며, Rust 단일 바이너리 `ks`로 실행합니다.

전체 기술 명세는 [아키텍처 설계](docs/architecture.md), 단계별 실행 계획은 [구현 계획](docs/plan.md)을 참고하세요.

이 저장소의 초기 파도책방 데스크톱 프로토타입은 `archive/bookstore-prototype` 태그에 보존되어 있습니다.

## 빌드와 실행

Rust 1.99.1(edition 2024)이 필요합니다. `rust-toolchain.toml`이 도구체인을 고정합니다.

```bash
cargo build -p ks-app
target/debug/ks --version
```

## 사용법

```bash
# Vault 초기화 (로컬 Git 자동 생성)
ks init ~/knowledge-vault

# 자료 투입과 컴파일
ks --vault ~/knowledge-vault add ./notes/정책.md
ks --vault ~/knowledge-vault compile

# 검색과 근거 추적 질문
ks --vault ~/knowledge-vault search "부분 예약"
ks --vault ~/knowledge-vault ask "재고가 부족하면 주문을 어떻게 처리해?"

# 4개 화면 시각 UI (127.0.0.1 전용, 세션 토큰 인증)
ks --vault ~/knowledge-vault ui

# MCP 서버 (외부 에이전트 연동)
ks mcp --vault ~/knowledge-vault --read-only

# 여러 Vault 등록과 질의, 정원사 에이전트
ks vaults register ~/knowledge-vault --id personal --name personal
ks ask --vaults personal,project "예약 규칙"
ks --vault ~/knowledge-vault agent watch
```

AI 어댑터는 `vault.toml`의 `[llm] primary_adapter`로 선택합니다. 기본값은 Pi RPC(`pi`)이며, 이미 로그인한 `claude`/`codex`/`gemini` 구독 CLI와 OpenAI 호환 HTTP, Ollama를 보조 어댑터로 지원합니다. Pi를 쓰려면 `pi auth login <provider>`로 먼저 로그인하세요. 별도 Vault 전용 격리 프로필이 기본값(`pi_profile = "isolated"`)이며, `~/.pi/agent`에 구성한 커스텀 제공자(예: OpenGateway)를 그대로 쓰려면 `provider`, `model`과 함께 `pi_profile = "user"`를 지정합니다.

## 검증

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p ks-app
```
