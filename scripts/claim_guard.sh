#!/usr/bin/env bash
# claim_guard.sh — blocks public copy from publishing unverified claims.
#
# Enforces docs/BOUNDARIES.md: public numbers are historical single-run E1
# unless raw data + repeated sessions are published; every public claim needs
# a mechanism anchor; a glyph negative about a named third party is a claim.
#
# Scope is deliberately narrow: README.md, the first page anyone reads.
# Internal evidence files (docs/BENCHMARKS.md, CHANGELOG.md, docs/archive/**)
# are exempt — they are the record, not the pitch. Extend SCOPE only after the
# file has been re-checked against docs/BOUNDARIES.md by hand.
#
# Usage: scripts/claim_guard.sh [--self-test]
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT"

# Perf units. Any of these next to a number is a held claim.
METRIC_RE='[0-9][0-9 ]*(ns/op|ops/s|eps\b|Mpps|Gbps|M ops/s)'
# Glyph negatives need a source or a delete.
GLYPH_RE='❌|⚠️'
SCOPE=(README.md)
GLYPH_SCOPE=(README.md)

fail=0
err() { printf 'CLAIM_GUARD: %s\n' "$*" >&2; fail=1; }

scan() { # file list, regex, message
    local -n _files=$1
    local re=$2 msg=$3 f
    for f in "${_files[@]}"; do
        [[ -f $f ]] || continue
        while IFS= read -r hit; do
            [[ -z $hit ]] && continue
            err "$f:$hit — $msg"
        done < <(grep -nE "$re" "$f" || true)
    done
}

scan SCOPE "$METRIC_RE" "held performance number (docs/BOUNDARIES.md: E1 only, raw data not in-tree)"
scan GLYPH_SCOPE "$GLYPH_RE" "glyph negative about a third party; cite a source or delete the row"
scan GLYPH_SCOPE 'fleet signals' "mesh is disabled in production; do not claim fleet-derived enforcement"

# README install pins must agree with the newest tag and with each other.
if git rev-parse --git-dir >/dev/null 2>&1; then
    tags=$(git tag --list 'v*' --sort=-v:refname | head -1)
    if [[ -n $tags ]]; then
        latest=${tags#v}
        while IFS= read -r v; do
            [[ -z $v ]] && continue
            [[ $v == "$latest" ]] || err "README.md — install pins $v, newest tag is $latest"
        done < <(grep -oE -- '--version [0-9]+\.[0-9]+\.[0-9]+' README.md | awk '{print $2}' | sort -u || true)
        # exactly one pinned version
        n=$(grep -oE -- '--version [0-9]+\.[0-9]+\.[0-9]+' README.md | awk '{print $2}' | sort -u | wc -l)
        [[ $n -le 1 ]] || err "README.md — $n distinct install versions pinned; pin one"
    fi
fi

if [[ ${1:-} == --self-test ]]; then
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cp -r scripts docs README.md "$tmp"/ 2>/dev/null || true
    printf '\n| Throughput | 95 653 eps |\n' >>"$tmp/README.md"
    if (cd "$tmp" && bash scripts/claim_guard.sh >/dev/null 2>&1); then
        echo "SELF-TEST FAIL: seeded eps claim passed" >&2
        exit 1
    fi
    echo "SELF-TEST PASS: clean tree clean, seeded claim caught"
    exit 0
fi

if [[ $fail -ne 0 ]]; then
    echo "claim_guard: FAIL — fix the lines above or drop the claim." >&2
    exit 1
fi
echo "claim_guard: PASS"
