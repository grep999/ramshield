#!/usr/bin/env bash
# Advisory strict-lint sweep. Surfaces latent panic sites, unchecked narrowing,
# unchecked indexing and undocumented unsafe in PRODUCTION code. Tests may unwrap.
# Not part of the blocking gate: review each hit, fix it or document the invariant.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
cargo clippy --workspace --locked --lib --bins -- \
  -W clippy::unwrap_used \
  -W clippy::expect_used \
  -W clippy::panic \
  -W clippy::unreachable \
  -W clippy::todo \
  -W clippy::unimplemented \
  -W clippy::indexing_slicing \
  -W clippy::cast_possible_truncation \
  -W clippy::undocumented_unsafe_blocks
