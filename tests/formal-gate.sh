#!/usr/bin/env bash
# why: runs TLA+ model checks, negative controls, and live Rust trace conformance with everystate
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if ! command -v everystate >/dev/null 2>&1; then
    if [[ "${REQUIRE_GATE_DEPS:-0}" == "1" ]]; then
        echo "error: everystate is required for formal verification (fail closed)" >&2
        exit 1
    fi
    echo "SKIP: everystate not installed locally (set REQUIRE_GATE_DEPS=1 to hard-fail)"
    exit 0
fi

bash "$ROOT_DIR/tests/formal.sh"
