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
  --no-run-demo       Skip the post-install quickstart output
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

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${SLUG}.XXXXXX")"
cleanup() { rm -rf "$WORK_DIR"; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf '%s\n' "$ALLOWED_SIGNERS_CONTENT" > "${WORK_DIR}/allowed_signers"

if [ "$VERSION" = "latest" ]; then
  curl -fsSL --proto '=https' --tlsv1.2 "${BASE_URL}/releases.json" -o "${WORK_DIR}/releases.json"
  curl -fsSL --proto '=https' --tlsv1.2 "${BASE_URL}/releases.json.sig" -o "${WORK_DIR}/releases.json.sig"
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

printf 'Downloading %s (%s) from %s...\n' "$ARCHIVE" "$VERSION" "$BASE_URL"
curl -fsSL --proto '=https' --tlsv1.2 "${REL_URL}/SHA256SUMS" -o "${WORK_DIR}/SHA256SUMS"
curl -fsSL --proto '=https' --tlsv1.2 "${REL_URL}/SHA256SUMS.sig" -o "${WORK_DIR}/SHA256SUMS.sig"
curl -fsSL --proto '=https' --tlsv1.2 "${REL_URL}/${ARCHIVE}" -o "${WORK_DIR}/${ARCHIVE}"

ssh-keygen -Y verify \
  -f "${WORK_DIR}/allowed_signers" \
  -I "$SIGNER_IDENTITY" \
  -n "$SIGN_NAMESPACE" \
  -s "${WORK_DIR}/SHA256SUMS.sig" \
  < "${WORK_DIR}/SHA256SUMS" >/dev/null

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

mkdir -p "${WORK_DIR}/unpack" "$BIN_DIR"
tar -xzf "${WORK_DIR}/${ARCHIVE}" -C "${WORK_DIR}/unpack"

INSTALLED=0
for bin in $UNIX_BINS; do
  if [ -f "${WORK_DIR}/unpack/${bin}" ]; then
    install -m 0755 "${WORK_DIR}/unpack/${bin}" "${BIN_DIR}/${bin}.new"
    mv -f "${BIN_DIR}/${bin}.new" "${BIN_DIR}/${bin}"
    INSTALLED=$((INSTALLED + 1))
  fi
done
if [ "$INSTALLED" -eq 0 ] || [ ! -x "${BIN_DIR}/${SLUG}" ]; then
  printf 'error: primary binary %s missing from %s\n' "$SLUG" "$ARCHIVE" >&2
  exit 1
fi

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

printf 'Verified OpenSSH signature + SHA-256 and installed %s %s into %s\n' "$SLUG" "$VERSION" "$BIN_DIR"

OPEN_CMD="${SLUG} open"
DEMO_CMD="${SLUG} demo --once"
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *)
    OPEN_CMD="${BIN_DIR}/${SLUG} open"
    DEMO_CMD="${BIN_DIR}/${SLUG} demo --once"
    printf 'Add %s to your PATH:\n  export PATH="%s:$PATH"\n' "$BIN_DIR" "$BIN_DIR"
    ;;
esac

if [ "$RUN_DEMO" -eq 1 ]; then
  "${BIN_DIR}/${SLUG}" --version
  printf '\nOpen Helmroom:\n  %s\n\nOr try a 5-second demo:\n  %s\n' "$OPEN_CMD" "$DEMO_CMD"
fi
