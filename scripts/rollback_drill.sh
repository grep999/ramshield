#!/usr/bin/env bash
# Rollback drill: previous digest -> healthz
# Usage: bash scripts/rollback_drill.sh [--version 0.1.9] [--prefix /usr/local]
#
# Does NOT require a release artifact; it downloads the previous tagged
# release from GitHub, verifies its checksum, installs it, restarts the
# systemd unit (or the running binary if started manually), and polls /healthz.
#
# This is a local-only safety drill. It does not affect git history.

set -euo pipefail

REPO="grep999/ramshield"
PREFIX="${PREFIX:-/usr/local}"
CONFIG_DIR="${CONFIG_DIR:-$HOME/.config/ramshield}"
VERSION=""
HEALTHZ_URL="http://localhost:9999/healthz"
POLL_TIMEOUT=30

info()  { echo "[*] $*"; }
error() { echo "[!] $*" >&2; }
warn()  { error "$*"; }
die()   { error "$*"; exit 1; }

usage() {
    cat <<'EOF'
Rollback drill for RamShield.
  --version V    Target version to roll back to (e.g. 0.1.9). Default: previous tag.
  --prefix P     Install prefix (default: /usr/local)
  --config C     Config directory (default: ~/.config/ramshield)
  --healthz U    Health endpoint URL (default: http://localhost:9999/healthz)
  --timeout S    Poll timeout seconds (default: 30)
EOF
}

# Parse args
while [[ $# -gt 0 ]]; do
    case $1 in
        --version) VERSION="$2"; shift 2 ;;
        --prefix)  PREFIX="$2"; shift 2 ;;
        --config)  CONFIG_DIR="$2"; shift 2 ;;
        --healthz) HEALTHZ_URL="$2"; shift 2 ;;
        --timeout) POLL_TIMEOUT="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) die "Unknown option: $1" ;;
    esac
done

# Resolve previous version if not given
if [[ -z "$VERSION" ]]; then
    info "Discovering previous release tag..."
    # F-58: `git describe --tags --abbrev=0` returns the MOST RECENT tag —
    # the currently deployed version — so the primary path reinstalled the
    # same release and "verified" nothing. Pin N-1 explicitly: the tag
    # before HEAD's latest.
    if ! VERSION=$(git -C "$(dirname "$0")/.." describe --tags --abbrev=0 "HEAD^" 2>/dev/null); then
        # Fallback: fetch from GitHub API
        VERSION=$(curl -fsSL "https://api.github.com/repos/${REPO}/releases" \
            | grep -o '"tag_name": "v[^"]*"' | head -2 | tail -1 | cut -d'"' -f4)
    fi
    VERSION="${VERSION#v}"
fi

[[ -n "$VERSION" ]] || die "Could not determine rollback version (no git tags / no releases)."

info "Rollback target: v${VERSION}"

# Download & verify
os=$(uname -s | tr '[:upper:]' '[:lower:]')
arch=$(uname -m)
case "$arch" in
    x86_64|amd64)   target="x86_64-unknown-linux-gnu" ;;
    aarch64|arm64)  target="aarch64-unknown-linux-gnu" ;;
    armv7l|armhf)   target="armv7-unknown-linux-gnueabihf" ;;
    *) die "Unsupported arch: $arch" ;;
esac

if [[ "$os" = "darwin" ]]; then
    target="${target/unknown-linux-gnu/apple-darwin}"
fi

url="https://github.com/${REPO}/releases/download/v${VERSION}/ramshield-${target}.tar.gz"
tmpdir=$(mktemp -d)
trap 'rm -rf "${tmpdir}"' EXIT

info "Downloading v${VERSION} (${target})..."
curl -fsSL "$url" -o "${tmpdir}/ramshield.tar.gz" || die "Download failed"

info "Verifying checksum..."
curl -fsSL "${url}.sha256" -o "${tmpdir}/ramshield.tar.gz.sha256" || die "Checksum sidecar missing"
(cd "${tmpdir}" && sha256sum -c ramshield.tar.gz.sha256) || die "Checksum mismatch"

info "Installing..."
# F-58 (R1 round 4): a resolved PATH is not a backup — install(1) overwrites
# this exact path, so a restore from it copies the NEW binary onto itself.
# Copy the old binary's CONTENT into tmpdir before installing.
PREV_BIN=""
# F-58 (R1 round 5): back up the install TARGET's current content, not
# whatever `ramshield` PATH resolves to (diverges under PREFIX override).
src="${PREFIX}/bin/ramshield"
if [[ -x $src ]]; then
    cp "$src" "${tmpdir}/ramshield.prev" 2>/dev/null && PREV_BIN="${tmpdir}/ramshield.prev"
elif command -v ramshield >/dev/null 2>&1; then
    cp "$(command -v ramshield)" "${tmpdir}/ramshield.prev" 2>/dev/null \
        && PREV_BIN="${tmpdir}/ramshield.prev"
fi
tar -xzf "${tmpdir}/ramshield.tar.gz" -C "${tmpdir}"
sudo install -m 755 "${tmpdir}/ramshield" "${PREFIX}/bin/ramshield" || \
    install -m 755 "${tmpdir}/ramshield" "${PREFIX}/bin/ramshield"

# Apply caps if root/sudo available
if [[ $(id -u) -eq 0 ]] || sudo -n true 2>/dev/null; then
    caps='cap_net_admin,cap_perfmon,cap_bpf+eip'
    setcap "${caps}" "${PREFIX}/bin/ramshield" 2>/dev/null \
        || sudo -n setcap "${caps}" "${PREFIX}/bin/ramshield" 2>/dev/null \
        || info "Cap setcap failed; relying on systemd AmbientCapabilities"
fi

# Restart service if systemd unit exists
if systemctl is-active --quiet ramshield.service 2>/dev/null; then
    info "Restarting systemd service..."
    systemctl restart ramshield.service
elif pgrep -x ramshield >/dev/null; then
    info "Restarting manual process..."
    # F-58: use the SYSTEM config path (the systemd unit runs /etc/...); the
    # script default CONFIG_DIR (~/.config) silently booted a different
    # configuration. And if health never returns, restore the previous
    # binary instead of leaving the host down.
    pkill -x ramshield || true
    nohup ramshield --config /etc/ramshield/config.toml >/dev/null 2>&1 &
    MANUAL_PID=$!
else
    info "No running daemon detected; starting fresh..."
    nohup ramshield --config /etc/ramshield/config.toml >/dev/null 2>&1 &
    MANUAL_PID=$!
fi

# Poll healthz
info "Polling ${HEALTHZ_URL} (timeout ${POLL_TIMEOUT}s)..."
deadline=$((SECONDS + POLL_TIMEOUT))
while (( SECONDS < deadline )); do
    # Capture first: `curl | grep -q` under pipefail races — grep exits on
    # match, curl takes SIGPIPE, the pipeline reports failure and a healthy
    # rollback is reported as still-polling.
    if HEALTHZ=$(curl -fsS --max-time 2 "${HEALTHZ_URL}" 2>/dev/null) && grep -q '"status":"ok"' <<<"$HEALTHZ"; then
        info "Healthz OK — rollback verified."
        exit 0
    fi
    sleep 1
done
# F-58: a failed health poll must not leave the host down — the previous
# binary is still on disk, so restore it and report the drill as failed.
# F-58 (review R1): restore only makes sense when the drill actually
# replaced a binary, and it must stop the (restarted) process first —
# copying over a live executable hits ETXTBSY.
if [[ -n ${PREV_BIN:-} ]] && [[ -x "$PREV_BIN" ]]; then
    warn "restoring previous binary $PREV_BIN"
    # F-58 (review R1): only kill what this drill started (manual path). Under
    # systemd the unit owns the process — restore the file and let the unit
    # restart it, never pkill from underneath systemd.
    if [[ -n ${MANUAL_PID:-} ]]; then
        # F-58 (R2 round 6): kill only the process this drill restarted, not
        # every ramshield on the host (pkill -x is overbroad).
        kill "$MANUAL_PID" 2>/dev/null || true
        sleep 1
        RESTORE_OK=1
        cp "$PREV_BIN" "${PREFIX}/bin/ramshield" 2>/dev/null \
            || sudo -n cp "$PREV_BIN" "${PREFIX}/bin/ramshield" 2>/dev/null \
            || RESTORE_OK=0
        if [[ $RESTORE_OK -eq 1 ]]; then
            nohup "${PREFIX}/bin/ramshield" --config /etc/ramshield/config.toml >/dev/null 2>&1 &
        else
            # chat batch 2/3: do not boot the binary restore failed to replace —
            # that is the failing new build; surface the failure instead.
            # Deepseek review r1: distinct exit code — falling through made the
            # drill exit 0 (warn's status) with the host down.
            warn "restore copy failed; previous binary NOT restarted"
            exit 4
        fi
    else
        # F-58 (review R1 round 3): cp over a live executable hits ETXTBSY.
        # Stop the unit first, copy, then start.
        systemctl stop ramshield.service 2>/dev/null || true
        sleep 1
        RESTORE_OK=1
        cp "$PREV_BIN" "${PREFIX}/bin/ramshield" 2>/dev/null \
            || sudo -n cp "$PREV_BIN" "${PREFIX}/bin/ramshield" 2>/dev/null \
            || RESTORE_OK=0
        if [[ $RESTORE_OK -eq 1 ]]; then
            systemctl restart ramshield.service 2>/dev/null || true
        else
            warn "restore copy failed; unit left stopped for operator"
            exit 4
        fi
    fi
fi
die "Healthz never returned ok within ${POLL_TIMEOUT}s"
