#!/usr/bin/env bash
# why: a suite runner sources this file with its own arguments and runs each check separately, while contributors invoke it directly.
if [[ "${BASH_SOURCE[0]}" != "$0" ]]; then
  GATES=(
    "fmt|bash tests/gates.sh fmt"
    "web|bash tests/gates.sh web"
    "clippy|bash tests/gates.sh clippy"
    "rust|bash tests/gates.sh rust"
    "desktop|bash tests/gates.sh desktop"
    "formal|REQUIRE_GATE_DEPS=1 bash tests/gates.sh formal"
    "deploy-ttfv|REQUIRE_GATE_DEPS=1 bash tests/gates.sh deploy-ttfv"
  )
  declare -A CARGO_GATE=([clippy]=- [rust]=- [desktop]=- [formal]=- [deploy-ttfv]=-)
  declare -A GATE_WEIGHT=([web]=2 [clippy]=2 [rust]=4 [desktop]=4 [formal]=2 [deploy-ttfv]=4)
  IMPACTED_RUNS=(fmt web clippy rust desktop formal deploy-ttfv)
  SMOKE_ALWAYS=(fmt)
  SMOKE_MAPPED=(web clippy rust desktop formal)
  SMOKE_COMPILE=(rust)
  gate_always() { add fmt; }
  gate_map() {
    case "$f" in
      web/*|tests/web-gate.sh) add web rust ;;
      desktop/*|tests/desktop-gate.sh) add desktop ;;
      specs/*|tests/formal*) add formal rust ;;
      *) add web clippy rust desktop formal deploy-ttfv ;;
    esac
  }
  return 0
fi

set -uo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR" || exit 2

# why: the checks before it built both release programs, and install.sh has to bring them over a slow link in less than 15 seconds
install_moment() {
  local tool
  for tool in python3 curl ssh-keygen openssl xz; do
    command -v "$tool" >/dev/null 2>&1 && continue
    if [[ "${REQUIRE_GATE_DEPS:-0}" == "1" ]]; then
      echo "error: $tool is missing, and the install check needs it (fail closed)" >&2
      return 1
    fi
    echo "SKIP: the install check needs $tool (set REQUIRE_GATE_DEPS=1 to hard-fail)"
    return 0
  done
  python3 -IB "$ROOT_DIR/tests/install-moment.py" --bins "${CARGO_TARGET_DIR:-$ROOT_DIR/target}/release"
}

run_check() {
  case "$1" in
    fmt)
      cargo fmt --all -- --check
      ;;
    web)
      bash "$ROOT_DIR/tests/web-gate.sh"
      ;;
    clippy)
      cargo clippy --workspace --all-targets --locked -- -D warnings
      if command -v cargo-deny >/dev/null 2>&1; then
        cargo deny --all-features check advisories licenses bans sources
      elif [[ "${REQUIRE_CARGO_DENY:-0}" == "1" ]]; then
        echo "error: cargo-deny is missing (fail closed)" >&2
        return 1
      fi
      ;;
    rust)
      cargo test --workspace --locked -- --skip _live_trace_conforms_and_forged_
      ;;
    desktop)
      if [[ -f "$ROOT_DIR/desktop/src-tauri/Cargo.toml" ]]; then
        cargo test --manifest-path "$ROOT_DIR/desktop/src-tauri/Cargo.toml" --locked
      fi
      ;;
    formal)
      bash "$ROOT_DIR/tests/formal-gate.sh"
      ;;
    deploy-ttfv)
      bash "$ROOT_DIR/tests/deploy-ttfv-gate.sh" && install_moment
      ;;
    *)
      return 2
      ;;
  esac
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  cat <<'EOF'
Usage: ./tests/gates.sh [check...]
Checks: fmt web clippy rust desktop formal deploy-ttfv (default: all of them)
Set REQUIRE_GATE_DEPS=1 to make a missing tool a failure instead of a skip.
EOF
  exit 0
fi

names=("$@")
[[ ${#names[@]} -gt 0 ]] || names=(fmt web clippy rust desktop formal deploy-ttfv)
for name in "${names[@]}"; do
  case "$name" in
    fmt|web|clippy|rust|desktop|formal|deploy-ttfv) ;;
    *)
      echo "unknown check: $name (fmt web clippy rust desktop formal deploy-ttfv)" >&2
      exit 2
      ;;
  esac
done

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
summary=()
failed=0
for name in "${names[@]}"; do
  echo "== $name =="
  if ! run_check "$name" 2>&1 | tee "$log"; then
    summary+=("FAIL  $name")
    failed=1
  elif grep -q '^SKIP:' "$log"; then
    summary+=("SKIP  $name ($(grep -m1 '^SKIP:' "$log"))")
  else
    summary+=("PASS  $name")
  fi
done
printf '%s\n' "" "${summary[@]}"
exit "$failed"
