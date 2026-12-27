#!/bin/sh
# macOS용 배포판을 만든다.
# 산출물:
#   dist/Cairn-<version>-macos-universal.zip             (더블클릭 UI 앱)
#   dist/cairn-<version>-macos-universal.tar.gz          (CLI + README)
set -eu

REPO_DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$REPO_DIR"

VERSION=${VERSION:-0.6.0}
DIST="$REPO_DIR/dist"
STAGE="$DIST/stage"
APP="$STAGE/Cairn.app"
CLI_STAGE="$STAGE/cli"

rm -rf "$STAGE"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$CLI_STAGE"

if ! rustup target list --installed 2>/dev/null | grep -q '^x86_64-apple-darwin$'; then
  rustup target add x86_64-apple-darwin
fi
if ! rustup target list --installed 2>/dev/null | grep -q '^aarch64-apple-darwin$'; then
  rustup target add aarch64-apple-darwin
fi

cargo build --release --target aarch64-apple-darwin -p cairn-cli -p cairn-server
cargo build --release --target x86_64-apple-darwin -p cairn-cli -p cairn-server

lipo -create \
  "$REPO_DIR/target/aarch64-apple-darwin/release/cairn" \
  "$REPO_DIR/target/x86_64-apple-darwin/release/cairn" \
  -output "$STAGE/cairn"
lipo -create \
  "$REPO_DIR/target/aarch64-apple-darwin/release/cairnd" \
  "$REPO_DIR/target/x86_64-apple-darwin/release/cairnd" \
  -output "$STAGE/cairnd"
chmod +x "$STAGE/cairn" "$STAGE/cairnd"
file "$STAGE/cairn" "$STAGE/cairnd"

cp "$STAGE/cairnd" "$APP/Contents/Resources/cairnd"
cp "$REPO_DIR/README.md" "$APP/Contents/Resources/README.md"
cp "$STAGE/cairn" "$CLI_STAGE/cairn"
cp "$STAGE/cairnd" "$CLI_STAGE/cairnd"
cp "$REPO_DIR/README.md" "$CLI_STAGE/README.md"
chmod +x "$APP/Contents/Resources/cairnd" "$CLI_STAGE/cairn" "$CLI_STAGE/cairnd"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Cairn</string>
  <key>CFBundleDisplayName</key><string>Cairn</string>
  <key>CFBundleIdentifier</key><string>studio.cairn.app</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleExecutable</key><string>Cairn</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

cat > "$APP/Contents/MacOS/Cairn" <<'EOF'
#!/bin/sh
set -eu

RESOURCES=$(CDPATH= cd -- "$(dirname -- "$0")/../Resources" && pwd)
BIN="$RESOURCES/cairnd"
export PATH="/opt/homebrew/bin:/usr/local/bin:${HOME}/.local/bin:${PATH:-/usr/bin:/bin:/usr/sbin:/sbin}"

VAULT=${CAIRN_VAULT:-"${HOME}/Documents/Cairn Vault"}
if [ ! -f "${VAULT}/vault.toml" ]; then
  "${BIN}" --vault "${VAULT}" --init-only >/dev/null
fi

exec "${BIN}" --vault "${VAULT}" "$@"
EOF
chmod +x "$APP/Contents/MacOS/Cairn"

if [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
  echo "signing Cairn.app with ${APPLE_SIGNING_IDENTITY}"
  codesign --force --deep --options runtime --sign "${APPLE_SIGNING_IDENTITY}" "$APP"
else
  codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
fi

ZIP="$DIST/Cairn-${VERSION}-macos-universal.zip"
TARBALL="$DIST/cairn-${VERSION}-macos-universal.tar.gz"
rm -f "$ZIP" "$TARBALL"
(cd "$STAGE" && zip -qry "$ZIP" "Cairn.app")
tar -czf "$TARBALL" -C "$CLI_STAGE" README.md cairn cairnd

if [ -n "${APPLE_NOTARIZE:-}" ] && [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
  : "${APPLE_ID:?APPLE_ID is required for notarization}"
  : "${APPLE_TEAM_ID:?APPLE_TEAM_ID is required for notarization}"
  : "${APPLE_APP_PASSWORD:?APPLE_APP_PASSWORD is required for notarization}"
  xcrun notarytool submit "$ZIP" \
    --apple-id "$APPLE_ID" \
    --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_PASSWORD" \
    --wait
  xcrun stapler staple "$APP"
  rm -f "$ZIP"
  (cd "$STAGE" && zip -qry "$ZIP" "Cairn.app")
fi

rm -rf "$STAGE"

echo "created:"
echo "  $ZIP"
echo "  $TARBALL"
