#!/usr/bin/env bash
# why: hardened daemon deployer with exclusive port probing, immutable release staging, flock serialization, and health-gated cutover/rollback
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HOST="127.0.0.1"
PORT="7710"
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/helmroom"
ACTION="deploy"

validate_port() {
  local raw="${1:-}"
  if ! [[ "$raw" =~ ^[0-9]+$ ]] || [ "$raw" -lt 1 ] || [ "$raw" -gt 65535 ]; then
    echo "error: invalid --port '$raw' (must be 1..65535)" >&2
    exit 2
  fi
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --port)
      [ "$#" -ge 2 ] || { echo "error: --port requires a value" >&2; exit 2; }
      validate_port "$2"
      PORT="$2"
      shift 2
      ;;
    --listen)
      [ "$#" -ge 2 ] || { echo "error: --listen requires host:port" >&2; exit 2; }
      HOST="${2%:*}"
      PORT="${2##*:}"
      validate_port "$PORT"
      shift 2
      ;;
    --state-dir)
      [ "$#" -ge 2 ] || { echo "error: --state-dir requires a path" >&2; exit 2; }
      STATE_DIR="$2"
      shift 2
      ;;
    --dry-run) ACTION="dry-run"; shift ;;
    --check) ACTION="check"; shift ;;
    --rollback) ACTION="rollback"; shift ;;
    --stop) ACTION="stop"; shift ;;
    -h|--help)
      printf 'Usage: %s [--port N] [--listen HOST:PORT] [--state-dir DIR] [--dry-run|--check|--rollback|--stop]\n' "$0"
      exit 0
      ;;
    *)
      echo "error: unknown flag '$1'" >&2
      exit 2
      ;;
  esac
done

PID_FILE="$STATE_DIR/helmroomd.pid"
DATA_DIR="$STATE_DIR/data"
RELEASES_DIR="$STATE_DIR/releases"
CURRENT_LINK="$STATE_DIR/current"
PREV_LINK="$STATE_DIR/previous"
LOCK_FILE="$STATE_DIR/deploy.lock"

probe_port_free() {
  python3 - "$HOST" "$PORT" <<'PY'
import socket, sys
host, port = sys.argv[1], int(sys.argv[2])
fam = socket.AF_INET6 if ":" in host else socket.AF_INET
s = socket.socket(fam, socket.SOCK_STREAM)
try:
    s.bind((host, port))
except OSError:
    sys.exit(2)
finally:
    s.close()
PY
}

is_own_running() {
  if [ -f "$PID_FILE" ]; then
    local pid
    pid="$(cat "$PID_FILE" 2>/dev/null || true)"
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      return 0
    fi
  fi
  return 1
}

stop_own() {
  if is_own_running; then
    local pid
    pid="$(cat "$PID_FILE")"
    kill -TERM "$pid" 2>/dev/null || true
    for _ in $(seq 1 20); do
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.1
    done
    kill -KILL "$pid" 2>/dev/null || true
  fi
  rm -f "$PID_FILE"
}

wait_healthy() {
  local url="http://${HOST}:${PORT}/healthz"
  for _ in $(seq 1 40); do
    if python3 -c "import urllib.request, sys; urllib.request.urlopen(sys.argv[1], timeout=1)" "$url" 2>/dev/null; then
      return 0
    fi
    sleep 0.1
  done
  return 1
}

if [ "$ACTION" = "dry-run" ]; then
  printf 'dry-run: listen=%s:%s state_dir=%s data_dir=%s\n' "$HOST" "$PORT" "$STATE_DIR" "$DATA_DIR"
  exit 0
fi

if [ "$ACTION" = "check" ]; then
  if wait_healthy; then
    echo "ok: helmroomd healthy on http://${HOST}:${PORT}"
    exit 0
  fi
  echo "error: helmroomd not healthy on http://${HOST}:${PORT}" >&2
  exit 1
fi

mkdir -p "$STATE_DIR" "$DATA_DIR" "$RELEASES_DIR"
chmod 700 "$STATE_DIR" "$DATA_DIR"

exec 9>"$LOCK_FILE"
flock -x 9

if [ "$ACTION" = "stop" ]; then
  stop_own
  echo "stopped helmroomd"
  exit 0
fi

if [ "$ACTION" = "rollback" ]; then
  if [ ! -L "$PREV_LINK" ] || [ ! -d "$(readlink -f "$PREV_LINK")" ]; then
    echo "error: no previous staged release available for rollback" >&2
    exit 1
  fi
  stop_own
  PREV_DIR="$(readlink -f "$PREV_LINK")"
  ln -sfn "$PREV_DIR" "$CURRENT_LINK"
  nohup "$CURRENT_LINK/helmroomd" serve --listen "${HOST}:${PORT}" --data-dir "$DATA_DIR" --assets-dir "$CURRENT_LINK/web" >"$STATE_DIR/helmroomd.log" 2>&1 </dev/null 9>&- &
  echo "$!" >"$PID_FILE"
  if ! wait_healthy; then
    stop_own
    echo "error: rollback binary failed /healthz" >&2
    exit 1
  fi
  echo "rolled back helmroomd to $PREV_DIR on http://${HOST}:${PORT}"
  echo "note: if rolling back a schema migration, restore with: helmroomd restore --data-dir $DATA_DIR $DATA_DIR/helmroom.db.pre-v<target>.bak"
  exit 0
fi

if ! is_own_running; then
  if ! probe_port_free; then
    echo "error: foreign listener already occupies ${HOST}:${PORT}" >&2
    exit 2
  fi
fi

TARGET_ROOT="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
BIN_SRC="$TARGET_ROOT/release/helmroomd"
if [ ! -x "$BIN_SRC" ]; then
  (cd "$ROOT_DIR" && cargo build --release --locked --offline --bin helmroomd)
fi
if [ ! -x "$BIN_SRC" ]; then
  echo "error: missing built helmroomd at $BIN_SRC" >&2
  exit 1
fi

BIN_SHA="$(sha256sum "$BIN_SRC" | awk '{print $1}')"
FINGERPRINT="$(printf '%s|%s:%s|%s' "$BIN_SHA" "$HOST" "$PORT" "$DATA_DIR" | sha256sum | awk '{print substr($1,1,16)}')"
STAGE_DIR="$RELEASES_DIR/$FINGERPRINT"
mkdir -p "$STAGE_DIR/web"
cp "$BIN_SRC" "$STAGE_DIR/helmroomd.tmp"
chmod 755 "$STAGE_DIR/helmroomd.tmp"
STAGED_SHA="$(sha256sum "$STAGE_DIR/helmroomd.tmp" | awk '{print $1}')"
if [ "$STAGED_SHA" != "$BIN_SHA" ]; then
  echo "error: staged binary SHA-256 verification failed" >&2
  exit 1
fi
mv "$STAGE_DIR/helmroomd.tmp" "$STAGE_DIR/helmroomd"
if [ -d "$ROOT_DIR/web/dist" ]; then
  cp -R "$ROOT_DIR/web/dist/." "$STAGE_DIR/web/"
fi

OLD_TARGET=""
if [ -L "$CURRENT_LINK" ]; then
  OLD_TARGET="$(readlink -f "$CURRENT_LINK" || true)"
fi

stop_own
nohup "$STAGE_DIR/helmroomd" serve --listen "${HOST}:${PORT}" --data-dir "$DATA_DIR" --assets-dir "$STAGE_DIR/web" >"$STATE_DIR/helmroomd.log" 2>&1 </dev/null 9>&- &
echo "$!" >"$PID_FILE"

if ! wait_healthy; then
  stop_own
  if [ -n "$OLD_TARGET" ] && [ -x "$OLD_TARGET/helmroomd" ]; then
    nohup "$OLD_TARGET/helmroomd" serve --listen "${HOST}:${PORT}" --data-dir "$DATA_DIR" --assets-dir "$OLD_TARGET/web" >"$STATE_DIR/helmroomd.log" 2>&1 </dev/null 9>&- &
    echo "$!" >"$PID_FILE"
  fi
  echo "error: new helmroomd release failed /healthz and was rolled back" >&2
  exit 1
fi

if [ -n "$OLD_TARGET" ] && [ "$OLD_TARGET" != "$STAGE_DIR" ]; then
  ln -sfn "$OLD_TARGET" "$PREV_LINK"
fi
ln -sfn "$STAGE_DIR" "$CURRENT_LINK"
printf 'deployed helmroomd (%s) on http://%s:%s\n' "$FINGERPRINT" "$HOST" "$PORT"
