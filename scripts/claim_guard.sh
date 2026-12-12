#!/usr/bin/env bash
# claim_guard.sh — blocks public copy from publishing unverified claims.
#
# Enforces docs/BOUNDARIES.md: public numbers are historical single-run E1
# unless raw data + repeated sessions are published; every public claim needs
# a mechanism anchor; a glyph negative about a named third party is a claim.
#
# Scope is deliberately narrow: README.md and QUICKSTART.md, the two pages an
# installer reads, plus perf-unit numbers under docs/ (archive and
# docs/BENCHMARKS.md exempt — they are the record, not the pitch). Glyph
# negatives outside README need a hand re-check against docs/BOUNDARIES.md
# before they join GLYPH_SCOPE (three comparison/qualification docs pending).
# Extend scope only after the file has been re-checked by hand.
#
# Usage: scripts/claim_guard.sh [--self-test]
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

# Perf units. Any of these next to a number is a held claim. Separators include
# NBSP (U+00A0) and thin space (U+2009): a doc pasted from a browser uses them,
# and skipping them lets `95 pps` (NBSP) pass.
METRIC_RE=$(printf '[0-9][0-9 \u00a0\u2009]*(ns/op|ops/s|eps\\b|pps\\b|Mpps|Gbps|M ops/s)')
# Glyph negatives need a source or a delete. Bare U+26A0 matches both the
# emoji (U+26A0 U+FE0F) and text presentations.
GLYPH_RE=$(printf '\u274c|\u26a0|\u2717|\u2718|\u2716|\U0001f6ab')
SCOPE=(README.md)
GLYPH_SCOPE=(README.md)

# Extra paths are scanned instead of README (launch drafts, PR bodies, posts).
# ponytail: same three rules apply to any public copy; per-channel rules are the
# channel's problem, not the guard's. Resolved BEFORE cd so a relative arg means
# what the caller's cwd says, and a missing/unreadable arg is an error, never a
# silent pass.
EXTRA=()
for a in "$@"; do
    [[ $a == -* ]] && continue
    p=$(readlink -f -- "$a" 2>/dev/null) || p=""
    if [[ -z $p || ! -f $p || ! -r $p ]]; then
        printf 'CLAIM_GUARD: %s — file not found or unreadable\n' "$a" >&2
        exit 1
    fi
    EXTRA+=("$p")
done
cd "$ROOT"
if [[ ${#EXTRA[@]} -gt 0 ]]; then SCOPE=("${EXTRA[@]}"); GLYPH_SCOPE=("${EXTRA[@]}"); fi

fail=0
err() { printf 'CLAIM_GUARD: %s\n' "$*" >&2; fail=1; }

scan() { # file list, regex, message, [exempt marker]
    local -n _files=$1
    local re=$2 msg=$3 exempt=${4:-} f hit
    local hits=()
    for f in "${_files[@]}"; do
        [[ -f $f && -r $f ]] || { err "$f — not found or unreadable"; continue; }
        mapfile -t hits < <(grep -naE "$re" "$f" || true)
        if [[ -n $exempt ]]; then
            # A claim explicitly marked held per docs/BOUNDARIES.md is a
            # labeled claim, not a bare one.
            mapfile -t hits < <(printf '%s\n' "${hits[@]}" | grep -va "$exempt" || true)
        fi
        for hit in "${hits[@]}"; do
            [[ -z $hit ]] && continue
            err "$f:$hit — $msg"
        done
    done
}

HELD='held pending raw data'
scan SCOPE "$METRIC_RE" "held performance number (docs/BOUNDARIES.md: E1 only, raw data not in-tree)" "$HELD"
scan GLYPH_SCOPE "$GLYPH_RE" "glyph negative about a third party; cite a source or delete the row"
scan GLYPH_SCOPE 'fleet signals' "mesh is disabled in production; do not claim fleet-derived enforcement"

# Perf units under docs/ get the same rule. docs/archive/** and
# docs/BENCHMARKS.md stay exempt: the record, not the pitch.
doc_files=()
while IFS= read -r f; do doc_files+=("$f"); done < <(
    find docs -name '*.md' -not -path 'docs/archive/*' ! -path 'docs/BENCHMARKS.md'
)
scan doc_files "$METRIC_RE" "held performance number (docs/BOUNDARIES.md: E1 only, raw data not in-tree)" "$HELD"

# Install pins must agree with the newest tag and with each other, in every
# page an installer reads. Uniqueness is checked even without tags: a fork
# with no tags still must not pin two versions.
check_pins() {
    local file=$1 pins n tags latest v
    pins=$(grep -oE -- '--version [0-9]+\.[0-9]+\.[0-9]+' "$file" | awk '{print $2}' | sort -u || true)
    n=$(printf '%s' "$pins" | grep -c . || true)
    [[ ${n:-0} -le 1 ]] || err "$file — $n distinct install versions pinned; pin one"
    if git rev-parse --git-dir >/dev/null 2>&1; then
        # sort ascending + tail: `head -1` closes the pipe and SIGPIPEs git at ~500 tags.
        tags=$(git tag --list 'v*' --sort=v:refname | tail -1)
        if [[ -n $tags ]]; then
            latest=${tags#v}
            while IFS= read -r v; do
                [[ -z $v ]] && continue
                [[ $v == "$latest" ]] || err "$file — install pins $v, newest tag is $latest"
            done <<<"$pins"
        fi
    fi
}
check_pins README.md
check_pins QUICKSTART.md

if [[ ${1:-} == --self-test ]]; then
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cp -r scripts docs README.md QUICKSTART.md "$tmp"/ 2>/dev/null || true
    printf '\n| Throughput | 95 653 eps |\n' >>"$tmp/README.md"
    if (cd "$tmp" && bash scripts/claim_guard.sh >/dev/null 2>&1); then
        echo "SELF-TEST FAIL: seeded eps claim passed" >&2
        exit 1
    fi
    # NBSP-separated unit must also be caught.
    printf 'Throughput: 95\u00a0pps\n' >"$tmp/nbsp.md"
    (cd "$tmp" && bash scripts/claim_guard.sh nbsp.md >/dev/null 2>&1) \
        && { echo "SELF-TEST FAIL: NBSP-separated pps passed" >&2; exit 1; }
    # A claim explicitly marked held per docs/BOUNDARIES.md passes.
    printf 'Throughput: 95\u00a0653 eps [held pending raw data]\n' >"$tmp/marked.md"
    (cd "$tmp" && bash scripts/claim_guard.sh marked.md >/dev/null 2>&1) \
        || { echo "SELF-TEST FAIL: marked held claim rejected" >&2; exit 1; }
    # A missing/unreadable arg must be an error, not a silent pass.
    (cd "$tmp" && bash scripts/claim_guard.sh does-not-exist.md >/dev/null 2>&1) \
        && { echo "SELF-TEST FAIL: missing file arg passed" >&2; exit 1; }
    # A real violation in the working tree must fail even in --self-test mode.
    [[ $fail -eq 0 ]] || { echo "SELF-TEST FAIL: working tree has live violations" >&2; exit 1; }
    echo "SELF-TEST PASS: clean tree clean, seeded claim + NBSP + missing arg caught"
    exit 0
fi

if [[ $fail -ne 0 ]]; then
    echo "claim_guard: FAIL — fix the lines above or drop the claim." >&2
    exit 1
fi
echo "claim_guard: PASS"
