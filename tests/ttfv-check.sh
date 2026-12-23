#!/usr/bin/env bash
# why: verifies <15s offline cold-start TTFV against compiled release binaries including demo mission output and clean CLI piping
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build --release --locked --offline --bin helmroom --bin helmroomd
TARGET_ROOT="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
CLI_BIN="$TARGET_ROOT/release/helmroom"

TMP_HOME="$(mktemp -d)"
trap 'rm -rf "$TMP_HOME"' EXIT

python3 - "$CLI_BIN" "$TMP_HOME" <<'PY'
import json, os, subprocess, sys, time

cli_bin, tmp_home = sys.argv[1], sys.argv[2]
env = dict(os.environ)
env["HOME"] = tmp_home
env["XDG_CONFIG_HOME"] = os.path.join(tmp_home, "cfg")

t0 = time.perf_counter()
proc = subprocess.run(
    [cli_bin, "--json", "demo", "--port", "17718", "--once"],
    capture_output=True,
    text=True,
    env=env,
    check=True,
)
elapsed = time.perf_counter() - t0
if elapsed >= 15.0:
    print(f"error: TTFV exceeded 15s budget ({elapsed:.2f}s)", file=sys.stderr)
    sys.exit(1)

data = json.loads(proc.stdout)
assert len(data["missions"]) >= 2, "demo must seed missions"
assert len(data["workers"]) >= 3, "demo must seed 3 workers"
assert len(data["inbox_open"]) >= 1, "demo must seed open inbox item"

cfg_proc = subprocess.run([cli_bin, "--json", "config", "show"], capture_output=True, text=True, env=env, check=True)
cfg = json.loads(cfg_proc.stdout)
assert cfg["feedback_enabled"] is False, "feedback must default OFF"

print(f"TTFV PASSED in {elapsed:.2f}s (missions={len(data['missions'])}, workers={len(data['workers'])}, inbox={len(data['inbox_open'])})")
PY
