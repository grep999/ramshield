#!/usr/bin/env bash
# Start RamShield locally from a source checkout (userspace, no XDP).
#
# Self-heals the two baseline-template placeholders so copying the template is
# never a manual editing task:
#   - tracked development IPC key -> unique per-run key
#   - root-owned WAL path        -> per-user state directory
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STATE_DIR="${RAMSHIELD_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/ramshield-dev}"
CONFIG="${RAMSHIELD_CONFIG:-$STATE_DIR/config.toml}"
BIN="${RAMSHIELD_BIN:-$ROOT/target/release/ramshield}"
DEV_KEY='k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'

if [[ ! -x "$BIN" ]]; then
  printf '[ramshield-local] error: missing %s — build first: cargo build --release --locked --features full\n' "$BIN" >&2
  exit 1
fi
mkdir -p "$STATE_DIR/wal" "$STATE_DIR/snapshots"
if [[ ! -f "$CONFIG" ]]; then
  cp "$ROOT/config.baseline.toml" "$CONFIG"
fi
if grep -q 'dir = "/var/lib/ramshield/wal"' "$CONFIG" 2>/dev/null; then
  sed -i "s|dir = \"/var/lib/ramshield/wal\"|dir = \"${STATE_DIR}/wal\"|" "$CONFIG"
fi
if grep -q "$DEV_KEY" "$CONFIG" 2>/dev/null; then
  IPC_KEY="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
  [[ "$IPC_KEY" =~ ^[0-9a-f]{64}$ ]] || { printf '[ramshield-local] error: failed to generate IPC key\n' >&2; exit 1; }
  sed -i "s|${DEV_KEY}|k1:${IPC_KEY}|" "$CONFIG"
  grep -q "k1:${IPC_KEY}" "$CONFIG" || { printf '[ramshield-local] error: IPC key substitution failed\n' >&2; exit 1; }
fi
CLI_KEY="$(sed -n 's/^.*k1:\([0-9a-f]\{64\}\).*/\1/p' "$CONFIG" | head -1 || true)"
if [[ -n "$CLI_KEY" ]]; then
  umask 077
  printf 'export RAMSHIELD_IPC_KEY=%s\n' "$CLI_KEY" > "$STATE_DIR/cli-env"
fi
chmod 0600 "$CONFIG" 2>/dev/null || true

export RAMSHIELD_AUTONOMOUS__ENABLED="${RAMSHIELD_AUTONOMOUS__ENABLED:-false}"
export RAMSHIELD_NATIVE_INGEST__ENABLED="${RAMSHIELD_NATIVE_INGEST__ENABLED:-false}"
export RAMSHIELD_SYNPROXY__ENABLED="${RAMSHIELD_SYNPROXY__ENABLED:-false}"
printf '[ramshield-local] config=%s\n' "$CONFIG"
printf '[ramshield-local] cli credentials: source %s/cli-env\n' "$STATE_DIR"
exec "$BIN" --config "$CONFIG" --no-xdp "$@"
