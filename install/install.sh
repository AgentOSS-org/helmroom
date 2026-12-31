#!/bin/sh
# why: strict POSIX sh detached-signature-verified 1-line installer pulling from https://get.helmroom.dev
set -eu

SLUG="helmroom"
DOMAIN="helmroom.dev"
BASE_URL="https://get.helmroom.dev"
SIGNER_IDENTITY="release@agentoss.org"
SIGN_NAMESPACE="agentoss-release"
# why: pin primary YubiKey release public keys via agentoss-ops/release/sync-signers.sh so untrusted mirrors can never forge releases
ALLOWED_SIGNERS_CONTENT='release@agentoss.org namespaces="agentoss-release" ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBMrdSYLBZWaQgO4WOl00abt04bTMEe2we2Z8uOQH/rYv/XVSTiK42z2TlhLn3ZYpcekBecAFqTJuVkOJ5JvOvLU=
release@agentoss.org namespaces="agentoss-release" ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBPgbvJxlLB1rXyDaTJ2s2CBWQrOzMBv7tqCkdUP9Eo9whoEuFv6HIR+iTS2xruaj7oGCwD0fZz81Mxs/HSFnjiM='

VERSION="latest"
BIN_DIR="${HOME}/.local/bin"
UNINSTALL=0
PURGE_DATA=0
RUN_DEMO=1
UNIX_BINS="helmroom helmroomd"

usage() {
  cat <<EOF
Usage: install.sh [options]

Install ${SLUG} from https://get.${DOMAIN} with offline OpenSSH signature and SHA-256 verification.

Options:
  --version <vX.Y.Z>  Install a specific release tag (default: latest via signed releases.json)
  --bin-dir <dir>     Installation directory (default: \$HOME/.local/bin)
  --no-run-demo       Plain text only: do not start the guided setup
  --uninstall         Remove installed binaries and shell completions
  --purge-data        With --uninstall, also remove local config, state, and data dirs
  -h, --help          Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] && [ -n "$2" ] || { printf 'error: --version requires a non-empty value\n' >&2; exit 2; }
      VERSION="$2"
      shift 2
      ;;
    --bin-dir)
      [ "$#" -ge 2 ] && [ -n "$2" ] || { printf 'error: --bin-dir requires a non-empty value\n' >&2; exit 2; }
      BIN_DIR="$2"
      shift 2
      ;;
    --no-run-demo)
      RUN_DEMO=0
      shift
      ;;
    --uninstall)
      UNINSTALL=1
      shift
      ;;
    --purge-data)
      PURGE_DATA=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'error: unknown option: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [ "$UNINSTALL" -eq 1 ]; then
  for bin in $UNIX_BINS helmroom-desktop; do
    if [ -e "${BIN_DIR}/${bin}" ] || [ -L "${BIN_DIR}/${bin}" ]; then
      rm -f "${BIN_DIR}/${bin}"
      printf 'Removed %s/%s\n' "$BIN_DIR" "$bin"
    fi
  done
  if [ -e "${HOME}/.local/share/applications/${SLUG}.desktop" ] || [ -L "${HOME}/.local/share/applications/${SLUG}.desktop" ]; then
    rm -f "${HOME}/.local/share/applications/${SLUG}.desktop"
    printf 'Removed %s/.local/share/applications/%s.desktop\n' "$HOME" "$SLUG"
  fi
  rm -f "${HOME}/.local/share/bash-completion/completions/${SLUG}" \
        "${HOME}/.local/share/zsh/site-functions/_${SLUG}" \
        "${HOME}/.config/fish/completions/${SLUG}.fish" \
        "${HOME}/.config/systemd/user/${SLUG}d.service"
  if [ "$PURGE_DATA" -eq 1 ]; then
    cfg_root="${XDG_CONFIG_HOME:-${HOME}/.config}"
    state_root="${XDG_STATE_HOME:-${HOME}/.local/state}"
    data_root="${XDG_DATA_HOME:-${HOME}/.local/share}"
    rm -rf "${cfg_root}/${SLUG}" "${state_root}/${SLUG}" "${data_root}/org.agentoss.${SLUG}"
    printf 'Purged %s/%s, %s/%s, and %s/org.agentoss.%s\n' "$cfg_root" "$SLUG" "$state_root" "$SLUG" "$data_root" "$SLUG"
  else
    printf 'Preserved local config/state/data directories (pass --purge-data to remove them).\n'
  fi
  exit 0
fi

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    printf 'error: required command not found: %s\n' "$1" >&2
    exit 1
  fi
}

need_cmd curl
need_cmd tar
need_cmd ssh-keygen
need_cmd awk
need_cmd sed
need_cmd install

OS_RAW="$(uname -s)"
ARCH_RAW="$(uname -m)"
case "${OS_RAW}:${ARCH_RAW}" in
  Linux:x86_64|Linux:amd64)     TARGET="x86_64-unknown-linux-gnu" ;;
  Linux:aarch64|Linux:arm64)    TARGET="aarch64-unknown-linux-gnu" ;;
  Darwin:arm64|Darwin:aarch64)  TARGET="aarch64-apple-darwin" ;;
  Darwin:x86_64|Darwin:amd64)   TARGET="x86_64-apple-darwin" ;;
  *)
    printf 'error: unsupported platform %s/%s (see https://get.%s for all options)\n' "$OS_RAW" "$ARCH_RAW" "$DOMAIN" >&2
    exit 1
    ;;
esac

# why: a script, a CI job or a pipe gets the same plain text as always, and nothing there waits for a key
person_is_here() {
  [ "$RUN_DEMO" -eq 1 ] && [ -t 1 ] && [ -z "${CI:-}" ] && [ -z "${NO_COLOR:-}" ] || return 1
  case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}:${OS_RAW}" in
    *[Uu][Tt][Ff]8*|*[Uu][Tt][Ff]-8*|:Darwin) ;;
    *) return 1 ;;
  esac
  case "${TERM:-dumb}" in dumb|linux) return 1 ;; esac
  (: </dev/tty) 2>/dev/null
}
LOOK=0
if person_is_here; then LOOK=1; fi

HAD_ONE=0
if [ -e "${BIN_DIR}/${SLUG}" ]; then HAD_ONE=1; fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${SLUG}.XXXXXX")"
TTY_STATE=""
COUNTER=""
stop_counter() {
  [ -n "$COUNTER" ] || return 0
  rm -f "${WORK_DIR}/busy"
  wait "$COUNTER" 2>/dev/null || true
  COUNTER=""
  printf '\r\033[K'
}
READY=""
cleanup() {
  stop_counter
  for bin in $READY; do rm -f "${BIN_DIR}/${bin}.new"; done
  if [ "$LOOK" -eq 1 ]; then printf '\033[?25h'; fi
  [ -z "$TTY_STATE" ] || stty "$TTY_STATE" </dev/tty
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [ "$LOOK" -eq 1 ]; then
  TTY_STATE="$(stty -g </dev/tty 2>/dev/null)" || TTY_STATE=""
  [ -z "$TTY_STATE" ] || stty -echo </dev/tty
  printf '\033[?25l\n  \033[1;38;5;202m☸ %s\033[0m  \033[2m· signed install from get.%s\033[0m\n\n' "$SLUG" "$DOMAIN"
fi

# why: every file of one call shares one connection, which saves a slow link several trips
fetch() { curl -fsSL --fail-early --connect-timeout 10 --proto '=https' --tlsv1.2 "$@"; }

ticked() {
  [ "$LOOK" -eq 1 ] || return 0
  printf '\r\033[K  \033[32m✓\033[0m %-11s \033[2m%s\033[0m\n' "$1" "$2"
}

megabytes() { printf '%d.%d MB' "$(($1 / 1000000))" "$(($1 / 100000 % 10))"; }

count_megabytes() {
  while [ -e "${WORK_DIR}/busy" ]; do
    got="$(wc -c 2>/dev/null < "${WORK_DIR}/${ARCHIVE}" || echo 0)"
    printf '\r\033[K  \033[38;5;202m☸\033[0m downloading %s' "$(megabytes "$got")"
    sleep 0.1 2>/dev/null || sleep 1
  done
}

printf '%s\n' "$ALLOWED_SIGNERS_CONTENT" > "${WORK_DIR}/allowed_signers"

if [ "$VERSION" = "latest" ]; then
  fetch "${BASE_URL}/releases.json" -o "${WORK_DIR}/releases.json" \
    "${BASE_URL}/releases.json.sig" -o "${WORK_DIR}/releases.json.sig"
  ssh-keygen -Y verify \
    -f "${WORK_DIR}/allowed_signers" \
    -I "$SIGNER_IDENTITY" \
    -n "$SIGN_NAMESPACE" \
    -s "${WORK_DIR}/releases.json.sig" \
    < "${WORK_DIR}/releases.json" >/dev/null
  VERSION="$(sed -n 's/.*"latest"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "${WORK_DIR}/releases.json" | head -n 1)"
  if [ -z "$VERSION" ]; then
    printf 'error: signed releases.json did not specify latest version\n' >&2
    exit 1
  fi
fi
case "$VERSION" in
  v*) ;;
  *) VERSION="v${VERSION}" ;;
esac

ARCHIVE="${SLUG}-${TARGET}.tar.gz"
REL_URL="${BASE_URL}/${VERSION}"

# why: the same programs are 40 % smaller as xz, and a signed list says whether this release has them
if [ "$OS_RAW" = Darwin ] || command -v xz >/dev/null 2>&1; then
  if grep -Fq "\"${VERSION}/${SLUG}-${TARGET}.tar.xz\"" "${WORK_DIR}/releases.json" 2>/dev/null; then
    ARCHIVE="${SLUG}-${TARGET}.tar.xz"
  fi
fi

if [ "$LOOK" -eq 1 ]; then
  : > "${WORK_DIR}/busy"
  count_megabytes &
  COUNTER=$!
else
  printf 'Downloading %s (%s) from %s...\n' "$ARCHIVE" "$VERSION" "$BASE_URL"
fi
fetch "${REL_URL}/SHA256SUMS" -o "${WORK_DIR}/SHA256SUMS" \
  "${REL_URL}/SHA256SUMS.sig" -o "${WORK_DIR}/SHA256SUMS.sig" \
  "${REL_URL}/${ARCHIVE}" -o "${WORK_DIR}/${ARCHIVE}"
stop_counter
archive_bytes="$(wc -c < "${WORK_DIR}/${ARCHIVE}")"
ticked "downloaded" "$(megabytes "$archive_bytes"), ${SLUG} ${VERSION#v}"

ssh-keygen -Y verify \
  -f "${WORK_DIR}/allowed_signers" \
  -I "$SIGNER_IDENTITY" \
  -n "$SIGN_NAMESPACE" \
  -s "${WORK_DIR}/SHA256SUMS.sig" \
  < "${WORK_DIR}/SHA256SUMS" >/dev/null
ticked "signature" "signed by ${SIGNER_IDENTITY}"

EXPECTED_SHA="$(awk -v f="$ARCHIVE" '$2 == f || $2 == ("*" f) { print $1; exit }' "${WORK_DIR}/SHA256SUMS")"
if [ -z "$EXPECTED_SHA" ]; then
  printf 'error: %s not listed in signed SHA256SUMS\n' "$ARCHIVE" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_SHA="$(sha256sum "${WORK_DIR}/${ARCHIVE}" | awk '{ print $1 }')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA="$(shasum -a 256 "${WORK_DIR}/${ARCHIVE}" | awk '{ print $1 }')"
else
  printf 'error: neither sha256sum nor shasum found\n' >&2
  exit 1
fi

if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
  printf 'error: SHA-256 mismatch for %s (expected %s, got %s)\n' "$ARCHIVE" "$EXPECTED_SHA" "$ACTUAL_SHA" >&2
  exit 1
fi

ticked "checksum" "matches the signed list"

mkdir -p "${WORK_DIR}/unpack" "$BIN_DIR"
case "$ARCHIVE" in
  *.xz) tar -xJf "${WORK_DIR}/${ARCHIVE}" -C "${WORK_DIR}/unpack" ;;
  *) tar -xzf "${WORK_DIR}/${ARCHIVE}" -C "${WORK_DIR}/unpack" ;;
esac

if [ ! -f "${WORK_DIR}/unpack/${SLUG}" ]; then
  printf 'error: primary binary %s missing from %s\n' "$SLUG" "$ARCHIVE" >&2
  exit 1
fi
READY=""
for bin in $UNIX_BINS; do
  [ -f "${WORK_DIR}/unpack/${bin}" ] || continue
  install -m 0755 "${WORK_DIR}/unpack/${bin}" "${BIN_DIR}/${bin}.new"
  READY="${READY} ${bin}"
  # why: programs that cannot run on this computer must not replace ones that do
  if ! "${BIN_DIR}/${bin}.new" --version </dev/null >/dev/null; then
    printf 'error: %s %s does not run on this computer, so nothing was installed\n' "$bin" "$VERSION" >&2
    exit 1
  fi
done
for bin in $READY; do
  mv -f "${BIN_DIR}/${bin}.new" "${BIN_DIR}/${bin}"
done
READY=""

if [ -f "${WORK_DIR}/unpack/helmroom-desktop" ]; then
  install -m 0755 "${WORK_DIR}/unpack/helmroom-desktop" "${BIN_DIR}/helmroom-desktop.new"
  mv -f "${BIN_DIR}/helmroom-desktop.new" "${BIN_DIR}/helmroom-desktop"
fi

if [ "$OS_RAW" = "Linux" ] && [ -x "${BIN_DIR}/helmroom-desktop" ]; then
  APP_DIR="${HOME}/.local/share/applications"
  mkdir -p "$APP_DIR"
  cat > "${APP_DIR}/${SLUG}.desktop.new" <<EOF
[Desktop Entry]
Type=Application
Name=Helmroom
Comment=Local multi-agent command room
Exec=${BIN_DIR}/helmroom-desktop
Terminal=false
Categories=Development;Utility;
StartupWMClass=helmroom-desktop
EOF
  mv -f "${APP_DIR}/${SLUG}.desktop.new" "${APP_DIR}/${SLUG}.desktop"
fi

case "$BIN_DIR" in
  "$HOME"/*) SHOWN_DIR="~/${BIN_DIR#"$HOME"/}" ;;
  *) SHOWN_DIR="$BIN_DIR" ;;
esac
# why: until the folder is on PATH, a command only runs when it is written with its folder
RUN="$SLUG"
PATH_HELP=""
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *)
    RUN="${BIN_DIR}/${SLUG}"
    PATH_HELP="$(printf 'Add %s to your PATH:\n  export PATH="%s:$PATH"' "$BIN_DIR" "$BIN_DIR")"
    ;;
esac

# why: --version can install a release from before the guided setup, which has none to offer
HAS_SETUP=0
if "${BIN_DIR}/${SLUG}" setup --installed-version "${VERSION#v}" --help </dev/null >/dev/null 2>&1; then HAS_SETUP=1; fi

# why: an update replaces the files, but a Helmroom that runs on this computer stays the old version until it restarts
say_restart() {
  is_running=0
  state="$("${BIN_DIR}/${SLUG}" status --json </dev/null 2>/dev/null)" || is_running=$?
  state="$(printf '%s' "$state" | tr -d ' \n')"
  case "${is_running}:${state}" in
    0:*"\"daemon_version\":\"${VERSION#v}\""*) printf 'Open Helmroom:\n  %s open\n' "$RUN" ;;
    0:*'//127.0.0.1'* | 0:*'//localhost'* | 0:*'//[::1]'*)
      printf 'Helmroom still runs the old version. Restart it with:\n  %s restart\n' "$RUN" ;;
    [01]:*) printf 'Open Helmroom:\n  %s open\n' "$RUN" ;;
    *) printf 'If Helmroom is running, restart it with:\n  %s restart\n' "$RUN" ;;
  esac
}

if [ "$LOOK" -eq 1 ]; then
  if [ "$HAD_ONE" -eq 1 ]; then
    ticked "updated" "to ${VERSION#v} in ${SHOWN_DIR}"
  else
    ticked "installed" "helmroom and helmroomd in ${SHOWN_DIR}"
  fi
  # why: exec leaves no shell behind that could clean up, so the terminal is given back and the download removed before it
  cleanup
  trap - EXIT INT TERM
  LOOK=0
  if [ "$HAD_ONE" -eq 0 ] && [ "$HAS_SETUP" -eq 1 ]; then
    set -- setup --installed-version "${VERSION#v}"
    [ -z "$PATH_HELP" ] || set -- "$@" --path-hint "$BIN_DIR"
    exec "${BIN_DIR}/${SLUG}" "$@" </dev/tty
  fi
  printf '\n'
else
  printf 'Verified OpenSSH signature + SHA-256 and installed %s %s into %s\n' "$SLUG" "$VERSION" "$BIN_DIR"
fi

[ -z "$PATH_HELP" ] || printf '%s\n' "$PATH_HELP"
if [ "$HAD_ONE" -eq 1 ]; then
  say_restart
elif [ "$HAS_SETUP" -eq 1 ]; then
  printf 'Set up Helmroom:\n  %s setup\nThen open it:\n  %s open\n' "$RUN" "$RUN"
else
  printf 'Open Helmroom:\n  %s open\nOr try a 5-second demo:\n  %s demo --once\n' "$RUN" "$RUN"
fi
