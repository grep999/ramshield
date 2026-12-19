#!/usr/bin/env bash
# R18 tier-path check (F-001 + gate hardening).
# Usage: bash scripts/r18_tier_check.sh [repo_root]
# Prints touched Tier 0-1 paths (one per line) to stdout, exit 0.
# Exit 2: invalid/malformed manifest or incomplete git path collection.
# Exit 3: manifest missing (callers decide; local_gate only invokes when present).
set -u
repo="${1:-$PWD}"
cd "$repo" || exit 2
manifest="docs/development/TIER_MANIFEST.txt"
[[ -f "$manifest" ]] || exit 3
git rev-parse --git-dir >/dev/null 2>&1 || { echo "R18: not a git repository: $repo" >&2; exit 2; }

# --- validate manifest (fail closed) -----------------------------------------
while IFS= read -r entry || [[ -n "$entry" ]]; do
    [[ -z "$entry" || "$entry" == \#* ]] && continue
    case "$entry" in
        /*|*..*|*\**|*\?*|*\[*|*" "*|*"	"*)
            echo "R18: invalid manifest entry: '$entry'" >&2
            exit 2
            ;;
    esac
    if [[ "$entry" == */ ]]; then
        # Validate against HEAD's tree, not the index/worktree: a staged
        # rename OUT of the directory must not invalidate the manifest check.
        if [[ -z "$(git ls-tree -r --name-only HEAD -- "$entry" 2>/dev/null)" ]]; then
            echo "R18: manifest dir entry matches no tracked path at HEAD: '$entry'" >&2
            exit 2
        fi
    else
        if ! git cat-file -e "HEAD:$entry" 2>/dev/null; then
            echo "R18: manifest entry not present at HEAD: '$entry'" >&2
            exit 2
        fi
    fi
done < "$manifest"

# --- collect changed paths (fail closed) -------------------------------------
EMPTY_TREE=4b825dc642cb6eb9a060e54bf8d69288fbee4904
base=$(git merge-base HEAD origin/master 2>/dev/null || true)
if [[ -z "$base" ]]; then
    base=$(git rev-parse -q --verify 'HEAD~1' 2>/dev/null || true)
fi
if [[ -z "$base" ]]; then
    # Single commit / shallow: diff against the empty tree, never skip.
    base="$EMPTY_TREE"
fi

changed=""
add_paths() {
    local out
    out=$( "$@" 2>/dev/null ) || {
        echo "R18: git path collection failed: $*" >&2
        exit 2
    }
    changed+="$out"$'\n'
}
add_paths git diff --name-only --no-renames HEAD
add_paths git diff --cached --name-only --no-renames HEAD
add_paths git diff --name-only --no-renames "$base" HEAD
# Untracked-but-not-ignored files: a new file dropped into a protected
# directory is a change even before `git add`.
add_paths git ls-files --others --exclude-standard

printf '%s\n' "$changed" | sort -u | while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    while IFS= read -r entry || [[ -n "$entry" ]]; do
        [[ -z "$entry" || "$entry" == \#* ]] && continue
        if [[ "$entry" == */ ]]; then
            [[ "$f" == "$entry"* ]] && { printf '%s\n' "$f"; break; }
        else
            [[ "$f" == "$entry" ]] && { printf '%s\n' "$f"; break; }
        fi
    done < "$manifest"
done | sort -u
