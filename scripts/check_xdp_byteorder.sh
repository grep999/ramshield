#!/usr/bin/env bash
# A-004: verify the compiled BPF object converts network-order 16-bit IP
# length fields. Raw little-endian loads (ldxh) turn wire bytes 00 28 into
# 0x2800 and let Ethernet padding be classified as payload.
set -euo pipefail

cd "$(dirname "$0")/.."
OBJ=crates/ramshield-xdp/ramshield-xdp-bpf/target/bpfel-unknown-none/release/ramshield-xdp-bpf

if [[ ! -f "$OBJ" ]]; then
    echo "SKIP: BPF object not built ($OBJ)"
    exit 0
fi
if ! command -v llvm-objdump >/dev/null 2>&1; then
    echo "SKIP: llvm-objdump not installed"
    exit 0
fi

DIS=$(llvm-objdump -d "$OBJ")
if grep -qE '\bldxh\b' <<<"$DIS"; then
    echo "FAIL: raw little-endian u16 load (ldxh) present in BPF object"
    exit 1
fi
if ! grep -qE '\bbe16\b' <<<"$DIS"; then
    echo "FAIL: no be16 (byte-swap to big-endian) instruction in BPF object"
    exit 1
fi
echo "PASS: IP length fields converted with be16; no raw ldxh load"
