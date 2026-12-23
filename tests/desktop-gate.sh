#!/usr/bin/env bash
# why: verifies Tauri desktop shell unit tests when desktop/ changes
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [ -f "$ROOT_DIR/desktop/src-tauri/Cargo.toml" ]; then
    echo "==> [desktop-gate] cargo test desktop/src-tauri"
    cargo test --manifest-path "$ROOT_DIR/desktop/src-tauri/Cargo.toml" --locked --offline
fi
