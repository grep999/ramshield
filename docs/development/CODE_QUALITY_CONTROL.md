# Code Quality Control

Owner-issued after PR #122 (2026-12-16). Every statement below is grounded in
an incident from that PR. This document is law for every future change to this
repository, agent- or human-authored.

## 1. Incident inventory — what actually shipped broken

| # | Artifact | Defect | Found by | Prevented locally by |
|---|----------|--------|----------|----------------------|
| 1 | `src/dashboard/static/index.html` | TDZ ReferenceError: `start` used before `const start` — chart dead for every draw with ≥2 samples | deepseek review | `node --check` on the inline script (one command, zero deps) |
| 2 | `scripts/rollback_drill.sh` | restore-copy failure fell through to `exit 0` with the host down | deepseek review | executing the failure branch once (shellcheck or a 5-line drill under a fake PREFIX) |
| 3 | `src/engine/boot.rs` test | corruption at the LAST segment byte can land in the tail the WAL skips — `expect_err` flaky | deepseek review | adversarial read of own test: "what input makes this flaky?" |
| 4 | `crates/ramshield-cgnat/src/shm.rs` test | seqlock check `seq1==seq2` passes when BOTH are odd (writer mid-write) | deepseek review | same |
| 5 | `crates/ramshield-enforcement` test | assert message arg re-locked a mutex held by the scrutinee — failure path DEADLOCKS instead of reporting | deepseek review | executing the failing assertion once |
| 6 | `crates/ramshield-mesh` F-07 corpus | random inputs provably cannot reach the MAX_FRAME rejection — a no-op impl passes the whole suite | deepseek review | the mutation question (§7) |
| 7-13 | assorted | bare `is_err()`, vacuous `data[19..].all()`, unused binding, tautological assert, comment contradicting assert, count drift, missing bounds guard | deepseek review | §7 |
| 14 | CI round 1 | `cargo fmt --check` failed on boot.rs | CI A-030 | `cargo fmt --all --check` (I ran per-crate fmt) |
| 15 | CI round 2 | `ramwal` dead_code (`is_err` field, unused oracle fn) | CI Clippy | clippy with `-D warnings` (I ran without it) |
| 16 | CI round 3 | `% 2 == 0` → `is_multiple_of` lint | CI Clippy (newer toolchain) | clippy with CI's toolchain |
| 17 | CI round 4 | storage README claims 63 tests, crate has 64 | CI Test | running the crate's own `readme_claims` guard test |
| 18 | CI round 5 | `chunks_exact` → `as_chunks` lint | CI Clippy | same as 16 |
| 19 | CI rounds 6-7 | **`mesh_payload` was never valid Rust under `--features mesh`** (`as_object_mut()` on an immutable binding) | CI Clippy all-features | `cargo clippy --all-features` — CI's own comment in `ci.yml` says: "all-features adds mesh + bgp, which `full` does not include" |

Six CI round-trips. Every single row is locally preventable with a command
that already existed.

## 2. Root cause — the common denominator

> **Every unit of work was verified against a gate weaker than the gate that
> would actually judge it.**

Three mechanisms produced that gap, and one culture produced the test junk:

1. **Narrow feature matrix.** Local verification ran `--features full`. The
   tree's own docs say `full` excludes `mesh` and `bgp`. Any `#[cfg(feature)]`
   code I touched was therefore never compiled before being committed.
2. **Toolchain drift.** The repo pins `nightly-2026-08-29`; CI lints with a
   newer compiler whose clippy knows lints the local one does not
   (`manual_is_multiple_of`, `chunks_exact_to_as_chunks`).
3. **Gate strength mismatch.** Locally: `cargo clippy` (warnings shown,
   ignored) and `cargo fmt -p <crate>`. CI: `-D warnings` and `fmt --all`.
4. **Guard tests treated as optional.** `readme_claims` exists precisely to
   catch count drift; I added a test and did not run the guard.
5. **Success-path-only execution.** The deadlock assert, the rollback exit
   path, the seqlock race — all live on paths that only execute on failure or
   under contention. Nothing I shipped exercised them.
6. **Tests authored to be green, not to be falsifiable.** An independent
   reviewer found nine defects in one pass over work that had already passed
   its own review. That ratio is the definition of self-review theater.

## 3. The Law

**No push, no PR update, no "done" claim until `scripts/local_gate.sh` exits 0
on the exact tree being shipped.**

The local gate must remain a strict superset of CI. When CI grows a check,
the same commit that adds the CI check extends `local_gate.sh`. A local gate
that lags CI is the root cause of this document, dressed up as a script.

## 4. The gate

`scripts/local_gate.sh` runs, in order, fast-fail:

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --locked --all-targets -- -D warnings -A clippy::pedantic`
3. `cargo clippy --workspace --locked --all-features --all-targets -- -D warnings`
4. `cargo check --workspace --locked --all-targets --all-features`
5. `make test` (the repo's own verify command)
6. Toolchain guard: fails if the active rustup toolchain is not the one
   pinned in `rust-toolchain.toml` — the pin exists so this drift cannot
   happen; the guard enforces the pin's purpose locally. Known residual gap:
   CI clippy jobs that request `@stable` lint with a toolchain newer than the
   pin and can emit lints the pin does not know (rows 16, 18). Owner-gated
   fix: point those jobs at the pin as well.

Cost: minutes. The six CI round-trips cost over an hour of wall time plus the
owner's attention. The gate is cheaper every single time.

## 5. Rules per failure class

**Feature matrix (rows 19, 7-class).** Touched a `#[cfg(feature = ...)]`
block? `cargo check --features <that-feature>` is part of the edit, not part
of review. `full` is not "everything"; the name lies, the manifest doesn't.

**Toolchain (rows 16, 18).** `rust-toolchain.toml` is the contract. If your
shell toolchain differs, the gate fails before anything else runs. Bump the
pin deliberately, then re-run the full gate (the pin's own comment says so).

**Gate strength (rows 14, 15).** Warnings shown are not warnings enforced.
`-D warnings` or it did not pass.

**Meta-guards (row 17).** `readme_claims`, `readme_template`,
`readme_protocol` are guards on shipped artifacts, not ordinary tests. If a
commit adds a test, moves a path, or edits a README, those guards run for the
touched crates as part of the edit.

**Failure paths (rows 2, 5).** Every new error branch, assert message, or
recovery path must execute at least once before it ships. An assert that has
never failed is an untested assert. If executing it is hard, that is a design
finding, not a reason to skip.

**Shell and embedded script (rows 1, 2).** Shell gets `bash -n` plus the
failure branch run; JS/HTML embedded script gets `node --check` on the
extracted script. Both take seconds.

## 6. Definition of Done (checklist — all boxes or it is not done)

- [ ] `scripts/local_gate.sh` exit 0 on the shipped tree
- [ ] Every new `#[cfg]` path compiled with its feature on
- [ ] Every new failure branch executed once
- [ ] README/meta-guard counts updated in the same commit as the change that
      invalidates them
- [ ] Each new test answers: *what mutation does this kill?* If no answer:
      delete it or fix it (§7)
- [ ] Commit message claims match the diff (the reviewer checks this; so
      should the author)

## 7. Test authorship standard

A test earns its place by naming the implementation defect it would catch.
Concretely, before writing it, answer:

- "If `step()` were a no-op, would this fail?" If no, the test is decoration.
- "If the error kind changed, would this fail?" `is_err()` alone fails only
  when nothing is thrown away — pin the kind.
- "If the boundary moved by one (65_536 vs 65_537), would this fail?"
  Boundary tests must put the boundary on both sides.
- "If the comment and the assert disagree, which is right?" They must agree;
  the comment cites the math.

The zero-input smoke test, the bare `is_err()`, the tautological assert, and
the vacuous slice are the four recurring shapes of a test that exists to be
counted, not to protect anything. This repository has had all four.

## 8. Review economics

Independent adversarial review (deepseek lanes) found 9 defects in ~27
commits — a defect rate of roughly one in three commits, all in
already-self-reviewed work. Conclusion, not complaint: **self-review of
one's own fresh work has a measurable false-negative rate near 100% for
semantic defects.** The batch loop stays: author → independent review lane →
verify every file:line claim at HEAD → fix → gate. "Verified at HEAD" is the
step that matters; a review finding taken on faith is a rumor.

## 9. Standing order

The next PR that needs more than one CI round-trip for a failure class listed
in §1 is a process failure, not bad luck. Fix the gate, not the symptom.
