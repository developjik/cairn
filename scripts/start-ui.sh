#!/bin/sh
# Cairn UI 서버를 처음 실행하거나 매일 여는 용도로 쓰는 런처.
# - UI 서버 바이너리(cairnd)가 없으면 한 번 빌드한다.
# - 지식 보관함(Vault)이 없으면 만든다.
# - 로컬 UI 서버를 띄우고 기본 브라우저를 연다.
set -eu

REPO_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$REPO_DIR"

BIN="$REPO_DIR/target/release/cairnd"
if [ ! -x "$BIN" ]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "Rust(cargo)가 필요합니다. README의 '소스에서 직접 실행하기'를 먼저 확인해 주세요." >&2
    exit 1
  fi
  echo "처음 실행이라 UI 서버를 준비하고 있습니다. 잠시만 기다려 주세요..."
  cargo build --release -p cairn-server
fi

VAULT=${CAIRN_VAULT:-"$HOME/Documents/Cairn Vault"}
if [ ! -f "$VAULT/vault.toml" ]; then
  echo "새 지식 보관함을 만듭니다: $VAULT"
  "$BIN" --vault "$VAULT" --init-only >/dev/null
  echo "보관함이 만들어졌습니다. AI 연결 설정은 README의 'AI 설정'을 한 번만 확인해 주세요."
  echo "설정 파일: $VAULT/vault.toml"
fi

exec "$BIN" --vault "$VAULT" "$@"
