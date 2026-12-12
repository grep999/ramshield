> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 2, HEAD `02368628`):** Enforcement invariants 4-9, 18 re-opened at source — ordering WAL-then-Store-then-projection with barrier (`crates/ramshield-enforcement/src/service/enforce.rs:443-904`), CIDR capacity preflight before journal (`:527-540`, `MAX_ACTIVE_CIDRS` via `ramshield_storage::Store`), fresh-vs-existing capacity split (`:503-515`). Invariants 1-3, 10-17, 19-20: **UNVERIFIED** here. Tests: `cargo test -p ramshield-enforcement --offline` PASS 45 exit 0 (cycle 1).

---

# ramshield-enforcement — Invariants

**Meaning:** single-writer coordinator for local security decisions; converts validated commands into authoritative durable lifecycle transitions, then projects state to dataplane.

**Modules:** `applier.rs` projection interface; `replay.rs` WAL reconstruction; `service/enforce.rs` block/unblock; `service/cidr.rs` CIDR; `service/expiry.rs` TTL; `service/mesh.rs` replication handoff; `service/run.rs` actor; `xdp.rs` map/reconcile; `lib.rs` ownership.

## Local invariants
1. One coordinator serializes local block/unblock/CIDR lifecycle mutations.
2. Validate and admit before irreversible side effects.
3. Canonical effective TTL is calculated once and reused in WAL, Store, timer, mesh and XDP.
4. WAL/Store/TTL/projection ordering is explicit and recoverable.
5. WAL append then Store rejection is reconciliation-required, not clean uncommitted failure.
6. committed means authoritative Store plus required durability, not queue acceptance or XDP success.
7. Projection failure after commit is committed-but-projection-failed with retry/reconcile.
8. CIDR admission failure propagates; XDP cannot mask absent Store state.
9. Existing-key update differs from fresh admission at capacity.
10. Unblock has explicit local-only or durable replicated semantics; no-dot removal is not silently volatile.
11. Mesh result distinguishes Applied, AlreadyPresent and Rejected.
12. Rejected mesh mutation cannot be ACKed; WAL/CRDT divergence is reconciled.
13. prepare_unban and concurrent merge have a linearization barrier.
14. TTL expiry does not create permanent operator suppression unless explicitly requested.
15. Suppression state is bounded, lifecycle-managed and restored if authoritative.
16. XDP counters equal actual occupancy; v4/v6 tracked according to separate map limits.
17. Map lookup error is not absence. Reconcile updates counters on inserts/deletes and accepts exact-capacity correct state.
18. Reconcile is idempotent and converges projection to Store.
19. Replay rebuilds counters, indexes and TTL schedule.
20. No synchronous mutex guard crosses await; shutdown drains/rejects deterministically.

## Transition state machine
Received -> Validated -> Admitted -> WAL recorded -> Store committed -> TTL armed -> Projection pending/applied -> Reported.
No jump from Received/Admitted to committed. Projection failure does not roll back authority.

## Transitions
Detection/forecasting submit EnforceCommand; dashboard enters same queue; WAL recovers authority; Store is live authority; XDP projection; mesh consumes causal deltas; metrics report stage-specific outcomes.

## Proof obligations
Queue full rollback, WAL-success/Store-failure recovery, capacity updates, CIDR failure, TTL clamp/replay parity, expiry/suppression, duplicate/rejected mesh delta, ACK, concurrent unblock/block, XDP counter-map parity, exact-capacity reconcile and replay parity.


## Commit result vocabulary
Use explicit outcomes: RejectedBeforeCommit, CommittedProjectionPending, CommittedProjected, AlreadyApplied and ReconciliationRequired. A bool meaning “state changed” must not be reused as operation success.
