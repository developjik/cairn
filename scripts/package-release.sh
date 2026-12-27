#!/bin/sh
# macOS용 배포판을 만든다.
# 산출물:
#   dist/Knowledge-Studio-<version>-macos-universal.zip  (더블클릭 앱)
#   dist/ks-<version>-macos-universal.tar.gz             (CLI + README)
set -eu

REPO_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$REPO_DIR"

VERSION=${VERSION:-0.1.0}
DIST="$REPO_DIR/dist"
STAGE="$DIST/stage"
APP="$STAGE/Knowledge Studio.app"
CLI_STAGE="$STAGE/cli"

rm -rf "$STAGE"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$CLI_STAGE"

if ! rustup target list --installed 2>/dev/null | grep -q '^x86_64-apple-darwin$'; then
  rustup target add x86_64-apple-darwin
fi
if ! rustup target list --installed 2>/dev/null | grep -q '^aarch64-apple-darwin$'; then
  rustup target add aarch64-apple-darwin
fi

cargo build --release --target aarch64-apple-darwin -p ks-app
cargo build --release --target x86_64-apple-darwin -p ks-app

lipo -create \
  "$REPO_DIR/target/aarch64-apple-darwin/release/ks" \
  "$REPO_DIR/target/x86_64-apple-darwin/release/ks" \
  -output "$STAGE/ks"
chmod +x "$STAGE/ks"
file "$STAGE/ks"

cp "$STAGE/ks" "$APP/Contents/Resources/ks"
cp "$REPO_DIR/README.md" "$APP/Contents/Resources/README.md"
cp "$STAGE/ks" "$CLI_STAGE/ks"
cp "$REPO_DIR/README.md" "$CLI_STAGE/README.md"
chmod +x "$APP/Contents/Resources/ks" "$CLI_STAGE/ks"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Knowledge Studio</string>
  <key>CFBundleDisplayName</key><string>Knowledge Studio</string>
  <key>CFBundleIdentifier</key><string>studio.knowledge.app</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleExecutable</key><string>KnowledgeStudio</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

cat > "$APP/Contents/MacOS/KnowledgeStudio" <<'EOF'
#!/bin/sh
set -eu

RESOURCES=$(CDPATH= cd -- "$(dirname -- "$0")/../Resources" && pwd)
BIN="$RESOURCES/ks"
export PATH="/opt/homebrew/bin:/usr/local/bin:${HOME}/.local/bin:${PATH:-/usr/bin:/bin:/usr/sbin:/sbin}"

VAULT=${KS_VAULT:-"${HOME}/Documents/Knowledge Studio Vault"}
if [ ! -f "${VAULT}/vault.toml" ]; then
  "${BIN}" init "${VAULT}" >/dev/null
  if [ "${KS_SKIP_SETUP_UI:-}" != "1" ]; then
    /usr/bin/osascript -e 'display dialog "처음 설정이 필요합니다.\n\n열린 vault.toml의 [llm] 설정을 한 번만 확인해 주세요.\n설정이 끝나면 이 앱을 다시 열면 됩니다." buttons {"확인"} default button 1' >/dev/null 2>&1 || true
    /usr/bin/open -e "${VAULT}/vault.toml" >/dev/null 2>&1 || true
  fi
fi

exec "${BIN}" --vault "${VAULT}" ui "$@"
EOF
chmod +x "$APP/Contents/MacOS/KnowledgeStudio"

codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true

ZIP="$DIST/Knowledge-Studio-${VERSION}-macos-universal.zip"
TARBALL="$DIST/ks-${VERSION}-macos-universal.tar.gz"
rm -f "$ZIP" "$TARBALL"
(cd "$STAGE" && zip -qry "$ZIP" "Knowledge Studio.app")
tar -czf "$TARBALL" -C "$CLI_STAGE" README.md ks

rm -rf "$STAGE"

echo "created:"
echo "  $ZIP"
echo "  $TARBALL"
