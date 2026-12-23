#!/usr/bin/env bash
# why: reproducible local benchmark backing every CLI size, cold-start, and demo TTFV claim
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build --release --locked --offline --bin helmroom --bin helmroomd
TARGET_ROOT="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
CLI_BIN="$TARGET_ROOT/release/helmroom"
DAEMON_BIN="$TARGET_ROOT/release/helmroomd"

TMP_STRIP="$(mktemp)"
trap 'rm -f "$TMP_STRIP"' EXIT
cp "$CLI_BIN" "$TMP_STRIP"
if command -v strip >/dev/null 2>&1; then
  strip "$TMP_STRIP"
fi
CLI_BYTES="$(wc -c < "$TMP_STRIP" | tr -d '[:space:]')"
DAEMON_BYTES="$(wc -c < "$DAEMON_BIN" | tr -d '[:space:]')"

python3 - "$CLI_BIN" "$CLI_BYTES" "$DAEMON_BYTES" <<'PY'
import subprocess, sys, time

cli_bin, cli_bytes, daemon_bytes = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
subprocess.run([cli_bin, "--help"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
samples = []
for _ in range(9):
    t0 = time.perf_counter()
    subprocess.run([cli_bin, "--help"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    samples.append((time.perf_counter() - t0) * 1000.0)
median_ms = sorted(samples)[len(samples) // 2]

t_demo = time.perf_counter()
subprocess.run([cli_bin, "demo", "--port", "17719", "--once"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
demo_ms = (time.perf_counter() - t_demo) * 1000.0

print(f"helmroom_cli_stripped_bytes={cli_bytes} ({cli_bytes / (1024*1024):.2f} MiB)")
print(f"helmroomd_release_bytes={daemon_bytes} ({daemon_bytes / (1024*1024):.2f} MiB)")
print(f"helmroom_help_median_ms={median_ms:.2f}")
print(f"helmroom_demo_ttfv_ms={demo_ms:.1f}")
PY
