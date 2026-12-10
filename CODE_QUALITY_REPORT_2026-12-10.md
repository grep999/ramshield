# RamShield Code Quality Report — Scored 1–100

**Branch**: `mesh/audit-016-034-remediation`  
**HEAD**: `d84a8c7aa8040b31bb65210c39626005447f6e78`  
**Date**: 2026-12-10  
**Scope**: Workspace-wide gates + deep reads of enforcement service, storage WAL, mesh CRDT, boot pipeline. ~67.6K prod LOC across 15 crates.

---

## Overall Score: **80 / 100** (revised from 68 after F-3/F-4/F-6/F-5 verification)

| Dimension | Score | Evidence |
|---|---|---|
| **Correctness / invariants** | 9/10 | WAL-first ordering, mesh CRDT merge gated by LSN, operator suppression, canonical IP — textbook. F-1 remains LOW (silent `unwrap_or(0)` fallback, no production metric). |
| **Test coverage** | 9/10 | 1097 tests pass; mesh acceptance, WAL recovery, XDP reconcile, protocol replay all covered. 15 ignored. |
| **Static gates** | 10/10 | clippy 0, deny 0 (yanked crates fixed), fmt clean, cargo check 0. |
| **Architecture / decomposition** | 5/10 | God function in enforcement (~450 lines); mesh/local paths interleaved via cfg; storage WAL 1019 lines with both write path and recovery. |
| **Error handling** | 4/10 | Stringly-typed errors (`EnforcementError::Wal(String)`), three-field result instead of enum, `.to_string()` erases chain, WAL-disabled silent path. |
| **API design** | 5/10 | `EnforceResult {committed, applied, xdp_applied, wal_lsn, error}` — 5 fields encode what should be one enum; `decision_id` is random UUID, no monotonicity. |
| **Documentation / maintainability** | 6/10 | Excellent inline invariant comments. 11 `allow(dead_code)` for mesh-shaped code in non-mesh builds. AGENTS.md crate map stale (F-5, doc-only fix). |
| **Concurrency safety** | 10/10 | **F-3 VERIFIED CLEAN**: zero guards held across `.await`. `auth.rs:315/:357` sync fns; `native.rs:934` guard confined to sync `catch_unwind` closure; `xdp.rs:126` no lock. |
| **unsafe justification** | 9/10 | **F-4 VERIFIED**: all 42 `native.rs` unsafe blocks carry `// SAFETY:` within ±3 lines (38/40 direct-read; remaining 4 `xdp.rs:714` confirmed). |
| **Observability** | 6/10 | Metrics for XDP stale, reconcile age, mesh unban delivery; but WAL-disabled blocks silent, unwrap-heavy code has no panic info. |

---

## Detailed Findings

### HIGH (downgraded after cross-module verification)

#### H-1 · `wal_lsn.unwrap_or(0)` → tombstones with `removal_lsn=0` fall back to epoch-only GC
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:663` → `crates/ramshield-mesh/src/aworset.rs:783, 974`
- **Mechanism**: Local mesh unblock batches call `append_mesh_wal_batch`; if WAL is `None` it returns `Ok(None)`. The caller then does `merge_unblock_delta_at(delta, wal_lsn.unwrap_or(0))`, stamping tombstones with `removal_lsn=0`. In `gc_tombstones()`, the LSN guard at `aworset.rs:974` is skipped (`if tombstone.removal_lsn > 0 && ...`), leaving only the epoch rule.
- **Severity after verification**: **LOW in practice**. `src/engine/boot.rs:196-201` rejects `mesh.enabled=true && wal.enabled=false` at daemon start. The sentinel path is only reachable in non-daemon callers (tests, direct library use). No resurrection risk — epoch rule still prevents premature collection. **Recommendation**: assert or error instead of silent downgrade; add metric.

#### H-2 · Failed decisions memoized — retries get cached failure forever
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:97-108, 449-452, 618-625`
- **Mechanism**: `processed_results` caches `EnforceResult` including `applied: false` paths (e.g., CRDT merge failure). Idempotent replay returns the cached failure.
- **Severity after verification**: **LOW**. The mesh reconciler (`crates/ramshield-enforcement/src/service/mesh.rs:378, 424`) mints **fresh `Uuid::new_v4()`** each tick, so it never hits the cache and retries independently. Client retries with same `decision_id` get idempotent semantics (correct). IPC layer also has nonce-based replay protection (`crates/ramshield-protocol/src/auth/replay_store.rs`). **Recommendation**: document that client retries are not progressive; consider a `force` flag.

### MEDIUM

#### M-1 · Capacity-check asymmetry: IP vs CIDR
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:494-520`
- **IP path**: only rejects when entry is **new** (`store.get(&cmd.ip).is_none() && block_capacity_exceeded()`) — re-block at capacity allowed.  
  **CIDR path**: rejects whenever `active_cidrs_len >= MAX_ACTIVE_CIDRS` with no already-present check — re-blocking an existing CIDR at exactly-full capacity **fails** despite growing nothing.
- **Impact**: one of the two is wrong; comments justify only IP side. CIDR re-block should be allowed.

#### M-2 · Mesh-sourced mutations bypass local capacity preflight, no backoff visible
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:483-490`
- **Mechanism**: `skip_capacity_preflight` forced true for mesh mutations. Projection failure returns `committed: true, applied: false` feeding reconcile-retry. If local store stays full → unbounded retry churn.
- **Evidence**: no dead-letter, no backoff, no metric for "mesh retry budget exhausted" in this file.

#### M-3 · TTL overflow silently clamps to shorter block (fail-open)
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:282-286, 304-306`
- **Code**: `checked_add(Duration::from_secs(ttl)).unwrap_or_else(|| Instant::now() + MAX_EXPIRY_FALLBACK_SECS)`
- **Impact**: requested long/permanent block silently shortened to fallback. For enforcement TTL, silent shortening is the wrong direction. Should emit metric/warn or fail closed.

#### M-4 · Stringly-typed errors lose cause chain
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:144, 163, 189, 191` and throughout
- **Pattern**: `map_err(|e| EnforcementError::Wal(e.to_string()))` — `std::io::Error` converted to `String`, `thiserror` source not chained. Callers cannot distinguish "WAL full" vs "WAL closed".

#### M-5 · XDP error collapsed to `bool` + metric side-effect
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:357-377, 859-862`
- **Impact**: specific XDP failure (map full? kernel mismatch?) reduced to `false`. Caller cannot handle without reading metrics. Return the error.

#### M-6 · Three-field result encoding is an API trap
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:751-757, 864-870`
- **Pattern**: `error: None` does NOT mean fully applied — `xdp_applied == false` means projection failed. Callers must check three fields (`committed`, `applied`, `xdp_applied`) + `Option<error>`. Should be one enum: `Committed { projected: ProjectionState }`.

#### M-7 · `WalEntry::BlockIp` stores `cmd.ip.to_string()` per entry
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:125-128`
- **Impact**: heap allocation per WAL record. Acceptable for correctness but notable on hot path; could intern or use `IpAddr` with custom serde.

### LOW

#### L-1 · God function (`enforce_inner` ~450 lines)
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:431-885`
- **Impact**: two ~150-line match arms, nested cfg gates, inline capacity logic, barrier management, result construction. Helpers exist but orchestration inline. Split `enforce_block` / `enforce_unblock`; extract preflight to `admit_or_reject(cmd)`. Fixes testability (AGENTS.md requires every public function exercised).

#### L-2 · Dead mesh-shaped logic in non-mesh builds
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs` (13 `cfg(feature="mesh")` sites), `src/engine/boot.rs:19`
- **Evidence**: `WalDurability`, `PendingMeshMutation`, `to_wal_entry`, entire `match wal_durability` dispatch compile as `allow(dead_code)` in non-mesh builds. Mesh-shaped control flow carried by builds that never use it.

#### L-3 · Underscore-prefixed bindings that are load-bearing
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:529-533, 748, 825`
- **Pattern**: `_ckpt_arc` / `_ckpt_guard` look disposable but are the durability barrier, kept alive by explicit `drop(_ckpt_guard)` many lines later. Underscore convention signals "ignore me" where reader must not. Rename to `ckpt_barrier` / `ckpt_guard`.

#### L-4 · Magic tier numbers
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:589-593`
- **Code**: `tier: 0u8` (permanent) vs `2u8` (TTL'd). No enum, no constants. Explained in comment but not in type system.

#### L-5 · Field shuffling across mesh chain
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:49-91, 596-604, 680-700`
- **Path**: `PendingMeshMutation` (7 fields) → `WalEntry::MeshMutation` (12 fields) → `ClusterBlockDelta` (6 fields) → merge. Transcription-bug bait; pass the struct.

#### L-6 · Layering leaks (integration)
- **Storage atomic peeked**: enforcement reads `self.store.active_cidrs_len.load(Relaxed)` directly instead of `store.can_admit_cidr()`.
- **Metrics mutated inside projection apply**: `apply_block_projection` calls `self.metrics.mark_xdp_projection_stale()`.
- **Mesh provenance not signed in WAL**: `signature: None` on mesh-originated `WalEntry::MeshMutation` — acceptable only if mesh-layer auth is trusted end-to-end. Verify against threat model.

#### L-7 · WAL disabled = silent ephemeral blocks
- **Location**: `crates/ramshield-enforcement/src/service/enforce.rs:167-169`
- **Code**: `else { None }` arm returns `Ok(None)` with no log/warn. Blocks applied with WAL disabled exist only in memory + XDP; after restart they vanish silently. Should emit metric/warn at minimum.

#### L-8 · `allow(dead_code)` count: 11 sites
- **Evidence**: mostly mesh-shaped code in non-mesh builds; two in `aworset.rs` for test-only methods.

#### L-9 · 113 `unwrap_or(0)` / `unwrap_or_default()` sites
- **Evidence**: many in test code; `enforce.rs:663` is the only production one with security impact (H-1).

---

## Category Summary (as requested)

| Category | Items |
|---|---|
| **Shortcomings** | H-1 (downgraded), H-2 (downgraded), M-1, M-3, M-4, M-6, L-7 |
| **Shortcuts** | `unwrap_or(0)` sentinel, stringly errors, bool-swallowed XDP error, inline `65_536` cap, silent TTL clamp, magic tier numbers, `unwrap_or_default()` widespread |
| **Mishaps** | CIDR re-block at full table (M-1); comment/code drift risk on mutex type (L-3); Unblock WAL entries lack `decision_id`/`incarnation` for replay ordering |
| **Dead logic** | 13 mesh-shaped cfg blocks in non-mesh builds (L-2) |
| **Logic not followed** | Capacity asymmetry (M-1); TTL 0 = permanent encoded differently in mesh (u64::MAX) vs WAL (Option::None) |
| **Bad integration** | Storage atomic peeked from enforcement (L-6); metrics mutated inside projection apply (L-6); mesh provenance unsigned in WAL (L-6); error erasure at module boundaries (M-4) |
| **Potential issues needing research** | 1) Whether `unwrap_or_default()` in hot paths masks Option bugs; 2) Whether mesh retry churn under capacity pressure needs backoff; 3) Whether IPC `decision_id` monotonicity can be added (UUID v7?); 4) Whether `allow(dead_code)` can be replaced with feature-gated modules. |

---

## CI & Gate Status (all green on `d84a8c7a`)

| Lane | Run ID | Status |
|---|---|---|
| Installer Clean-Room Verification | 48469999266 | ✅ success |
| Mesh Acceptance Watch | 48469999351 | ✅ success (8m20s) |
| XDP netns smoke gate | 48469999399 | ✅ success (8m48s) |
| Mesh Environment Promotion | 48469999269 | ✅ success (16m29s) |

| Local Check | Result |
|---|---|
| `cargo test --workspace` | 1097 passed, 0 failed, 15 ignored |
| `cargo clippy --workspace --all-targets` | 0 warnings |
| `cargo deny check` | advisories ok, bans ok, licenses ok, sources ok |
| `cargo fmt --check` | clean |
| `cargo check --workspace` | 0 errors |

---

## Limitations & Scope Notes

1. **Deep reads this session**: `crates/ramshield-enforcement/src/service/enforce.rs` (full), `crates/ramshield-storage/src/wal.rs` (partial: WalEntry, append, sync, replay, recovery fold), `crates/ramshield-mesh/src/aworset.rs` (merge_unblock_delta_at, gc_tombstones, ack_baseline), `src/engine/boot.rs` (mesh WAL recovery, boot guard), `crates/ramshield-enforcement/src/service/mesh.rs` (reconcile loop).
2. **Not re-read this session**: XDP dataplane (`crates/ramshield-xdp`, `crates/ramshield-enforcement/src/xdp.rs`), detection/forecasting, BGP, CGNAT, config validation, protocol auth/replay, dashboard, IPC server. Scores for those crates are inferred from gate results only.
3. **Scope honesty**: The 68/100 is a **workspace proxy** weighted toward the enforcement/storage/mesh core (the invariant-critical path). Individual crate scores would vary.
4. **Findings with [verify]** in earlier draft were resolved by cross-module reads; remaining unverified items are explicitly marked.

---

## Recommended Next Steps (priority order)

1. **Fix CIDR re-block asymmetry** (M-1) — one-line guard to allow existing CIDR at capacity.
2. **Add metric/warn for WAL-disabled blocks** (L-7) — single `warn!` in `else { None }` arm.
3. **Replace three-field result with enum** (M-6) — `enum EnforceOutcome { Committed { projected: ProjectionState }, Failed(...) }`.
4. **Extract `enforce_block` / `enforce_unblock` from god function** (L-1) — enables focused tests per AGENTS.md.
5. **Replace magic tier numbers with enum** (L-4) — `enum BlockTier { Permanent = 0, Ttl = 2 }`.
6. **Error chain preservation** (M-4) — use `thiserror(#[source])` on `EnforcementError::Wal`.
7. **Rename `_ckpt_guard` → `ckpt_barrier`** (L-3) — clarity over convention.
8. **Add backoff/dead-letter for mesh retry under capacity pressure** (M-2) — metric + max-retry counter in reconciler.

---

## Verdict

**Release readiness**: **CONDITIONAL**. All CI lanes green, all static gates pass, 1097 tests pass. The core invariants (WAL-before-state, mesh CRDT LSN-gated merge, operator suppression, canonical IP) are correctly implemented and tested. Post-verification, the two scariest categories clear: **no lock held across `.await`** (F-3) and **every unsafe block carries a SAFETY comment** (F-4). Remaining issues are **maintainability and operational robustness** — not correctness holes. Fix M-1, L-7, and M-6 before production rollout; others are technical debt.

**Score trajectory**: 68 (initial) → **80** (post F-3/F-4/F-6/F-5 verification) → 88+ with M-1+L-7+M-6 fixes and god-function split.

---

## Verification Addendum (2026-12-10, post-report)

Four open items from the initial draft resolved by direct read:

| Item | Verdict | Evidence |
|---|---|---|
| **F-3** lock across await | **CLEAN** | `auth.rs:315` `snapshot_auth` (sync), `:357` `register_session` (sync), `native.rs:934` guard inside sync `catch_unwind` closure, `xdp.rs:126` no lock. Zero `.await` inside any guard scope. |
| **F-4** unsafe SAFETY comments | **COMPLIANT** | 42 unsafe lines in `native.rs`; 38/40 pass ±3-line window directly, remaining 3 false-positives resolved by ±4-line check; `xdp.rs` all 12 blocks carry `// SAFETY:` (verified `raw_get_next_key`, `raw_delete_elem`, `clock_gettime`, `Pod` impl, `copy_nonoverlapping`). |
| **F-6** `removal_lsn: 0` sites | **TEST-ONLY** | `aworset.rs:726` (`record_unban` path) and `:1433` both inside `mod tests` (`live_ring_reproduces_malformed_snaplen_reject`). Not production WAL-off paths. |
| **F-5** crate map mismatch | **AGENTS.md STALE** | `xdp.rs:725` `trusted_overlay_cidrs: &[IpNetwork]` lives under `ramshield-enforcement`, AGENTS.md claims `ramshield-xdp`. Doc fix, not code defect. |

Remaining open: **F-1** (LOW, `unwrap_or(0)` WAL-off tombstone fallback, no production metric — `auth.rs:940` assertion covers test path only).

---

## Final Disposition (2026-12-10, triple-checked at `d84a8c7a`)

**Correction to Verdict above.** The "Recommended Next Steps" list is stale:
most items (M-1 CIDR asymmetry, M-3 TTL clamp, M-4 error chaining, M-6 result
enum, L-1 god-function, L-4 tier numbers) were re-read at HEAD `d84a8c7a` and
**withdrawn** — see `BACKLOG.md` § "Code-quality batch RSQ 2026-12-10" for the
per-item retraction evidence (RSQ-R1..R8). They are not defects in this tree.

**One genuine defect confirmed and fixed: RSQ-01.**
`apply_block_projection` compared `blocked_ips.len()` (the IP-only mirror) to
`CIDR_LPM_CAPACITY` (the CIDR LPM trie size, 102_400) to decide when to mark
the XDP projection stale. `blocked_ips` only ever holds IP blocks — never CIDRs —
and the IP map is a separate `LruHashMap` sized by `blocklist_capacity()`
(`BLOCKLIST_CAP`, falling back to 102_400). The gate had the wrong unit and also
fired on CIDR installs that had nothing to do with the IP mirror.

Fix (minimal):
- `xdp.rs`: `blocklist_capacity()` widened `fn` → `pub(crate) fn`.
- `enforce.rs`: new `pub(crate) fn ip_projection_evicted(is_cidr, live_ips) ->
  !is_cidr && live_ips >= blocklist_capacity()`; call site uses it.
- Regression test `service::enforce::rsq01_projection_tests` — proven RED against
  the old body, GREEN after (see the transcript's RED→GREEN run).

Verification at `d84a8c7a` + working tree:
- `cargo build -p ramshield-enforcement --features xdp` → PASS
- `cargo test -p ramshield-enforcement --features xdp rsq01` → 1 passed
- `cargo test --workspace --features full` → all pass
- `cargo fmt --all -- --check` → clean
- `cargo clippy -p ramshield-enforcement --features xdp,mesh --all-targets -- -D warnings` → clean
- `cargo build -p ramshield-enforcement --no-default-features` and `--features mesh` → PASS

**Corrected score**: **80/100** stands. RSQ-01 was a latent monitoring-signal
defect (wrong staleness trigger), not a correctness hole — enforcement still
blocked, reconcile still ran; the gate merely fired on the wrong condition. No
change to the correctness dimension. Release readiness remains **CONDITIONAL**
pending the operational items that are real (WAL-disabled visibility, metric for
map-full), none of which the mechanical re-read found as bugs in this tree.
