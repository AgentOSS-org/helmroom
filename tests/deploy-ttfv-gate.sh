#!/usr/bin/env bash
# why: enforces release CLI footprint and cold-start budgets plus deploy E2E and TTFV checks
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build --release --locked --offline --bin helmroom
TARGET_ROOT="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
    CLI_BIN="$TARGET_ROOT/$CARGO_BUILD_TARGET/release/helmroom"
else
    CLI_BIN="$TARGET_ROOT/release/helmroom"
fi
if [ ! -x "$CLI_BIN" ]; then
    echo "error: release CLI binary missing at $CLI_BIN (fail closed)" >&2
    exit 1
fi

TMP_STRIP="$(mktemp)"
trap 'rm -f "$TMP_STRIP"' EXIT
cp "$CLI_BIN" "$TMP_STRIP"
if command -v strip >/dev/null 2>&1; then
    strip "$TMP_STRIP"
fi
CLI_BYTES="$(wc -c < "$TMP_STRIP" | tr -d '[:space:]')"
if [ "$CLI_BYTES" -gt 10485760 ]; then
    echo "error: stripped CLI binary exceeds 10 MB budget ($CLI_BYTES bytes)" >&2
    exit 1
fi
echo "Stripped CLI size: $CLI_BYTES bytes"

python3 - "$CLI_BIN" <<'PY'
import subprocess, sys, time
bin_path = sys.argv[1]
subprocess.run([bin_path, "--help"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
samples = []
for _ in range(5):
    t0 = time.perf_counter()
    subprocess.run([bin_path, "--help"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    samples.append((time.perf_counter() - t0) * 1000.0)
median_ms = sorted(samples)[len(samples) // 2]
if median_ms > 25.0:
    print(f"error: CLI --help median cold-start {median_ms:.1f}ms exceeds 25ms budget", file=sys.stderr)
    sys.exit(1)
print(f"CLI --help median cold-start: {median_ms:.1f}ms")
PY

bash "$ROOT_DIR/tests/deploy-e2e.sh"
bash "$ROOT_DIR/tests/ttfv-check.sh"
