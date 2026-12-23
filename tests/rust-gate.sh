#!/usr/bin/env bash
# why: verifies workspace formatting, strict clippy warnings, CLI build, and unit/integration tests
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> [rust-gate] cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> [rust-gate] cargo clippy --workspace --all-targets --locked --offline -- -D warnings"
cargo clippy --workspace --all-targets --locked --offline -- -D warnings

echo "==> [rust-gate] cargo build --locked --offline --bin helmroom"
cargo build --locked --offline --bin helmroom

echo "==> [rust-gate] cargo test --workspace --locked --offline"
# why: formal-gate runs the everystate TLA+ conform tests; skip only those three tests here so rust-gate stays fast and independent of everystate
cargo test --workspace --locked --offline -- --skip _live_trace_conforms_and_forged_
