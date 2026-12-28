#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "Usage: bash fuzz/run.sh <target> [seconds, 300 if left out] [libFuzzer options]"
    echo "Targets:" $(cd "$(dirname "$0")/fuzz_targets" && ls | sed 's/\.rs$//')
}

here="$(cd "$(dirname "$0")" && pwd)"
target="${1:-}"
seconds="${2:-300}"
if [ ! -f "$here/fuzz_targets/$target.rs" ]; then usage >&2; exit 2; fi
shift; [ "$#" -eq 0 ] || shift
command -v cargo-fuzz >/dev/null || { echo "Install it first: rustup toolchain install nightly && cargo +nightly install cargo-fuzz --locked" >&2; exit 2; }

# why: the shim target writes a small file for every input, and in memory that takes no wear and little time
tmp="$(mktemp -d "$([ -w /dev/shm ] && echo /dev/shm || echo "${TMPDIR:-/tmp}")/helmroom-fuzz.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/files"

# why: the words come from the code under test, so a new key prefix, header or frame field is tried without a list to keep up
grep -hoE '"[$A-Za-z<%~./][A-Za-z0-9_$%~./:<>{}* -]{1,40}"' \
    "$here"/../crates/helmroom-core/src/{security,schedules,skills,platform,pins}.rs "$here"/src/*.rs |
    grep -v '\\' | sort -u > "$tmp/words.dict"
# why: the largest numbers and letters of several bytes, which random changes hardly ever make
cat >> "$tmp/words.dict" <<'WORDS'
"9223372036854775807"
"18446744073709551615"
"4294967296"
"*/15"
"1-5"
"\x0d\x0a"
"\xc3\xa9"
"\xe2\x80\xa8"
"\xf0\x9f\x98\x80"
WORDS

corpus="$here/corpus/$target"
mkdir -p "$corpus"
cd "$here"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
# why: one input may take 5 seconds and 1 GB; ordinary ones take well under a millisecond, so more is a hang or a leak
TMPDIR="$tmp/files" cargo +nightly fuzz run --sanitizer none "$target" "$corpus" "seeds/$target" -- \
    -max_total_time="$seconds" -timeout=5 -rss_limit_mb=1024 -max_len=16384 -dict="$tmp/words.dict" \
    -print_final_stats=1 "$@"
