# RamShield Invariant Stabilization Record

**Review date:** 2026-12-07  
**Repository:** `grep999/ramshield`  
**Code baseline:** `master` at `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`  
**Stabilization branch:** `audit/invariant-stabilization-2026-12-07`  
**Pull request:** [#119](https://github.com/grep999/ramshield/pull/119) (single-commit stabilization branch)  
**Scope:** canonical invariant inventory, current-source revalidation, evidence quality and stabilization gates.

## 1. Objective and rules

This pass stabilizes the invariant system; it does not redesign RamShield or claim a full implementation audit.

The canonical catalogue contains **329 stable IDs**:
- 271 module-local invariants;
- 31 operational/deployment/release invariants;
- 12 system-wide invariant groups;
- 15 cross-module transition contracts.

The catalogue was mechanically checked for this inventory: 329 ID rows, 329 unique IDs, no duplicate IDs. Prefix counts are recorded in `docs/INVARIANTS_CATALOG.md`.

Stable-ID rules:
1. Never renumber or reuse an ID.
2. Do not silently change an invariant's meaning or scope.
3. Split an invariant by retaining the parent as superseded and allocating new child IDs.
4. Every status belongs to an exact source SHA.
5. Documentation presence, a successful compile, or an unrelated test is not conformance evidence.
6. A failure at one transition must not be hidden by a later successful projection or a misleading result value.
7. Keep architectural ownership and existing data flow; make the smallest change that restores the contract.

## 2. Baseline reconciliation

The catalogue was originally assembled from an audit branch and a code baseline older than current master. Current master is `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This pass does not transfer historical finding statuses blindly.

The current tree at the reviewed SHA contains:
- 597 tracked blobs;
- 196 Rust files;
- 87 files under `scripts/`;
- 16 GitHub Actions workflow files;
- 22 existing canonical module/system/runtime invariant documents, plus the legacy `docs/INVARIANTS.md`.

The root library facade `src/lib.rs` is part of the production tree but had no invariant document on current master. This branch adds `src/INVARIANTS.md` and links it from the index, preserving the catalogue's 23-document/271-local-invariant inventory.

## 3. Current source findings

| Finding | Status | Invariants | Evidence and consequence |
|---|---|---|---|
| F-INV-010 — IPv6 prefix identity is lossy | VIOLATED | DET-008, CGN-001, CGN-002 | `subnet_scan.rs:314-330` ORs bit 16 into the upper 64-bit prefix. Prefixes `0x2001_0db8_0000_0000` and `0x2001_0db8_0001_0000` therefore map to the same preimage and same final key. Existing test `v6_subnet_key_injective` compares different values that do not exercise bit 16. In addition, `shm.rs:37,311-338` stores/compares only a 64-bit hash and does not retain the canonical prefix for collision resolution. |
| Cross-family namespace separation | IMPLEMENTED (narrow claim only) | CGN-003 | IPv4 packed inputs have bits 8–31 clear; IPv6 tagging sets bit 16. The same SplitMix64 finalizer is bijective, so these two pre-mixer input domains remain disjoint. This does **not** prove injectivity within IPv6 or make the 64-bit hash a collision-free identity. |
| F-INV-011 — XDP lookup error treated as absence | VIOLATED | ENF-017, XDP-008 | `xdp.rs:689-691` maps `m.get(...).is_ok()` and `unwrap_or(false)` to a boolean. Any operational lookup failure becomes “not present”. |
| F-INV-012 — XDP reconciliation partial publication and compile failure | VIOLATED | ENF-016, XDP-006 | `xdp.rs:937-945` publishes IPv4 before IPv6 enumeration finishes; an IPv6 error leaves mixed-generation counters. Aya iterator items are fallible, but the code destructures them as tuples, causing a compile-time type mismatch. |
| F-INV-013 — durable mesh mutation reported as uncommitted | VIOLATED | SYS-003, ENF-005, ENF-006, FLOW-008; MSH-010 requires further replay/ACK proof | `service/enforce.rs:601-615` sync-appends WAL before CRDT merge. Merge rejection returns `committed: false` although the WAL record is durable. The branch also returns a bare `EnforceResult` from an API returning `Result<EnforceResult, EnforcementError>`, causing a compile-time type mismatch. No claim is made here that replay repairs the discrepancy; that remains a proof obligation. |
| F-INV-014 — review pipeline can lose a failed gate | VIOLATED | OPS-027 | `review_pipeline.sh:20,60`: `run` mutates `FAIL`, but invocation through `| tee` runs the function in a subshell. Its failure accumulator does not reach the parent. The child shell also references `$ROOT` without exporting/passing it. A negative-control test is required. |
| F-INV-015 — quick-start installer accepts an unverified artifact | VIOLATED | OPS-004 | `install_simple.sh:64` downloads the release archive and extracts/installs it without checksum, signature or provenance verification. |

### Historical findings reconciled

- The former XOR-based cross-family collision finding is no longer accurate for current master: bit-16 tagging separates IPv4 and IPv6 pre-mixer domains. The current defect is instead loss of one IPv6 prefix bit due to OR tagging (F-INV-010).
- The old XOR arithmetic in the regression comment is wrong: `0x0018_0000_0000_0000 ^ 0x0006_0000_0000_0000 = 0x001e_0000_0000_0000`, not `0x0618_0000_0000_0000`.
- The former XDP enumeration `.unwrap_or(0)` path was changed to error propagation with `?`. That specific error-to-zero behavior is gone, but iterator handling does not compile, counter publication is non-atomic, and lookup errors are still swallowed. Do not close ENF-016/017 on the strength of the partial change.

## 4. Exact-SHA verification evidence

GitHub Actions for `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`:
- Main CI run: [47715298733](https://github.com/grep999/ramshield/actions/runs/47715298733)
- Review Pipeline: [47715298732](https://github.com/grep999/ramshield/actions/runs/47715298732)
- XDP network-namespace gate: [47715298659](https://github.com/grep999/ramshield/actions/runs/47715298659)
- Subnet stress gate: [47715298611](https://github.com/grep999/ramshield/actions/runs/47715298611)

Recorded result:
- Core-only tests: 1,084 passed, 0 failed, 15 ignored.
- Full workspace compilation/tests: fail before full suite completion.
- All-features compilation/check: fail.
- Strict Clippy: fail.
- Formatting check: fail.
- XDP network-namespace smoke: fail.
- Subnet stress: fail.
- Dependency audit, installer clean-room and workflow syntax: pass.

These are build/gate results for the exact source SHA. They do not prove or disprove every invariant in the catalogue.

## 5. Stabilization order

1. **Identity first:** replace the lossy IPv6 tag with a representation that preserves the full canonical identity. A 64-bit hash cannot be called collision-free over all IPv6 /64 prefixes. The SHM slot/reader contract must retain enough identity to detect collisions; update C and Rust together if the ABI must change.
2. **XDP observation:** make lookup absence distinct from map failure; use fallible iteration; compute both family counts before publishing either.
3. **Durable mesh result semantics:** represent WAL-durable/CRDT-rejected state as reconciliation-required; ensure replay deterministically repairs it; never report it as cleanly uncommitted.
4. **Gate truthfulness:** the stabilization branch removes the subshell/root-propagation defect and adds the catalogue validator to the review pipeline. The isolated shell negative-control passes; full pipeline validation remains pending.
5. **Operational artifact integrity:** make quick-start installation verify the exact artifact before extraction.
6. Re-run the exact full verification matrix after source stabilization, then update invariant statuses individually.

The support-tooling changes are `scripts/validate_invariant_catalog.py`, the narrow `scripts/review_pipeline.sh` gate correction, and `.github/workflows/invariant_catalog.yml`. No Rust, BPF or dataplane behavior has been changed. The isolated shell failure-semantics probe passed. The catalogue validator passed a synthetic positive fixture and rejected a duplicate-ID negative fixture; it has not yet been executed against an actual local checkout of this branch, and the complete review pipeline has not been run. The dedicated workflow is committed, but no workflow result is available yet.

## 6. Completion rule

This pass is a stable baseline and a source-grounded current finding register, not completion of the 329-invariant audit. The catalogue remains open until every ID has:
- an owner and exact current source path/symbol;
- every mutation and projection path;
- a stated linearization point where applicable;
- failure semantics for capacity, I/O, timeout, cancellation, crash and partial commit;
- a test or explicit human-owned proof obligation;
- a status tied to an immutable SHA;
- a residual-risk statement.

Only then may the relevant ID be marked IMPLEMENTED.
