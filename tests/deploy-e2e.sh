#!/usr/bin/env bash
# why: verifies deploy-app.sh port validation, foreign port refusal (exit 2), immutable staging, /healthz check, and clean stop
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build --release --locked --bin helmroomd

TMP_STATE="$(mktemp -d)"
FOREIGN_PID=""
cleanup() {
  ./deploy-app.sh --state-dir "$TMP_STATE/app" --stop >/dev/null 2>&1 || true
  if [ -n "$FOREIGN_PID" ]; then
    kill "$FOREIGN_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_STATE"
}
trap cleanup EXIT

for bad_port in 0 70000 abc; do
  if ./deploy-app.sh --port "$bad_port" --dry-run >/dev/null 2>&1; then
    echo "error: deploy-app.sh accepted invalid port $bad_port" >&2
    exit 1
  fi
done

APP_PORT=17712
python3 -c "import socket, time; s=socket.socket(); s.bind(('127.0.0.1', 17712)); s.listen(1); time.sleep(15)" &
FOREIGN_PID=$!
sleep 0.2

rc=0
./deploy-app.sh --port "$APP_PORT" --state-dir "$TMP_STATE/app" >/dev/null 2>&1 || rc=$?
if [ "$rc" -ne 2 ]; then
  echo "error: deploy-app.sh must exit 2 on occupied foreign port (got $rc)" >&2
  exit 1
fi
kill "$FOREIGN_PID" 2>/dev/null || true
FOREIGN_PID=""
sleep 0.1

./deploy-app.sh --port "$APP_PORT" --state-dir "$TMP_STATE/app"
./deploy-app.sh --port "$APP_PORT" --state-dir "$TMP_STATE/app" --check
./deploy-app.sh --port "$APP_PORT" --state-dir "$TMP_STATE/app" --stop

echo "DEPLOY E2E PASSED"
