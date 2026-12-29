> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 2, HEAD `02368628`):** Mesh invariants 5-6, 14 re-opened at source — combined entries+tombstones recovery cap with new-key-only admission (`crates/ramshield-mesh/src/aworset.rs:371-419`, `MAX_RECOVERY_ENTRIES`), invalid origin identity rejected (`node_id==0`/nil incarnation `:380-382`). Invariants 1-4, 7-13, 15: **UNVERIFIED** here (bool merge result still conflates duplicate/reject — CF-04 open). Tests: `cargo test -p ramshield-mesh --test mesh_fault_injection` PASS 4 x3 cycle 1.

> **2026-12-29 revalidation (landed `d5fd91d1`):** CF-04 closed at source: `merge_delta` / `merge_delta_reserved` return `MergeOutcome` (`Applied`, `AlreadyPresent`, `NoChange`, `Rejected`); the enforcement ACK gate fails closed on `Rejected` and `NoChange` (durable-but-unapplied; reconcile required), while `Applied`/`AlreadyPresent` remain acknowledgeable. Admission reservation remains single-lock under `mutation_lock` and `reserved_entries` is counted in `occupied_capacity()`, so a competing plain merge is refused at the ceiling while a reservation is live (tests: `merge_outcome_distinguishes_applied_already_present_no_change_and_rejected`, `tombstoned_key_reblock_cannot_exceed_combined_recovery_capacity`, `competing_reservation_busy_prevents_wal_crdt_divergence`, `stale_block_dominated_by_tombstone_is_not_projected`, `mesh_restore_accepts_duplicate_and_superseded_block_mutations`). Invariants 5-6 re-verified at source; the rest remain `UNVERIFIED` here.

---

# ramshield-mesh — Invariants

**Meaning:** optional distributed replication. CRDT/transport coordinate peers; they do not replace local authority or directly mutate kernel maps.

**Modules:** `aworset.rs` dots/tombstones/merge; `hlc.rs` hybrid clock; `condition_sync.rs` sync state; `transport.rs` auth/framing/ACK/recovery; `lib.rs` handles/lifecycle.

## Local invariants
1. Every block dot has stable origin/counter; tombstone causally names removed dots.
2. Merge is associative, commutative and idempotent for valid deltas.
3. Result distinguishes Applied, AlreadyPresent/NoChange and Rejected.
4. Wire, public merge and snapshot validation reject same invalid identity/counter/expiry.
5. Existing-key updates are allowed at capacity if cardinality does not grow.
6. Combined live entries+tombstones capacity enforced atomically in every insertion path.
7. Retained state fits maximum full-recovery snapshot/frame limits.
8. Tombstone GC has explicit peer membership/ack frontier and bounded offline-peer reset policy.
9. ACK emitted only after receiver durably/authoritatively accepts state under protocol.
10. WAL append then rejected CRDT merge cannot be ACKed as applied; reconcile discrepancy.
11. Unblock is causally complete against concurrent merges; enumeration/removal has linearization point.
12. HLC values bounded; max restored value cannot overflow next epoch.
13. Sender/receiver recovery limits agree; every retained state representable or compacted.
14. Authentication, replay, peer identity and message-size bounds checked before merge.
15. Mesh failure is visible as degraded replication; local protection remains Store/enforcement.

## Transitions
Local enforcement commit -> mesh delta. Inbound peer frame -> authenticate -> decode/validate -> WAL as policy requires -> CRDT merge -> local enforcement/reconcile -> ACK cursor. ACK is receiver-state assertion, not socket-delivery assertion.

## Proof obligations
CRDT algebra, duplicate delivery, update-vs-insert cap, tombstone flood, offline peer, recovery cap, max HLC, invalid snapshot, concurrent block/unblock, WAL-success/merge-reject and ACK cursor.


## Tombstone convergence contract
Combined live-entry+tombstone state must remain within full-recovery representable bounds. Offline peers transition to explicit reset/reseed policy; they cannot force unbounded tombstone retention or be falsely marked converged.
