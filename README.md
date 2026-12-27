# Cairn

내 문서와 메모를 AI가 읽기 쉬운 지식으로 정리해 주고, 질문하면 **출처와 함께** 답해 주는 로컬 지식 보관함입니다. 임베딩이나 별도 데이터베이스 설치 없이 내 컴퓨터 폴더(그리고 원하면 Git)에 저장됩니다.

- 원본 문서는 `sources/`에 그대로 보존됩니다. 현재 Markdown, TXT, HTML, JSON, 코드 같은 UTF-8 텍스트 문서를 지원하며 PDF·Word 바이너리 문서는 아직 직접 넣을 수 없습니다.
- AI가 정리한 지식은 근거 없는 내용이 들어오지 않도록 검증한 뒤에만 저장됩니다.
- 질문 답변에는 원문 인용이 붙고, 확인되지 않은 내용은 "근거 없음"으로 따로 표시됩니다.

기술 설계는 [아키텍처](docs/architecture.md), 단계별 계획은 [구현 계획](docs/plan.md)에 있습니다.

## 설치 없이 바로 실행하기 (macOS, 권장)

Rust를 설치하지 않아도 됩니다. Apple Silicon과 Intel Mac을 모두 지원하는 범용 앱입니다.

### 1. 앱 다운로드

1. [최신 배포판 Releases](https://github.com/developjik/cairn/releases/latest)에서 **`Cairn-0.2.0-macos-universal.zip`**을 받습니다.
2. 압축을 풀고 **`Cairn.app`**을 **응용 프로그램(Applications)** 폴더로 옮깁니다.
3. 처음 열 때는 앱을 우클릭 → **열기**를 한 번 선택합니다. (인터넷에서 받은 앱 확인 절차)
4. 그러면 아래 위치에 보관함이 자동으로 만들어지고, 첫 설정용 `vault.toml`이 열리면서 브라우저에 UI가 열립니다.

```text
~/Documents/Cairn Vault
```

> 두 번째 실행부터는 앱 아이콘을 더블클릭만 하면 됩니다.

터미널에서만 쓰고 싶다면 Releases의 `cairn-0.2.0-macos-universal.tar.gz`를 받아 압축을 풀고 `./cairn`을 실행하면 됩니다.

### 2. AI 설정 (처음 한 번만)

보관함의 `vault.toml`에서 `[llm]` 부분을 한 번만 맞춰 주세요. 아래 셋 중 내가 쓰는 방법 하나만 고르면 됩니다.

**A. Pi 구독 계정 사용 (기본)**

```toml
[llm]
primary_adapter = "pi"
provider = "openai-codex"
model = ""
fallback_adapter = ""
pi_profile = "isolated"
```

터미널에서 한 번 `pi auth login openai-codex`로 로그인합니다. 다른 Pi 제공자를 쓸 때는 `provider`와 `model`을 그 값으로 바꿉니다.

예를 들어 OpenGateway의 `deepseek/deepseek-v4.1-flash-santa`를 이미 Pi에 설정해 두었다면:

```toml
[llm]
primary_adapter = "pi"
provider = "opengateway"
model = "deepseek/deepseek-v4.1-flash-santa"
fallback_adapter = ""
pi_profile = "user"
```

**B. 이미 로그인한 Claude / Codex / Gemini CLI 사용**

```toml
[llm]
primary_adapter = "claude_cli"   # 또는 "codex_cli", "gemini_cli"
provider = ""
model = ""
fallback_adapter = ""
```

**C. OpenAI 호환 API 또는 Ollama 사용**

```toml
[llm]
primary_adapter = "http"
provider = ""
model = "사용할-모델-이름"
fallback_adapter = ""
```

API 주소와 키는 환경 변수 `CAIRN_HTTP_BASE_URL`, `CAIRN_HTTP_API_KEY`로 전달합니다. 로컬 Ollama는 `primary_adapter = "ollama"`로 쓸 수 있습니다.

### 3. 매일 사용하기

`Cairn` 앱을 더블클릭하면 기본 브라우저에서 아래 화면이 열립니다.

1. **투입 · 컴파일 (INGEST)** — 문서를 끌어다 놓거나 텍스트를 붙여넣고 **텍스트 수집 및 컴파일**을 누릅니다. 진행 단계가 화면에 바로 보이고, 끝나면 추가된 노드 수와 커밋 번호가 나옵니다.
2. **지식 지도 (MAP)** — 주제 카드를 누르면 정리된 지식과 출처를 읽을 수 있습니다.
3. **근거 질문 (ASK)** — 질문을 입력하면 지도 위에 탐색 경로가 표시되고, 답변 옆 인용 배지를 누르면 원본 문장이 열립니다. 근거가 없는 부분은 따로 표시됩니다.
4. **검토 · 상태 (REVIEW & HEALTH)** — 서로 모순되는 주장이 있으면 좌우 비교 카드가 뜹니다. **A 채택 / B 채택 / 조건부 공존** 중 하나를 누르면 됩니다.

> 노트를 직접 편집할 필요는 없습니다. 원본 문서만 넣고 질문하면 됩니다. 잘못 컴파일했으면 화면의 **원클릭 되돌리기**로 마지막 배치를 되돌릴 수 있습니다.

## 소스에서 직접 실행하기 (개발자용)

배포판을 만들거나 코드를 수정할 때만 Rust가 필요합니다. Rust 1.99.1(edition 2024)을 설치한 뒤:

```bash
cargo build --release -p cairn-app
./target/release/cairn --version

# 배포용 앱(.app)과 CLI 압축 파일 만들기
./scripts/package-release.sh
```

저장소 루트의 `start-cairn.command`를 더블클릭해도 앱이 없을 때 자동으로 빌드한 뒤 UI를 엽니다. 보관함을 다른 폴더로 지정하려면:

```bash
CAIRN_VAULT="$HOME/Documents/내 지식" ./scripts/start-ui.sh
```

## 터미널이 편할 때

```bash
# 보관함 직접 만들기
./cairn init ~/knowledge-vault

# 문서 넣고 컴파일
./cairn --vault ~/knowledge-vault add ./notes/정책.md
./cairn --vault ~/knowledge-vault compile

# 검색과 근거 질문
./cairn --vault ~/knowledge-vault search "부분 예약"
./cairn --vault ~/knowledge-vault ask "재고가 부족하면 주문을 어떻게 처리해?"

# UI 열기
./cairn --vault ~/knowledge-vault ui
```

위 예시의 `./cairn`는 Releases에서 받은 CLI 압축을 풀었거나 `cargo build --release -p cairn-app`로 만든 바이너리 위치에 맞춰 사용하면 됩니다.

## 고급 기능

```bash
# 외부 AI 에이전트가 읽기 전용으로 지식 보관함을 조회 (MCP 서버)
./cairn mcp --vault ~/knowledge-vault --read-only

# 여러 보관함 등록과 동시 질의
./cairn vaults register ~/knowledge-vault --id personal --name personal
./cairn ask --vaults personal,project "예약 규칙"

# 폴더에 문서를 넣으면 자동으로 컴파일하는 정원사 모드
./cairn --vault ~/knowledge-vault agent watch
```

## 문제가 생기면

- **AI 로그인이 필요하다고 나올 때** — `vault.toml`의 `[llm]` 설정과 로그인 상태를 확인합니다. Pi는 `pi auth login <provider>`, Claude는 `claude login` 등입니다.
- **화면이 안 열릴 때** — 백그라운드에 이전 앱이 떠 있을 수 있습니다. 터미널에서 `cairn ui`가 출력한 주소를 브라우저에 붙여넣어도 됩니다.
- **검색 결과가 이상할 때** — 보관함 폴더의 `.cairn/`만 지우면 다음 실행 때 검색 인덱스가 자동으로 다시 만들어집니다. 원본 `sources/`, `nodes/`, `maps/`는 그대로 남습니다.
- **같은 문서를 두 번 넣었을 때** — 같은 해시의 원본은 자동으로 한 번만 저장됩니다.

## 개발과 검증

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p cairn-app
```

초기 파도책방 데스크톱 프로토타입은 `archive/bookstore-prototype` 태그에 보존되어 있습니다.
