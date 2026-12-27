# Cairn

내 문서와 메모를 AI가 읽기 쉬운 지식으로 정리해 주고, 질문하면 **출처와 함께** 답해 주는 로컬 지식 보관함입니다. 임베딩이나 별도 데이터베이스 설치 없이 내 컴퓨터 폴더(그리고 원하면 Git)에 저장됩니다.

- 원본 문서는 `sources/`에 그대로 보존됩니다. Markdown, TXT, HTML, JSON, 코드 같은 UTF-8 텍스트 문서를 기본으로 지원합니다. PDF·Word·PowerPoint·Excel은 `vault.toml`의 `[ingest] doc_converter`에 MarkItDown 같은 외부 변환기를 지정하면 변환된 Markdown으로 저장합니다.
- AI가 정리한 노드는 출처 원문의 앵커와 해시를 검증한 뒤에만 저장됩니다. 다만 인용이 주장 내용을 의미적으로 뒷받침하는지 자동 검증하지는 않습니다.
- 답변은 검색된 노드 근거로 생성되고 인용 배지를 표시합니다. 답변 후에는 문장별 인용 노드와 근거의 어휘 겹침, 인용한 원문 발췌의 해시 일치, 같은 LLM provider를 이용한 의미 검증(`supported`/`contradicted`/`unclear`)을 수행하고 결과를 화면에 표시합니다. 저장소에서 확인하지 못한 항목은 모델이 `gaps`로 보고합니다.

기술 설계는 [아키텍처](docs/architecture.md), 단계별 계획은 [구현 계획](docs/plan.md)에 있습니다.

## 검증 범위와 현재 한계

- 컴파일 게이트는 출처 파일 존재, 인용 앵커 추출, 발췌 해시, 참조 무결성, 비파괴 대체를 검증합니다. 주장의 의미적 사실 여부는 자동 검증하지 않습니다.
- 답변 후처리는 문장별로 인용한 노드와 근거 텍스트의 어휘 겹침, 인용한 원문 발췌의 해시 일치를 확인한 뒤 같은 LLM provider로 각 문장이 근거에 지지되는지 의미 검증합니다. 검증에 실패한 문장은 "인용 근거가 약한 문장" 배너로 표시합니다. 의미 검증은 문장마다 추가 LLM 호출을 사용하며, 검증 자체도 모델 판단이므로 절대적 사실 증명은 아닙니다. 답변에 인용 배지가 빠진 문장이 있으면 교정 요청을 한 번 더 보내고, 그래도 남으면 답변에서 이미 인용한 노드 배지로 보완합니다. 목록 도입·전이 문장과 라벨만 있는 불릿은 답변에서 제거합니다. `gaps`의 정확성은 표본 파일럿 감사만 수행했고 전체 검증은 하지 않습니다.
- 현재 단일 사용자 로컬 도구이며 사용자 인증·권한 관리가 없습니다.
- PDF·Word·PowerPoint·Excel은 외부 `doc_converter`를 지정해야 하며, 지정하지 않으면 해당 바이너리 문서는 거절됩니다.
- 배포 패키지는 macOS 앱(Cairn.app)과 Linux/Windows용 CLI·서버 아카이브로 제공합니다. Windows/Linux 아카이브는 공증되지 않은 개발용이며, macOS 앱도 Apple Developer ID가 없으면 ad-hoc 서명으로 배포합니다.
- 폴더 감시는 OS 이벤트가 아니라 주기 폴링 방식입니다.
- 생성 노드와 답변은 `vault.toml`의 `default_language`(기본 `ko`)를 따르도록 프롬프트와 후처리 검증으로 강제합니다. 한국어 설정에서는 요약·본문·답변에 한글이 없으면 컴파일 또는 답변을 거절합니다.
- 문서와 노드 내용은 untrusted data로 취급하라는 지침을 프롬프트에 넣었지만, 프롬프트 인젝션을 완전히 막지는 못합니다.
- 선택한 LLM 어댑터에 따라 문서 내용이 외부 LLM 제공자나 로컬 모델로 전송됩니다. 로컬 보관과 추론 위치는 별개입니다.

## 화면 미리보기

실제 로컬 보관함을 열었을 때의 네 화면입니다. 데모 데이터는 파도책방의 예약·재고 정책을 사용했습니다.

| 지식 지도 | 투입 · 컴파일 |
| --- | --- |
| ![지식 지도 화면](docs/screenshots/map.png) | ![투입과 컴파일 화면](docs/screenshots/ingest.png) |

| 근거 질문 | 검토 · 상태 |
| --- | --- |
| ![근거 질문 화면](docs/screenshots/ask.png) | ![검토와 상태 화면](docs/screenshots/review.png) |

## 설치 없이 바로 실행하기 (macOS, 권장)

Rust를 설치하지 않아도 됩니다. Apple Silicon과 Intel Mac을 모두 지원하는 범용 앱입니다.

### 1. 앱 다운로드

1. [최신 배포판 Releases](https://github.com/developjik/cairn/releases/latest)에서 **`Cairn-0.6.1-macos-universal.zip`**을 받습니다.
2. 압축을 풀고 **`Cairn.app`**을 **응용 프로그램(Applications)** 폴더로 옮깁니다.
3. 처음 열 때는 앱을 우클릭 → **열기**를 한 번 선택합니다. (인터넷에서 받은 앱 확인 절차)
4. 그러면 아래 위치에 보관함이 자동으로 만들어지고 브라우저 UI가 열리며, 첫 실행 AI 설정 마법사가 표시됩니다. 설정을 저장한 뒤 앱을 다시 시작하면 적용됩니다.

```text
~/Documents/Cairn Vault
```

> 두 번째 실행부터는 앱 아이콘을 더블클릭만 하면 됩니다.

터미널에서만 쓰고 싶다면 Releases의 `cairn-0.6.1-macos-universal.tar.gz`를 받아 압축을 풀고 `./cairn`을 실행하면 됩니다. Linux x86_64와 Windows x86_64용 CLI/서버 아카이브도 Releases에 함께 올라갑니다.

### 2. AI 설정 (처음 한 번만)

브라우저의 **AI 설정** 버튼(또는 첫 실행 마법사)에서 설정을 저장하거나, 보관함의 `vault.toml`에서 `[llm]` 부분을 한 번만 맞춰 주세요. 아래 셋 중 내가 쓰는 방법 하나만 고르면 됩니다.

**A. Pi 구독 계정 사용 (기본)**

```toml
[llm]
primary_adapter = "pi"
provider = "openai-codex"
model = ""
fallback_adapter = ""
pi_profile = "isolated"
```

기본값 `pi_profile = "isolated"`는 Vault 안의 앱 전용 프로필을 쓰므로 그 프로필에 로그인해야 합니다. 보관함이 만들어진 뒤 터미널에서 한 번 아래를 실행합니다.

```bash
pi --agent-dir "$HOME/Documents/Cairn Vault/.cairn/pi-agent" auth login openai-codex
```

이미 쓰는 Pi 프로필에 로그인되어 있다면 `vault.toml`의 `pi_profile`을 `"user"`로 바꾸면 기존 로그인을 재사용합니다. `model`을 비워 두면 Pi의 현재 활성 모델이나 해당 provider의 첫 번째 사용 가능 모델을 자동으로 선택합니다. 다른 Pi 제공자를 쓸 때는 `provider`와 `model`을 그 값으로 바꿉니다.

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

API 주소와 키는 환경 변수 `CAIRN_HTTP_BASE_URL`, `CAIRN_HTTP_API_KEY`로 전달합니다. 로컬 Ollama는 `primary_adapter = "ollama"`로 쓸 수 있습니다. Ollama 호출은 구조화 응답 안정성을 위해 thinking을 끄고(`think: false`) 요청하며, 긴 응답이 필요하면 `CAIRN_LLM_TIMEOUT_SECS`로 제한 시간을 늘릴 수 있습니다. `fallback_adapter`를 설정하면 1차 어댑터가 인증 오류나 실행 오류로 실패할 때 대체 어댑터로 자동 재시도합니다.

### 선택: PDF·Word 문서 넣기

`vault.toml`에 Markdown을 표준 출력으로 내보내는 변환기 실행 파일을 지정합니다.

```toml
[ingest]
doc_converter = "markitdown"
```

변환기는 문서 경로 하나를 인자로 받고 UTF-8 Markdown을 표준 출력으로 내보내야 합니다. MarkItDown CLI가 이 형식과 맞습니다. 원본 바이너리는 `sources/<id>/raw.<ext>`에 그대로 보존되고, 변환 결과는 `extracted.txt`에 들어갑니다. 변환기를 지정하지 않으면 `.pdf`, `.docx` 같은 바이너리 문서는 명확한 오류로 거절됩니다.

### 3. 매일 사용하기

`Cairn` 앱을 더블클릭하면 기본 브라우저에서 아래 화면이 열립니다.

1. **투입 · 컴파일 (INGEST)** — 문서를 끌어다 놓거나 텍스트를 붙여넣고 **텍스트 수집 및 컴파일**을 누릅니다. 진행 단계가 화면에 바로 보이고, 끝나면 추가된 노드 수와 커밋 번호가 나옵니다.
2. **지식 지도 (MAP)** — 주제 카드를 누르면 정리된 지식과 출처를 읽을 수 있습니다.
3. **근거 질문 (ASK)** — 질문을 입력하면 지도 위에 탐색 경로가 표시되고, 답변 옆 인용 배지를 누르면 원본 문장이 열립니다. 답변 아래에서 문장별 인용 검증 결과와 모델이 보고한 `gaps`를 확인할 수 있습니다.
4. **검토 · 상태 (REVIEW & HEALTH)** — 서로 모순되는 주장이 있으면 좌우 비교 카드가 뜹니다. **A 채택 / B 채택 / 조건부 공존** 중 하나를 누르면 됩니다.

> 노트를 직접 편집할 필요는 없습니다. 원본 문서만 넣고 질문하면 됩니다. 잘못 컴파일했으면 화면의 **원클릭 되돌리기**로 마지막 배치를 되돌릴 수 있습니다.

선택 기능으로 한국어 형태소 분석기 Kiwi를 켤 수 있습니다.

```bash
cargo build --release --features cairn-core/kiwi
```

켜면 컴파일 문맥 선택이 조사 제거와 문자 n-그램에 더해 Kiwi 형태소 토큰을 사용합니다. Kiwi 런타임 라이브러리와 모델이 없으면 처음 사용할 때 내려받거나, 실패하면 기존 토큰 방식으로 돌아갑니다.

## 소스에서 직접 실행하기 (개발자용)

배포판을 만들거나 코드를 수정할 때만 Rust가 필요합니다. Rust 1.99.1(edition 2024)을 설치한 뒤:

```bash
cargo build --release -p cairn-cli -p cairn-server
./target/release/cairn --version   # CLI + MCP + agent
./target/release/cairnd --version  # UI 로컬 HTTP/SSE 서버

# 배포용 앱(.app)과 CLI 압축 파일 만들기
./scripts/package-release.sh
```

`cairn`과 `cairnd`는 같은 `cairn-core`를 공유하지만 별도 바이너리입니다. CLI는 UI 자산이나 웹 서버 코드를 포함하지 않고, UI 서버는 CLI 명령을 포함하지 않습니다. `cairn` 명령은 Vault 작업마다 짧은 수명의 `cairnd` 프로세스를 시작해 로컬 HTTP API를 호출하므로 `cairnd`가 `cairn` 옆이나 `PATH`에 있어야 합니다. 다른 위치의 서버 바이너리를 쓰려면 `CAIRN_SERVER_BIN` 환경 변수로 지정합니다. HTTP API의 원본 수집은 텍스트, 파일 업로드, 공개 http(s) URL만 받으며 로컬·사설망 URL은 차단합니다.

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

# UI 열기 (소스 빌드 기준)
./target/release/cairnd --vault ~/knowledge-vault
```

`cairn` 명령은 내부적으로 `cairnd`를 임시로 실행해 HTTP로 통신합니다. `cairn`과 `cairnd`를 같은 폴더에 두거나 `CAIRN_SERVER_BIN`으로 서버 경로를 지정하세요.

위 예시의 `./cairn`는 Releases에서 받은 CLI 압축을 풀었거나 `cargo build --release -p cairn-cli -p cairn-server`로 만든 바이너리 위치에 맞춰 사용하면 됩니다. CLI 압축에는 `cairn`과 `cairnd`가 함께 들어 있습니다. UI는 `Cairn.app` 또는 `cairnd`로 실행합니다.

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
- **화면이 안 열릴 때** — 백그라운드에 이전 앱이나 `cairnd`가 떠 있을 수 있습니다. 터미널에서 `cairnd` 또는 `scripts/start-ui.sh`가 출력한 주소를 브라우저에 붙여넣어도 됩니다.
- **CLI가 `cairnd`를 찾지 못할 때** — `cairnd`를 `cairn`과 같은 폴더에 두거나 `cargo build --release -p cairn-server`로 빌드한 뒤 `CAIRN_SERVER_BIN`을 설정합니다.
- **검색 결과가 이상할 때** — 보관함 폴더의 `.cairn/`만 지우면 다음 실행 때 검색 인덱스가 자동으로 다시 만들어집니다. 원본 `sources/`, `nodes/`, `maps/`는 그대로 남습니다.
- **같은 문서를 두 번 넣었을 때** — 같은 해시의 원본은 자동으로 한 번만 저장됩니다.
- **URL을 가져오지 못할 때** — `localhost`, 사설 IP, 링크 로컬 주소는 SSRF 방지를 위해 차단됩니다. 공개 `http(s)` 주소만 넣으세요.

## 다른 플랫폼 빌드와 macOS 공증

`.github/workflows/release.yml`의 수동 실행(`workflow_dispatch`) 또는 `v*` 태그로 macOS·Linux·Windows용 CLI/서버 아카이브를 만들 수 있습니다.

macOS 공증은 Apple Developer ID 인증서가 있을 때만 동작합니다. `APPLE_SIGNING_IDENTITY`를 지정하고 `APPLE_NOTARIZE=1`, `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`를 함께 설정한 뒤 `./scripts/package-release.sh`를 실행하면 서명·공증·staple을 수행합니다. 인증서가 없으면 기존처럼 ad-hoc 서명된 앱이 만들어집니다.

## 라이선스

Cairn은 [MIT License](LICENSE)로 배포됩니다. Copyright (c) 2026 developjik.

## 개발과 검증

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p cairn-cli -p cairn-server
```

브라우저 상호작용과 지도 줌·팬을 확인하려면 Playwright가 설치된 환경에서 `python3 scripts/ui-smoke.py`를 선택적으로 실행할 수 있습니다.

실데이터 검색·컴파일 평가 파일럿 결과는 [평가 파일럿](docs/eval-pilot.md)에 정리되어 있습니다.

초기 파도책방 데스크톱 프로토타입은 `archive/bookstore-prototype` 태그에 보존되어 있습니다.
