#!/bin/bash
# Make a local, ad-hoc signed app. No installation or Apple account is needed.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Darwin ]]; then
  echo "이 스크립트는 macOS에서 실행하세요." >&2
  exit 1
fi

export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked
out="$CARGO_TARGET_DIR/macos"
app="$out/Knowledge Studio.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
work="$(mktemp -d "$CARGO_TARGET_DIR/icon.XXXXXX")"
trap 'rm -r "$work"' EXIT
setdir="$work/AppIcon.iconset"
mkdir "$setdir"
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    pixels=$((size * scale))
    suffix=""
    if [[ "$scale" == 2 ]]; then suffix="@2x"; fi
    sips -s format png -z "$pixels" "$pixels" assets/app-icon.svg \
      --out "$setdir/icon_${size}x${size}${suffix}.png" >/dev/null
  done
done
iconutil -c icns "$setdir" -o "$contents/Resources/AppIcon.icns"
install -m 755 "$CARGO_TARGET_DIR/release/knowledge-studio" "$contents/MacOS/knowledge-studio"
version="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>io.github.developjik.knowledge-studio</string>
  <key>CFBundleDisplayName</key><string>Knowledge Studio</string>
  <key>CFBundleName</key><string>Knowledge Studio</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleExecutable</key><string>knowledge-studio</string>
  <key>CFBundleIconFile</key><string>AppIcon.icns</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>CFBundleDevelopmentRegion</key><string>ko</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"
printf '실행  open "%s"\n' "$app"
