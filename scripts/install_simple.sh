#!/usr/bin/env bash
# RamShield Quick-Start Installer
# curl -fsSL https://ramshield.io/install.sh | bash
# Installs safe-mode (no XDP) runtime; sets up systemd service.
set -euo pipefail

# POSIX helpers (A3): log/warn/die must exist before any early path uses them.
log()  { printf '\033[0;32m[INFO]\033[0m %s\n' "$*"; }
warn() { printf '\033[0;33m[WARN]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[0;31m[ERROR]\033[0m %s\n' "$*" >&2; exit 1; }

# --dry-run: verify argument/platform/version resolution and print the plan
# without touching the system. Used by the clean-room CI gate and by
# operators checking pipe-mode works before installing.
DRY_RUN="${DRY_RUN:-0}"
for a in "$@"; do
  case "$a" in
    --dry-run) DRY_RUN=1 ;;
    --help|-h)
      printf 'usage: install_simple.sh [--dry-run] [VERSION=x.y.z] [PREFIX=...]\n'
      exit 0 ;;
  esac
done

# A2 (curl | bash): when piped, $0 is "bash" and dirname "$0" is meaningless.
# Resolve the repo root only when running from a checkout; otherwise assets
# are fetched from the release below.
if [ -f "$0" ] && [ -f "$(dirname "$0")/config-min.toml" ]; then
  ROOT="$(cd "$(dirname "$0")" && pwd)"
else
  ROOT=""
fi
[ -n "$ROOT" ] && cd "$ROOT"

# Detect platform
ARCH=$(uname -m)
case "$ARCH" in
  x86_64|amd64) TARGET=x86_64-unknown-linux-gnu ;;
  aarch64|arm64) TARGET=aarch64-unknown-linux-gnu ;;
  *) die "unsupported architecture: $ARCH" ;;
esac

# Fetch latest release info from GitHub API (no VERSION pin required)
REPO="grep999/ramshield"
API="https://api.github.com/repos/$REPO/releases/latest"
# Authenticate the API query when a token is provided (CI runner shared IPs
# hit GitHub's unauth 403 rate limit; never log the token).
CURL_AUTH=()
if [ -n "${GITHUB_TOKEN:-}" ]; then
  CURL_AUTH=(-H "Authorization: Bearer $GITHUB_TOKEN")
fi
LATEST=$(curl -fsSL --retry 5 -H "Accept: application/vnd.github.v3+json" "${CURL_AUTH[@]}" "$API" | python3 -c "import sys,json; print(json.load(sys.stdin)['tag_name'].lstrip('v'))") || die "failed to query latest release; set VERSION=x.y.z to pin explicitly (F-27: no silent fallback to a stale hardcoded version)"
VERSION="${VERSION:-$LATEST}"

if [ -z "$VERSION" ] || [ "$VERSION" = "null" ]; then
  die "cannot determine latest version; set VERSION=x.y.z or check network"
fi

# Download binary
BINARY="ramshield-${VERSION}-${TARGET}.tar.gz"
BASE="https://github.com/grep999/ramshield/releases/download/v${VERSION}"

if [ "$DRY_RUN" = "1" ]; then
  # ponytail: dry-run validates resolution only; full plan simulation when
  # the release workflow needs a rehearsal mode.
  log "dry-run: target=$TARGET version=$VERSION"
  log "dry-run: would download $BASE/$BINARY"
  log "dry-run: would install ${PREFIX:-/usr/local}/bin/ramshield + /etc/ramshield/config.toml + systemd unit"
  log "dry-run: OK (no system changes)"
  exit 0
fi

# F-55: mktemp + trap BEFORE any download so a failure cannot leave
# root-owned debris in world-writable /tmp, and artifacts never land on
# predictable, symlink-preplantable paths.
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
curl -fsSL --retry 5 --proto '=https' "$BASE/$BINARY" -o "$TMP/$BINARY" || die "failed to download binary"
# F-INV-015 / OPS-004: verify the archive against its published checksum before
# extracting or installing. The release workflow emits a per-artifact .sha256;
# without this an attacker-controlled or corrupted archive installs unchecked.
curl -fsSL --retry 5 --proto '=https' "$BASE/$BINARY.sha256" -o "$TMP/$BINARY.sha256" \
  || die "failed to download checksum for $BINARY"
# .sha256 names the archive as $BINARY; verify where both live.
(cd "$TMP" && sha256sum -c "$BINARY.sha256") || die "artifact checksum verification failed"

# F-27: sha256 alone does not authenticate the artifact — the checksum file
# comes from the same origin. Verify the Sigstore signature like install.sh
# (cosign verify-blob with the release workflow's certificate identity).
curl -fsSL --retry 5 --proto '=https' "$BASE/$BINARY.sig" -o "$TMP/$BINARY.sig" \
  || die "failed to download signature for $BINARY"
curl -fsSL --retry 5 --proto '=https' "$BASE/$BINARY.pem" -o "$TMP/$BINARY.pem" \
  || die "failed to download signing certificate for $BINARY"
COSIGN_BIN="${COSIGN_BIN:-cosign}"
command -v "$COSIGN_BIN" >/dev/null 2>&1 \
  || die "cosign not found; install cosign or set COSIGN_BIN (F-27: unsigned installs are refused)"
"$COSIGN_BIN" verify-blob \
  --signature "$TMP/$BINARY.sig" \
  --certificate "$TMP/$BINARY.pem" \
  --certificate-identity-regexp '^https://github.com/grep999/ramshield/.github/workflows/release.yml@refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  "$TMP/$BINARY" >/dev/null || die "Sigstore artifact verification failed"

# Extract and install
tar -xzf "$TMP/$BINARY" -C "$TMP"
BIN="$TMP/ramshield"
[ -x "$BIN" ] || die "downloaded binary not executable"

PREFIX="${PREFIX:-/usr/local}"
mkdir -p "$PREFIX/bin"
# A4 (transactional boundary): stage the binary, verify it runs, then move
# atomically into place.
install -m 0755 "$BIN" "$PREFIX/bin/ramshield.new"
"$PREFIX/bin/ramshield.new" --version >/dev/null || die "staged binary failed --version"
# F-27 (3-reviewer gate): the installed binary version must match the
# resolved release — a stale artifact with a valid checksum must not
# install silently.
INSTALLED="$("$PREFIX/bin/ramshield.new" --version 2>/dev/null | grep -o '[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*' | head -1)"
[ "$INSTALLED" = "$VERSION" ] || die "installed version '$INSTALLED' does not match requested '$VERSION'"
mv -f "$PREFIX/bin/ramshield.new" "$PREFIX/bin/ramshield"

# F-26: CONFIG_DIR/STATE_DIR must exist before the config install step;
# under set -u an unbound variable aborted mid-install with the binary
# already in place (binary installed, no config, no unit).
CONFIG_DIR="${CONFIG_DIR:-/etc/ramshield}"
STATE_DIR="${STATE_DIR:-/var/lib/ramshield}"

# A1: create group and user BEFORE any chown/install that references them.
getent group ramshield >/dev/null 2>&1 || groupadd --system ramshield
if ! id -u ramshield >/dev/null 2>&1; then
  useradd --system --gid ramshield --home /nonexistent --shell /usr/sbin/nologin ramshield
else
  usermod -g ramshield ramshield
fi
install -d -o root -g ramshield -m 0750 "$CONFIG_DIR"

# Safe-mode config (no XDP, userspace only). Under curl|bash there is no
# checkout: fetch config-min.toml from the release tag instead (A2).
CONFIG_SRC="$ROOT/config-min.toml"
if [ -z "$ROOT" ]; then
  CONFIG_SRC="$TMP/config-min.toml"
  curl -fsSL --retry 5 "$BASE/config-min.toml" -o "$CONFIG_SRC" \
    || die "failed to download config-min.toml from release v$VERSION"
fi
cp "$CONFIG_SRC" "$CONFIG_DIR/config.toml"
IPC_KEY="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
[[ "$IPC_KEY" =~ ^[0-9a-f]{64}$ ]] || die 'failed to generate IPC authentication key'
sed -i "s/k1:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567/k1:$IPC_KEY/" "$CONFIG_DIR/config.toml" \
  || die 'failed to substitute IPC key'
grep -q "k1:$IPC_KEY" "$CONFIG_DIR/config.toml" \
  || die 'IPC key substitution did not match config-min.toml'
# Durable WAL path; config-min's /tmp path is private under systemd PrivateTmp.
sed -i "s|dir = \"/tmp/rs-min-wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG_DIR/config.toml"
chown root:ramshield "$CONFIG_DIR/config.toml"; chmod 0640 "$CONFIG_DIR/config.toml"
log "IPC authentication key generated (written to $CONFIG_DIR/config.toml; not logged)"

# Create systemd service (userspace only, no XDP)
cat > /etc/systemd/system/ramshield.service <<UNIT
[Unit]
Description=RamShield Ingress Defense (safe mode: userspace, no XDP)
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5
Documentation=https://github.com/grep999/ramshield

[Service]
Type=simple
User=ramshield
Group=ramshield
ExecStart=/usr/local/bin/ramshield --config /etc/ramshield/config.toml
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
ReadWritePaths=/var/lib/ramshield /dev/shm /sys/fs/bpf

[Install]
WantedBy=multi-user.target
UNIT

# Set state permissions (service account already created above).
install -d -o ramshield -g ramshield -m 0750 "$STATE_DIR"
install -d -o ramshield -g ramshield -m 0750 "$STATE_DIR/wal" "$STATE_DIR/snapshots"

# Set up firewall-friendly iptables rules (optional, best-effort)
# F-56: owner comment so uninstall.sh can match and remove exactly this rule.
iptables -A INPUT -p tcp --dport 7890 -m comment --comment "ramshield-installer" -j ACCEPT 2>/dev/null || true

log "installed v$VERSION (safe mode: userspace, no XDP)"
log "config: $CONFIG_DIR/config.toml"
log "start: systemctl enable --now ramshield.service"
