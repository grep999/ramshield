#!/usr/bin/env bash
# uninstall.sh — remove RamShield. State is kept unless you ask for --purge.
#
#   sudo scripts/uninstall.sh            # binaries + unit, keep config + WAL
#   sudo scripts/uninstall.sh --purge    # also delete config + WAL (asks first)
#   ./scripts/uninstall.sh --user        # remove a --user install
#   scripts/uninstall.sh --self-test     # exercise both paths in a temp root
#
# --purge deletes the WAL, so it is the one irreversible step: it refuses to run
# unless you type `purge` or pass --yes.
set -euo pipefail

# ponytail: RAMSHIELD_ROOT is a test seam for --self-test (and only that);
# production leaves it empty and every path below is absolute.
ROOT="${RAMSHIELD_ROOT:-}"
PREFIX="${PREFIX:-/usr/local}"
PURGE=0
ASSUME=0
MODE=system
SYSTEMCTL="${SYSTEMCTL:-systemctl}"

usage() { sed -n '2,8p' "$0"; }

if [[ ${1:-} == --self-test ]]; then
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/usr/local/bin" "$tmp/etc/ramshield" "$tmp/var/lib/ramshield/wal"
    : >"$tmp/usr/local/bin/ramshield"; : >"$tmp/usr/local/bin/ramshield-cli"
    : >"$tmp/etc/ramshield/config.toml"; : >"$tmp/var/lib/ramshield/wal/seg-0"
    common=(env RAMSHIELD_ROOT="$tmp" PREFIX="$tmp/usr/local" SYSTEMCTL=false)
    "${common[@]}" bash "$0" >/dev/null
    [[ ! -e $tmp/usr/local/bin/ramshield ]] || { echo "SELF-TEST FAIL: binary kept" >&2; exit 1; }
    [[ -e $tmp/etc/ramshield/config.toml && -e $tmp/var/lib/ramshield/wal/seg-0 ]] \
        || { echo "SELF-TEST FAIL: default run deleted state" >&2; exit 1; }
    "${common[@]}" bash "$0" --purge --yes >/dev/null
    [[ ! -e $tmp/etc/ramshield && ! -e $tmp/var/lib/ramshield ]] \
        || { echo "SELF-TEST FAIL: --purge --yes kept state" >&2; exit 1; }
    tmp2=$(mktemp -d); mkdir -p "$tmp2/etc/ramshield"; : >"$tmp2/etc/ramshield/config.toml"
    if "${common[@]}" RAMSHIELD_ROOT="$tmp2" bash "$0" --purge </dev/null >/dev/null 2>&1; then
        echo "SELF-TEST FAIL: --purge without confirmation succeeded" >&2; exit 1
    fi
    echo "SELF-TEST PASS: keep path, purge path, and refusal all behave"
    exit 0
fi

while [[ $# -gt 0 ]]; do
    case "$1" in
        --purge) PURGE=1; shift ;;
        --yes|-y) ASSUME=1; shift ;;
        --user) MODE=user; shift ;;
        --prefix) [[ -n ${2:-} ]] || { echo "missing value for --prefix" >&2; exit 2; }; PREFIX="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

if [[ $MODE == user ]]; then
    CONFIG_DIR="$HOME/.config/ramshield"
    STATE_DIR="$HOME/.local/share/ramshield"
    [[ $PREFIX == /usr/local ]] && PREFIX="$HOME/.local"
else
    [[ $EUID -eq 0 || -n $ROOT ]] || { echo "system install needs root; use sudo or --user" >&2; exit 1; }
    CONFIG_DIR="$ROOT/etc/ramshield"
    STATE_DIR="$ROOT/var/lib/ramshield"
fi

log() { printf '%s\n' "$*"; }

if [[ $MODE == system ]] && command -v "$SYSTEMCTL" >/dev/null 2>&1; then
    "$SYSTEMCTL" stop ramshield 2>/dev/null || true
    "$SYSTEMCTL" disable ramshield 2>/dev/null || true
    rm -f "$ROOT/etc/systemd/system/ramshield.service"
    "$SYSTEMCTL" daemon-reload 2>/dev/null || true
    log "removed systemd unit"
fi

rm -f "$PREFIX/bin/ramshield" "$PREFIX/bin/ramshield-cli"
log "removed binaries from $PREFIX/bin"

if [[ $PURGE -eq 1 ]]; then
    if [[ $ASSUME -ne 1 ]]; then
        log "About to delete config and WAL/snapshots:"
        log "  $CONFIG_DIR"
        log "  $STATE_DIR"
        log "This cannot be undone. Back up the WAL before continuing."
        printf 'Type "purge" to continue: '
        read -r answer || answer=""
        [[ $answer == purge ]] || { log "aborted; nothing deleted"; exit 1; }
    fi
    rm -rf "$CONFIG_DIR" "$STATE_DIR"
    log "deleted config and state"
else
    kept=""
    [[ -d $CONFIG_DIR ]] && kept="$kept $CONFIG_DIR"
    [[ -d $STATE_DIR ]] && kept="$kept $STATE_DIR"
    if [[ -n ${kept:-} ]]; then
        log "kept:$kept"
        log "re-run with --purge to delete them after a verified backup"
    fi
fi

# F-56: remove the installer's iptables ACCEPT rule (matched by its owner
# comment, so only the rule install_simple.sh added is touched).
if command -v iptables >/dev/null 2>&1; then
    while iptables -D INPUT -p tcp --dport 7890 -m comment --comment "ramshield-installer" -j ACCEPT 2>/dev/null; do
        log "removed ramshield iptables ACCEPT rule (dport 7890)"
    done
fi

if [[ $MODE == system && $EUID -eq 0 ]] && id -u ramshield >/dev/null 2>&1; then
    log "user 'ramshield' left in place (it may own files elsewhere); remove with: userdel ramshield"
fi
