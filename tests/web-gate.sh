#!/usr/bin/env bash
# why: verifies web/ TypeScript types and Vite production bundle before Rust embeds web/dist
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if ! command -v node >/dev/null 2>&1 || ! command -v npm >/dev/null 2>&1; then
    if [[ "${REQUIRE_GATE_DEPS:-0}" == "1" ]]; then
        echo "error: node/npm missing (fail closed)" >&2
        exit 1
    fi
    echo "SKIP: node/npm not available locally"
    exit 0
fi

if [ ! -d "$ROOT_DIR/web/node_modules" ] && [ -f "$ROOT_DIR/web/package-lock.json" ]; then
    (cd "$ROOT_DIR/web" && (npm ci --offline --prefer-offline --no-audit --no-fund 2>/dev/null || npm ci --no-audit --no-fund))
fi
(cd "$ROOT_DIR/web" && npx --no-install tsc --noEmit && npm test && npm run build)
