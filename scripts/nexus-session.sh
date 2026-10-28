#!/usr/bin/env bash
# Nexus を実行用closure (devShells.runtime) で起動する。TTY と Ly の両方で使う。
#
#   ./scripts/nexus-session.sh
#   NEXUS_BIN=/path/to/nexus-compositor ./scripts/nexus-session.sh
#
# バイナリは既定で target/release/nexus-compositor。DRMバックエンドを明示する。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
BIN="${NEXUS_BIN:-$ROOT/target/release/nexus-compositor}"
if [ ! -x "$BIN" ]; then
    echo "nexus-session: not executable: $BIN" >&2
    echo "build it with: nix develop --command cargo build --release --features drm" >&2
    exit 1
fi
NIX_BIN="${NIX_BIN:-$(command -v nix || echo /run/current-system/sw/bin/nix)}"
export NEXUS_BACKEND="${NEXUS_BACKEND:-drm}"
exec "$NIX_BIN" develop .#runtime --command "$BIN" "$@"
