#!/bin/bash
# Compile normally, then isolate Pi from the user's HOME and provider variables.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="$PWD/target"
pi_bin="$(command -v pi)" || { echo "Pi 1.11.0이 필요합니다." >&2; exit 1; }
node_bin="$(command -v node)" || { echo "Node가 필요합니다." >&2; exit 1; }
mkdir -p "$CARGO_TARGET_DIR"
sandbox="$(mktemp -d "$CARGO_TARGET_DIR/check-pi.XXXXXX")"
trap 'rm -r "$sandbox"' EXIT
cargo test --locked --no-run --message-format=json > "$sandbox/compilation.jsonl"
test_bin="$(node -e '
const reports = require("node:fs").readFileSync(process.argv[1], "utf8").trim().split("\n").map(JSON.parse)
const build = reports.find(x => x.reason === "compiler-artifact" && x.target.name === "knowledge-studio" && x.profile.test && x.executable)
if (!build) process.exit(1)
process.stdout.write(build.executable)
' "$sandbox/compilation.jsonl")"
env -i HOME="$sandbox" TMPDIR="$sandbox" PI_OFFLINE=1 \
  PATH="$(dirname "$pi_bin"):$(dirname "$node_bin"):/usr/bin:/bin" \
  "$test_bin" pi::tests::empty_profile --ignored --exact
