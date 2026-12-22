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
case "$(uname -m)" in
  x86_64|amd64) TARGET=x86_64-unknown-linux-gnu;;
  aarch64|arm64) TARGET=aarch64-unknown-linux-gnu;;
  *) die "unsupported architecture: $(uname -m)";;
esac
BASE="https://github.com/${REPO}/releases/download/v${VERSION}"
ART="ramshield-${VERSION}-${TARGET}.tar.gz"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
for suffix in '' .sha256; do
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 "$BASE/${ART}${suffix}" -o "$TMP/${ART}${suffix}"
done
(cd "$TMP" && sha256sum -c "${ART}.sha256") || die 'artifact checksum verification failed'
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
  # release asset — it is NOT covered by the archive's checksum check,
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
# self-heal configs that still carry the tracked development credential
# (partial/failed install or a copied baseline): rotate instead of refusing
# to start. The installed config never ships the public key.
if [[ -f "$CONFIG_DIR/config.toml" ]] && grep -q 'k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef' "$CONFIG_DIR/config.toml"; then
  IPC_KEY="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
  [[ "$IPC_KEY" =~ ^[0-9a-f]{64}$ ]] || die 'failed to generate IPC authentication key'
  sed -i "s/k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/k1:$IPC_KEY/" "$CONFIG_DIR/config.toml" \
    || die 'failed to substitute IPC key'
  grep -q "k1:$IPC_KEY" "$CONFIG_DIR/config.toml" \
    || die 'IPC key substitution did not match the tracked baseline credential'
  chown root:"$GROUP_NAME" "$CONFIG_DIR/config.toml"; chmod 0640 "$CONFIG_DIR/config.toml"
  log "rotated tracked development IPC credential in existing config"
fi
# CLI handoff: ramshield-cli expects RAMSHIELD_IPC_KEY in the environment; a
# fresh install otherwise answers 401 with no hint. Provide a root-only
# sourceable env file + a login-shell hook. Re-derived each run so idempotent
# re-installs stay in sync with the config.
CLI_KEY=$(sed -n 's/.*k1:\([0-9a-f]\{64\}\).*/\1/p' "$CONFIG_DIR/config.toml" | head -1)
[[ "$CLI_KEY" =~ ^[0-9a-f]{64}$ ]] || die 'could not read IPC key from config for cli-env'
printf 'export RAMSHIELD_IPC_KEY=%s\n' "$CLI_KEY" > "$CONFIG_DIR/cli-env"
chown root:root "$CONFIG_DIR/cli-env"; chmod 0600 "$CONFIG_DIR/cli-env"
if [[ -d /etc/profile.d ]]; then
  printf '# source RamShield CLI credentials for interactive shells\n[ -r /etc/ramshield/cli-env ] && . /etc/ramshield/cli-env\n' > /etc/profile.d/ramshield-cli.sh
  chmod 0644 /etc/profile.d/ramshield-cli.sh
fi
log "ramshield-cli: login shells get RAMSHIELD_IPC_KEY via /etc/profile.d/ramshield-cli.sh; scripts: source $CONFIG_DIR/cli-env"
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
# Journald carries INFO+ (DEBUG there cost measurable CPU under load —
# 2026-12-21 remote-host finding). Full DEBUG detail lives in the daemon's
# in-memory log ring, queryable via the dashboard /api/logs endpoint and
# ramshield-cli; RUST_LOG here still raises stderr verbosity if needed.
Environment=RUST_LOG=ramshield=info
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