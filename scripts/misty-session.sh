#!/usr/bin/env bash
# Misty を実行用closure (devShells.runtime) で起動する。TTY と Ly の両方で使う。
#
#   ./scripts/misty-session.sh
#   MISTY_BIN=/path/to/misty-compositor ./scripts/misty-session.sh
#
# バイナリは既定で target/release/misty-compositor。DRMバックエンドを明示する。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
BIN="${MISTY_BIN:-$ROOT/target/release/misty-compositor}"
if [ ! -x "$BIN" ]; then
    echo "misty-session: not executable: $BIN" >&2
    echo "build it with: nix develop --command cargo build --release --features drm" >&2
    exit 1
fi
NIX_BIN="${NIX_BIN:-$(command -v nix || echo /run/current-system/sw/bin/nix)}"
export MISTY_BACKEND="${MISTY_BACKEND:-drm}"
exec "$NIX_BIN" develop .#runtime --command "$BIN" "$@"
