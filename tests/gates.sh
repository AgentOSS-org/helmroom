#!/usr/bin/env bash
# why: standalone contributor verification suite covering web console build, Rust fmt/clippy/tests, CLI budgets, deploy E2E, TTFV, and optional TLA+ formal checks
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "=== 1. Web console typecheck & production build ==="
bash "$ROOT_DIR/tests/web-gate.sh"

echo "=== 2. Rust formatting, clippy, supply-chain & tests ==="
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
if command -v cargo-deny >/dev/null 2>&1; then
  cargo deny --all-features check advisories licenses bans sources
elif [ "${REQUIRE_CARGO_DENY:-0}" = "1" ]; then
  echo "error: cargo-deny is missing (fail closed)" >&2
  exit 1
fi
cargo test --workspace --locked

echo "=== 3. Release CLI footprint, deploy E2E & TTFV ==="
bash "$ROOT_DIR/tests/deploy-ttfv-gate.sh"

echo "=== 4. Formal verification (when everystate is installed or REQUIRE_GATE_DEPS=1) ==="
bash "$ROOT_DIR/tests/formal-gate.sh"

echo "ALL GATES PASSED"
