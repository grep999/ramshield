#!/usr/bin/env bash
# Local parity with .github/workflows/backlog.yml (subset runnable offline).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "== Backlog gate (local) =="
echo "SHA: $(git rev-parse HEAD)"
test -f BACKLOG.md

echo "-- OPEN task counts (text status in BACKLOG.md) --"
awk '
  /^## P0/ {sec=1; next}
  /^## / {sec=0}
  sec && /^\| A-[0-9]+ / && /\| OPEN[ |]*$/ {c++}
  END {print "OPEN P0:", c+0}
' BACKLOG.md
awk '
  /^## P1/ {sec=1; next}
  /^## / {sec=0}
  sec && /^\| A-[0-9]+ / && /\| OPEN[ |]*$/ {c++}
  END {print "OPEN P1:", c+0}
' BACKLOG.md

echo "-- developer-specific absolute paths --"
bash scripts/check_dev_paths.sh

echo "-- A-030 fmt --"
cargo fmt --all -- --check

echo "-- A-016 tpacket --"
# F-03: only a genuinely absent target (platform-gated out, 0 tests matched) is
# a skip. A non-zero cargo exit is a real failure and fails the gate.
if ! TPACKET_OUT=$(cargo test --locked engine::native::tpacket_tests -- --nocapture 2>&1); then
  echo "$TPACKET_OUT" | tail -20
  echo "FAIL: tpacket tests failed (not skipped)"
  exit 1
fi
# A filter can emit one `test result:` line per binary/doctest. Aggregate
# across ALL lines with one anchored awk pass (no bc/paste dependency — absent
# tooling must never turn a real pass into a SKIP): pass if any test passed
# anywhere; fail if tests ran but only ignored; skip only if all lines 0/0/0.
read -r passed_total ignored_total < <(printf '%s\n' "$TPACKET_OUT" \
  | awk '/^test result:/{p+=$4; i+=$8} END{print p+0, i+0}')
if [ "${passed_total:-0}" -gt 0 ]; then
  echo "tpacket tests passed"
elif [ "${ignored_total:-0}" -gt 0 ]; then
  echo "$TPACKET_OUT" | tail -20
  echo "FAIL: tpacket tests were ignored (zero executed coverage)"
  exit 1
else
  # On the primary platform a 0/0/0 run means the filter matched nothing —
  # a broken/renamed target, not a platform skip. Fail closed on Linux.
  if [ "$(uname -s)" = "Linux" ]; then
    echo "FAIL: tpacket target absent on Linux (filter broken or renamed)"
    exit 1
  fi
  echo "SKIP: tpacket target absent on this platform (0 tests matched)"
fi

echo "-- A-031 check --"
if command -v bpf-linker >/dev/null 2>&1; then
  cargo check --workspace --locked --lib --bin ramshield --all-features
else
  echo "bpf-linker missing: checking -p ramshield only"
  cargo check -p ramshield --locked --lib --bin ramshield --all-features
fi

if git rev-parse origin/master >/dev/null 2>&1; then
  echo "-- git diff --check origin/master...HEAD --"
  # AUD-031: surface whitespace/diff failures, never swallow with `|| true`.
  git diff --check origin/master...HEAD
elif git rev-parse origin/main >/dev/null 2>&1; then
  echo "-- git diff --check origin/main...HEAD --"
  git diff --check origin/main...HEAD
else
  echo "No origin/master|main; skip diff --check"
fi

echo "Local backlog gate finished."
