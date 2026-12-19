#!/usr/bin/env bash
# R18 tier-check regression harness (temporary git repos, no cargo needed).
# Usage: bash scripts/tests/local_gate_test.sh
set -u
script="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/r18_tier_check.sh"
[[ -f "$script" ]] || { echo "missing $script" >&2; exit 2; }
pass=0; failn=0
ok()  { pass=$((pass+1)); echo "ok   $1"; }
bad() { failn=$((failn+1)); echo "FAIL $1"; }

new_repo() {
    local d; d=$(mktemp -d)
    ( cd "$d" && git init -q -b main && git config user.email t@t && git config user.name t )
    printf '%s' "$d"
}

seed_manifest() {
    local d=$1
    # unrelated baseline commit first, so HEAD~1 exists and the protected
    # files' own addition commit is not mistaken for the change under test.
    echo r > "$d/README.md"
    ( cd "$d" && git add -A && git commit -q -m base )
    mkdir -p "$d/docs/development" "$d/src" "$d/scripts"
    printf 'src/\nscripts/local_gate.sh\n' > "$d/docs/development/TIER_MANIFEST.txt"
    echo a > "$d/src/lib.rs"
    echo g > "$d/scripts/local_gate.sh"
    ( cd "$d" && git add -A && git commit -q -m seeded && git update-ref refs/remotes/origin/master HEAD )
}

commit() { ( cd "$1" && git add -A && git commit -q -m "$2" ); }

# expect_touch NAME REPO EXPECTED_SUBSTR
expect_touch() {
    local out rc
    out=$(bash "$script" "$2" 2>/dev/null); rc=$?
    if [[ $rc -eq 0 && "$out" == *"$3"* ]]; then ok "$1"; else bad "$1 (rc=$rc out=[$out])"; fi
}
expect_clean() {
    local out rc
    out=$(bash "$script" "$2" 2>/dev/null); rc=$?
    if [[ $rc -eq 0 && -z "$out" ]]; then ok "$1"; else bad "$1 (rc=$rc out=[$out])"; fi
}
expect_reject() {
    local out rc
    out=$(bash "$script" "$2" >/dev/null 2>&1); rc=$?
    if [[ $rc -eq 2 ]]; then ok "$1"; else bad "$1 (rc=$rc, wanted 2)"; fi
}

# 1. exact file match
d=$(new_repo); seed_manifest "$d"
echo x >> "$d/scripts/local_gate.sh"
expect_touch "exact-file-match" "$d" "scripts/local_gate.sh"

# 2. directory prefix, nested file (unstaged)
d=$(new_repo); seed_manifest "$d"
mkdir -p "$d/src/deep/nested"; echo x > "$d/src/deep/nested/file.rs"
expect_touch "prefix-nested-file" "$d" "src/deep/nested/file.rs"

# 3. staged only
d=$(new_repo); seed_manifest "$d"
echo y > "$d/src/staged.rs"; ( cd "$d" && git add src/staged.rs )
expect_touch "staged-only" "$d" "src/staged.rs"

# 4. clean commit touching protected path (vs previous commit)
d=$(new_repo); seed_manifest "$d"
echo z >> "$d/src/lib.rs"; commit "$d" "touch"
expect_touch "clean-commit-diff" "$d" "src/lib.rs"

# 5. deletion of protected file
d=$(new_repo); seed_manifest "$d"
rm "$d/src/lib.rs"
expect_touch "deletion-of-protected" "$d" "src/lib.rs"

# 6. rename OUT of protected dir: old path (deletion side) must be reported
d=$(new_repo); seed_manifest "$d"
( cd "$d" && git mv src/lib.rs moved.rs )
if [[ -n "$(bash "$script" "$d" 2>/dev/null | grep -x 'src/lib.rs')" ]]; then
    ok "rename-out-old-path-reported"
else
    bad "rename-out-old-path-reported ($(bash "$script" "$d" 2>/dev/null))"
fi

# 7. rename INTO protected dir: both sides handled, new path reported
d=$(new_repo); seed_manifest "$d"
( cd "$d" && git mv README.md src/readme.md )
expect_touch "rename-in-new-path" "$d" "src/readme.md"

# 8. unrelated change only: clean
d=$(new_repo); seed_manifest "$d"
echo q >> "$d/README.md"
expect_clean "unrelated-change-clean" "$d"

# 9. single commit, no parent (no origin/master, no HEAD~1): diff vs empty tree
d=$(new_repo); mkdir -p "$d/docs/development" "$d/src"; printf 'src/\n' > "$d/docs/development/TIER_MANIFEST.txt"; echo w > "$d/src/only.rs"; commit "$d" solo
expect_touch "no-parent-single-commit" "$d" "src/only.rs"

# 10. protected file unchanged in a clean commit of unrelated file: clean
d=$(new_repo); seed_manifest "$d"
echo u > "$d/other.txt"; commit "$d" other
expect_clean "clean-solo-unrelated" "$d"

# 11. malformed manifest entries rejected
for bad_entry in '/abs/path' 'src/*' 'src/../x' 'src/with space'; do
    d=$(new_repo); seed_manifest "$d"; printf '%s\n' "$bad_entry" >> "$d/docs/development/TIER_MANIFEST.txt"
    commit "$d" init
    expect_reject "malformed-entry[$bad_entry]" "$d"
done

# 12. manifest path that does not exist at HEAD rejected
d=$(new_repo); seed_manifest "$d"; echo "src/ghost.rs" >> "$d/docs/development/TIER_MANIFEST.txt"; commit "$d" init
expect_reject "missing-manifest-path" "$d"

# 13. manifest dir entry matching nothing rejected
d=$(new_repo); seed_manifest "$d"; echo "nothing/" >> "$d/docs/development/TIER_MANIFEST.txt"; commit "$d" init
expect_reject "empty-manifest-dir" "$d"

# 14. not a git repo fails closed (exit 2, never 0)
d=$(mktemp -d); mkdir -p "$d/docs/development"; cp /dev/null "$d/docs/development/TIER_MANIFEST.txt"
expect_reject "non-git-repo" "$d"

# 15. missing manifest exits 3 (caller skips)
d=$(new_repo); expect_clean_missing_rc=$(bash "$script" "$d" >/dev/null 2>&1; echo $?)
[[ "$expect_clean_missing_rc" -eq 3 ]] && ok "missing-manifest-rc3" || bad "missing-manifest-rc3 ($expect_clean_missing_rc)"

echo "----"
echo "passed=$pass failed=$failn"
[[ $failn -eq 0 ]]
