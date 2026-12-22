#!/usr/bin/env bash
# RamShield User-level (non-root) installer.
# WARNING: Does NOT provide kernel-level XDP/eBPF blocking.
# Only userspace proxy. Run as non-root; config/state in ~/.local.
set -eu
REPO="grep999/ramshield"
VERSION="${VERSION:-}"
PREFIX="${PREFIX:-$HOME/.local}"
CONFIG_DIR="$HOME/.config/ramshield"
STATE_DIR="$HOME/.local/share/ramshield"
COSIGN_BIN="${COSIGN_BIN:-cosign}"
# Non-root install: unique 0700 dir under XDG_RUNTIME_DIR (or /tmp fallback).
# mktemp -d uses O_EXCL — no symlink-follow race. set -e aborts on failure.
LOG_DIR=$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/ramshield-user-install.XXXXXX")
LOG="$LOG_DIR/install.log"
log(){ printf '[ramshield-user-install] %s\n' "$*" | tee -a "$LOG"; }
# die(): write to stderr AND the log file directly (see install.sh).
die(){ printf '[ramshield-user-install] ERROR: %s\n' "$*" | tee -a "$LOG" >&2; exit 1; }
need(){ command -v "$1" >/dev/null 2>&1 || die "missing command: $1"; }

exec > >(tee -a "$LOG") 2>&1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) [[ $# -ge 2 ]] || die '--version requires a value'; VERSION="$2"; shift 2;;
    --prefix) [[ $# -ge 2 ]] || die '--prefix requires a value'; PREFIX="$2"; shift 2;;
    -h|--help) echo "$0 --version X.Y.Z [--prefix PATH]"; exit 0;;
    *) die "unknown argument: $1";;
  esac
done
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'VERSION=x.y.z is required; latest/unpinned installs are forbidden'
for c in curl tar sha256sum install od tr sed; do need "$c"; done
need "$COSIGN_BIN"
case "$(uname -m)" in
  x86_64|amd64) TARGET=x86_64-unknown-linux-gnu;;
  aarch64|arm64) TARGET=aarch64-unknown-linux-gnu;;
  *) die "unsupported architecture: $(uname -m)";;
esac
BASE="https://github.com/${REPO}/releases/download/v${VERSION}"
ART="ramshield-${VERSION}-${TARGET}.tar.gz"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
for suffix in '' .sha256 .sig .pem; do
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 "$BASE/${ART}${suffix}" -o "$TMP/${ART}${suffix}"
done
(cd "$TMP" && sha256sum -c "${ART}.sha256") || die 'artifact checksum verification failed'
"$COSIGN_BIN" verify-blob --signature "$TMP/${ART}.sig" --certificate "$TMP/${ART}.pem" --certificate-identity-regexp '^https://github.com/grep999/ramshield/.github/workflows/release.yml@refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$' --certificate-oidc-issuer https://token.actions.githubusercontent.com "$TMP/$ART" >/dev/null || die 'Sigstore artifact verification failed'
mkdir -p "$TMP/unpack"; tar -xzf "$TMP/$ART" -C "$TMP/unpack"
[[ -x "$TMP/unpack/ramshield" ]] || die 'invalid release archive'
[[ -x "$TMP/unpack/ramshield-cli" ]] || die 'release archive missing ramshield-cli'
"$TMP/unpack/ramshield" --version | grep -F "ramshield ${VERSION}" >/dev/null || die 'release binary version mismatch'
mkdir -p "$CONFIG_DIR"
chmod 0700 "$CONFIG_DIR"
if [[ ! -f "$CONFIG_DIR/config.toml" ]]; then
  # Config integrity: HTTPS transport only. The baseline config is a separate
  # release asset — it is NOT covered by the archive's checksum/Sigstore check,
  # so transport encryption is the only guarantee for this file.
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 "$BASE/config.baseline.toml" -o "$CONFIG_DIR/config.toml.partial"
  IPC_KEY="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
  [[ "$IPC_KEY" =~ ^[0-9a-f]{64}$ ]] || die 'failed to generate IPC authentication key'
  sed -i "s/k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/k1:$IPC_KEY/" "$CONFIG_DIR/config.toml.partial" \
    || die 'failed to substitute IPC key'
  # F-52: verify the dev credential was actually replaced (sed matching
  # nothing exits 0 and would ship the tracked key to a real deployment).
  grep -q "k1:$IPC_KEY" "$CONFIG_DIR/config.toml.partial" \
    || die 'IPC key substitution did not match the baseline credential'
  grep -q "k1:0123456789abcdef" "$CONFIG_DIR/config.toml.partial" \
    && die 'tracked development IPC credential still present after substitution'
  mv -f "$CONFIG_DIR/config.toml.partial" "$CONFIG_DIR/config.toml"
  # Persistent WAL directory for user installs: never /tmp or root-owned /var.
  sed -i "s|dir = \"/tmp/ramshield-wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
  sed -i "s|dir = \"/var/lib/ramshield/wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
elif grep -q 'dir = "/tmp/ramshield-wal"' "$CONFIG_DIR/config.toml" 2>/dev/null; then
  # Narrow migration: only rewrite the known legacy default path; preserve custom paths.
  # If the legacy directory still holds WAL segments, do not silently redirect recovery.
  if [[ -d /tmp/ramshield-wal ]] && [[ -n "$(ls -A /tmp/ramshield-wal 2>/dev/null)" ]]; then
    log "refusing legacy WAL path migration: /tmp/ramshield-wal contains unrecovered data; move data to ${STATE_DIR}/wal manually"
  else
    sed -i "s|dir = \"/tmp/ramshield-wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
    log "migrated legacy WAL directory to ${STATE_DIR}/wal"
  fi
fi
if [[ -f "$CONFIG_DIR/config.toml" ]]; then
  # Existing user config from the baseline carried the root-owned WAL path.
  if grep -q 'dir = "/var/lib/ramshield/wal"' "$CONFIG_DIR/config.toml" 2>/dev/null; then
    sed -i "s|dir = \"/var/lib/ramshield/wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
    log "migrated root-owned WAL directory to ${STATE_DIR}/wal"
  fi
  # Self-heal a config that still carries the tracked development credential.
  if grep -q 'k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef' "$CONFIG_DIR/config.toml" 2>/dev/null; then
    IPC_KEY="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
    [[ "$IPC_KEY" =~ ^[0-9a-f]{64}$ ]] || die 'failed to generate IPC authentication key'
    sed -i "s/k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/k1:$IPC_KEY/" "$CONFIG_DIR/config.toml" \
      || die 'failed to substitute IPC key'
    grep -q "k1:$IPC_KEY" "$CONFIG_DIR/config.toml" \
      || die 'IPC key substitution did not match the tracked baseline credential'
    log "rotated tracked development IPC credential in existing config"
  fi
fi
chmod 0600 "$CONFIG_DIR/config.toml"
# Create state dir (non-root)
mkdir -p "$STATE_DIR/wal" "$STATE_DIR/snapshots"
# Install binaries to $PREFIX/bin (user-local)
mkdir -p "$PREFIX/bin"
install -m 0755 "$TMP/unpack/ramshield" "$PREFIX/bin/ramshield"
install -m 0755 "$TMP/unpack/ramshield-cli" "$PREFIX/bin/ramshield-cli"
log "installed v${VERSION} to $PREFIX/bin (userspace proxy only; no XDP/eBPF, no systemd)"
log "config: $CONFIG_DIR/config.toml"
log "state:  $STATE_DIR"
log "LIMITATIONS (non-root):"
log "  - No kernel XDP/eBPF blocking (userspace proxy only)"
log "  - No systemd service auto-start"
log "  - Cannot bind XDP interfaces without CAP_NET_ADMIN"
log "  - Rate limited by userspace, not kernel LruHashMap"
log "  - Manual process management required"
# F-57: $0 is install-user.sh; a sudo re-run would install into /root's
# user paths, not the system install XDP requires. Point at the real one.
log "To use XDP/eBPF, install the system package as root: sudo scripts/install.sh --version ${VERSION}"
log "log file: $LOG"