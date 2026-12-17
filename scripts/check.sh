#!/usr/bin/env bash
# ローカル検証の一括実行。CIと同じ順序で fmt/clippy/test/e2e を回す。
# e2e はWaylandセッション (またはheadless weston) の中で実行すること。
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo clippy --all-targets --locked --features drm -- -D warnings
cargo build --locked --features drm
bash scripts/bisect.sh --self-test
cargo test --locked
if [ "${CHECK_E2E:-1}" != "0" ]; then
    ./tests/e2e.sh
fi
