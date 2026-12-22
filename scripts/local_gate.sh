#!/usr/bin/env bash
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Local gate — must remain a SUPERSET of CI (docs/development/CODE_QUALITY_CONTROL.md §3).
# Law: no push / PR update / "done" claim before this exits 0 on the shipped tree.
# Fast-fail; first red gate wins. CI check added => extend this script in the same commit.
set -uo pipefail
cd "$(dirname "$0")/.."
fail() { echo "GATE FAIL [$1]"; exit 1; }

# 0. Toolchain parity — rust-toolchain.toml is the contract (§5).
#    Guards against an accidental local override. NOTE: CI clippy jobs that
#    run `dtolnay/rust-toolchain@stable` lint with a NEWER toolchain than the
#    pin and can emit lints the pin does not know (see doc §5, rows 16/18).
#    Owner-gated fix: point those jobs at rust-toolchain.toml too.
want=$(awk -F'"' '/^channel/{print $2}' rust-toolchain.toml)
have=$(rustup show active-toolchain | awk '{print $1}')
if [[ "$have" != "$want"* ]]; then
    echo "GATE FAIL [toolchain] active $have != pinned $want — rustup override or bump the pin deliberately"
    exit 1
fi
echo "[ok] toolchain $have == pinned $want"

# 1. Formatting, whole tree (§5, row 14).
cargo fmt --all --check || fail "fmt"

# 2. Clippy at CI strength — warnings enforced (§5, row 15).
cargo clippy --workspace --locked --all-targets -- -D warnings -A clippy::pedantic \
    || fail "clippy-default"

# 3. Clippy ALL features — `full` excludes mesh+bgp (§5, rows 19/…).
cargo clippy --workspace --locked --all-features --all-targets -- -D warnings \
    || fail "clippy-all-features"

# 4. All-features compile check (backlog.yml parity).
cargo check --workspace --locked --all-targets --all-features || fail "check-all-features"

# 5. The repo's own verify command.
make test || fail "make test"

# 5b. XDP-gated tests visible to the gate (RSQ-01 blind spot).
cargo test --workspace --features xdp || fail "test-xdp"

# 6. Meta-guards for touched crates — guards on shipped artifacts are not
#    optional tests (§5, row 17). Cheap: run the readme_claims suite of any
#    crate whose README or test count the worktree touched.
touched_crates=$(git diff --name-only HEAD 2>/dev/null; git diff --cached --name-only 2>/dev/null) || true
for crate in $(echo "$touched_crates" | grep -oE 'crates/[a-z0-9-]+' | sort -u | sed 's|crates/||'); do
    if [[ -f "crates/$crate/tests/readme_claims.rs" ]]; then
        cargo test -p "$crate" --test readme_claims || fail "readme_claims:$crate"
        echo "[ok] readme_claims $crate"
    fi
done

# 7. R18 tier-path enforcement (docs/development/LOAD_BEARING_SURFACES.md):
#    touched Tier 0-1 surfaces are named loudly, and a COMMIT touching them
#    must name the preserved invariant (`preserves:` in the message, R2).
tier_manifest="docs/development/TIER_MANIFEST.txt"
if [[ -f "$tier_manifest" ]]; then
    # F-001 + R18 hardening: prefix matching, no-renames (delete+add both
    # sides of a rename appear), fail-closed on git failure and on a
    # malformed manifest. Extracted to scripts/r18_tier_check.sh so a
    # temporary-repo harness can regression-test it directly.
    touched_tier=$(bash "$repo_root/scripts/r18_tier_check.sh" "$repo_root")
    r18_rc=$?
    if [[ $r18_rc -eq 2 ]]; then
        fail "R18: tier check failed closed (malformed manifest or git path collection error)"
    fi
    if [[ -n "$touched_tier" ]]; then
        echo "[tier] R18 load-bearing surfaces touched:"
        echo "$touched_tier" | sed 's/^/       /'
        head_commit=$(git log -1 --format=%B 2>/dev/null)
        dirty=$(git status --porcelain 2>/dev/null | wc -l)
        if [[ "$dirty" -eq 0 && "$head_commit" != *preserves:* ]]; then
            fail "R18: commit touches Tier 0-1 surfaces without 'preserves: <invariant>' in its message"
        fi
        if [[ "$dirty" -ne 0 ]]; then
            echo "[tier] R2 reminder: the commit for these changes must carry 'preserves: <invariant>'"
        fi
    fi
fi

# 8. R18 harness: the tier checker's own regressions must stay green.
bash "$repo_root/scripts/tests/local_gate_test.sh" >/dev/null 2>&1 || fail "R18 harness"

echo "GATE PASS — tree is shippable"
