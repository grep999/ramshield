#!/usr/bin/env bash
# Canonical enterprise Linux installer. Explicit VERSION is mandatory.
set -eu
umask 027
REPO="grep999/ramshield"
VERSION="${VERSION:-}"
PREFIX="${PREFIX:-/usr/local}"
CONFIG_DIR=/etc/ramshield
STATE_DIR=/var/lib/ramshield
USER_NAME=ramshield
GROUP_NAME=ramshield
COSIGN_BIN="${COSIGN_BIN:-cosign}"
# Root install: log under /var/log (root-owned, no symlink-follow race in /tmp).
# mktemp -d creates a unique 0700 dir; set -e aborts if it fails (mktemp
# reports the cause). The log file inside inherits umask 027 → 0600.
LOG_DIR=$(mktemp -d /var/log/ramshield-install.XXXXXX)
LOG="$LOG_DIR/install.log"
log(){ printf '[ramshield-install] %s\n' "$*" | tee -a "$LOG"; }
# die(): write to stderr AND the log file directly (the tee redirect on the
# script body would otherwise lose the message that went only to stderr).
die(){ printf '[ramshield-install] ERROR: %s\n' "$*" | tee -a "$LOG" >&2; exit 1; }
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
[[ $EUID -eq 0 ]] || die 'run as root'
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'VERSION=x.y.z is required; latest/unpinned installs are forbidden'
for c in curl tar sha256sum install systemctl useradd getent groupadd usermod od tr sed; do need "$c"; done
command -v "$COSIGN_BIN" >/dev/null 2>&1 || die "missing command: $COSIGN_BIN — install cosign (https://docs.sigstore.dev/cosign/system_config/installation/) or set COSIGN_BIN"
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
"$COSIGN_BIN" verify-blob   --signature "$TMP/${ART}.sig"   --certificate "$TMP/${ART}.pem"   --certificate-identity-regexp '^https://github.com/grep999/ramshield/.github/workflows/release.yml@refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$'   --certificate-oidc-issuer https://token.actions.githubusercontent.com   "$TMP/$ART" >/dev/null || die 'Sigstore artifact verification failed'
mkdir -p "$TMP/unpack"; tar -xzf "$TMP/$ART" -C "$TMP/unpack"
[[ -x "$TMP/unpack/ramshield" ]] || die 'invalid release archive'
[[ -x "$TMP/unpack/ramshield-cli" ]] || die 'release archive missing ramshield-cli'
"$TMP/unpack/ramshield" --version | grep -F "ramshield ${VERSION}" >/dev/null || die 'release binary version mismatch'
if ! id -u "$USER_NAME" >/dev/null 2>&1; then useradd --system --home /nonexistent --shell /usr/sbin/nologin "$USER_NAME"; fi
getent group "$GROUP_NAME" >/dev/null 2>&1 || groupadd --system "$GROUP_NAME"
usermod -g "$GROUP_NAME" "$USER_NAME"
install -d -o root -g "$GROUP_NAME" -m 0750 "$CONFIG_DIR"
install -d -o "$USER_NAME" -g "$GROUP_NAME" -m 0750 "$STATE_DIR" "$STATE_DIR/wal" "$STATE_DIR/snapshots"
mkdir -p "$PREFIX/bin"
install -o root -g root -m 0755 "$TMP/unpack/ramshield" "$PREFIX/bin/ramshield"
install -o root -g root -m 0755 "$TMP/unpack/ramshield-cli" "$PREFIX/bin/ramshield-cli"
if [[ ! -f "$CONFIG_DIR/config.toml" ]]; then
  # Config integrity: HTTPS transport only. The baseline config is a separate
  # release asset — it is NOT covered by the archive's checksum/Sigstore check,
  # so transport encryption is the only guarantee for this file.
  # F-53: download to a temp file and move atomically. A partial transfer
  # must never leave a truncated config.toml at the final path: the
  # idempotency guard below would treat the broken file as existing config
  # on every rerun and skip key substitution.
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 "$BASE/config.baseline.toml" -o "$CONFIG_DIR/config.toml.partial"
  # Replace the tracked development credential with a unique 256-bit key.
  # The installed config remains HMAC-authenticated even on loopback.
  IPC_KEY="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
  [[ "$IPC_KEY" =~ ^[0-9a-f]{64}$ ]] || die 'failed to generate IPC authentication key'
  sed -i "s/k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/k1:$IPC_KEY/" "$CONFIG_DIR/config.toml.partial" \
    || die 'failed to substitute IPC key'
  # F-52: a sed that matches nothing still exits 0 — verify the dev
  # credential is actually gone, else the tracked key ships to production.
  grep -q "k1:$IPC_KEY" "$CONFIG_DIR/config.toml.partial" \
    || die 'IPC key substitution did not match the baseline credential; config.baseline.toml format may have changed'
  grep -q "k1:0123456789abcdef" "$CONFIG_DIR/config.toml.partial" \
    && die 'tracked development IPC credential still present after substitution'
  mv -f "$CONFIG_DIR/config.toml.partial" "$CONFIG_DIR/config.toml"
  # Persistent WAL directory for production installs: never /tmp under systemd PrivateTmp.
  sed -i "s|dir = \"/tmp/ramshield-wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
  chown root:"$GROUP_NAME" "$CONFIG_DIR/config.toml"; chmod 0640 "$CONFIG_DIR/config.toml"
  log "IPC authentication key generated (written to $CONFIG_DIR/config.toml; not logged)"
elif grep -q 'dir = "/tmp/ramshield-wal"' "$CONFIG_DIR/config.toml" 2>/dev/null; then
  # Narrow migration: only rewrite the known legacy default path; preserve custom paths.
  # If the legacy directory still holds WAL segments, do not silently redirect recovery.
  if [[ -d /tmp/ramshield-wal ]] && [[ -n "$(ls -A /tmp/ramshield-wal 2>/dev/null)" ]]; then
    log "refusing legacy WAL path migration: /tmp/ramshield-wal contains unrecovered data; move data to ${STATE_DIR}/wal manually"
  else
    sed -i "s|dir = \"/tmp/ramshield-wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
    chown root:"$GROUP_NAME" "$CONFIG_DIR/config.toml"; chmod 0640 "$CONFIG_DIR/config.toml"
    log "migrated legacy WAL directory to ${STATE_DIR}/wal"
  fi
fi
cat > /etc/systemd/system/ramshield.service <<UNIT
[Unit]
Description=RamShield Autonomous Ingress Defense
Documentation=https://github.com/${REPO}
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5

[Service]
Type=simple
User=${USER_NAME}
Group=${GROUP_NAME}
ExecStart=${PREFIX}/bin/ramshield --config ${CONFIG_DIR}/config.toml
Restart=on-failure
RestartSec=5s
LimitNOFILE=65535
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectHome=true
ProtectControlGroups=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectKernelLogs=true
RestrictRealtime=true
RestrictSUIDSGID=true
LockPersonality=true
MemoryDenyWriteExecute=true
CapabilityBoundingSet=CAP_NET_ADMIN CAP_BPF CAP_PERFMON CAP_NET_RAW
AmbientCapabilities=CAP_NET_ADMIN CAP_BPF CAP_PERFMON CAP_NET_RAW
ReadWritePaths=${STATE_DIR} /dev/shm /sys/fs/bpf

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
"$PREFIX/bin/ramshield" --version | grep -F "ramshield ${VERSION}" >/dev/null || die 'installed binary version mismatch'
systemctl enable ramshield.service >/dev/null
log "installed v${VERSION}; inspect ${CONFIG_DIR}/config.toml before starting"
log "log file: $LOG"