> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 5, HEAD `02368628`):** General invariants §1-3 re-opened at source — authoritative chain WAL→Store→enforcement→XDP projection; mesh/BGP projections do not mutate local Store (enforcement/mesh invariant notes cycles 2-4 cross-reference). Invariants §4+: **UNVERIFIED** here. Tests: workspace EXIT 0 cycle 2; focused suites EXIT 0 cycles 3-5.

---

# General / Above-Module Invariants

Normative contracts governing relationships among all RamShield crates, binaries, workers, adapters, protocols and deployment integrations. A module may strengthen these rules, never weaken them. This document states required properties; it does not assert that the current implementation already satisfies them.

## 1. System identity and trust boundary
- Primary supported architecture: single-host userspace detection with optional XDP enforcement. The presence of mesh, BGP, CGNAT or analytics code does not by itself establish production support for distributed or upstream deployments.
- Detection is userspace logic. XDP is a packet-enforcement projection, not a second detector.
- A userspace decision, durable decision, Store record, XDP map entry, SHM rule, mesh replica and upstream route announcement are distinct facts.
- Malformed or unsupported packet input cannot become a block instruction. XDP parse failure is PASS. Protocol/control-plane validation failure rejects the message or operation.
- The system never reports a stronger protection posture than the currently active enforcement path supports.

## 2. Authority and ownership
Authoritative chain:
```
validated config -> WAL recovery/checkpoint -> Store + enforcement lifecycle
                                                -> projections:
                                                   XDP / SHM / mesh / BGP
```
- Store plus its durable WAL history are authoritative for local block lifecycle.
- Enforcement is the single writer for local block/unblock/CIDR mutations.
- XDP, CGNAT SHM, dashboard, metrics, BGP and remote mesh replicas are projections or consumers, not competing authorities.
- Detection, forecasting, IPC, native capture, mesh transport and BGP adapters submit bounded typed events/commands. They do not mutate kernel maps or authoritative Store directly.
- Projection failure cannot erase an authoritative decision. Rejected authoritative mutation cannot be reported committed because a projection accepted it.

## 3. Mutation lifecycle and result semantics
Every mutation distinguishes: Observed -> Validated -> Admitted -> Durably recorded (when WAL enabled) -> Authoritatively applied -> Projected -> Reported.
- `committed` means authoritative state committed, not merely queued, written to a FIFO, appended without required durability, or projected to XDP.
- Queue rejection must not leave cooldowns, dedup reservations or suppression markers that prevent retry.
- WAL append followed by Store/CRDT rejection requires explicit reconciliation; it is not a clean failure while a durable mutation remains.
- Projection failure after commit is committed-but-not-projected, with retry/reconciliation and degraded status.
- Idempotent duplicate application is successful no-op/AlreadyPresent, not generic rejection.
- Every side effect has an ordering and crash-recovery interpretation.

## 4. Identity and canonicalization
- IPv4 and IPv6 remain distinct across hashing, serialization, shared memory, map keys, metrics and replication.
- A lossy hash is an index hint, never a unique security identity; resolve collisions by comparing canonical full keys.
- CIDRs are canonical network prefixes with validated prefix length and normalized host bits.
- /0, maximum prefixes, mapped/unspecified addresses and boundary values have explicit semantics.
- Every cross-process ABI defines widths, alignment, endianness, version, clock domain and ownership.
- No narrowing cast silently wraps IDs, counts, timestamps, lengths or capacities.

## 5. Time and expiry
- Every timestamp declares unit and clock domain. Wall-clock epoch and monotonic time are not interchangeable.
- TTL is validated/clamped once at trusted admission. One canonical effective expiry is persisted, replayed, replicated, scheduled and projected.
- TTL cannot become permanent due to overflow, saturation, zero ambiguity or failed conversion.
- Expiry is a lifecycle transition reconciled across Store, TTL schedule, WAL, XDP, SHM and mesh according to ownership policy.
- Future timestamps are bounded before advancing retention, dedup, HLC or expiry frontiers.
- One absolute deadline governs a logical operation; resetting a full timeout for each read fragment cannot extend it indefinitely.

## 6. Boundedness
Every externally influenced queue, parser, cache, table, timer set, semaphore, retry loop and collection has a hard bound or explicit budget.
- Admission check and insertion are atomic with respect to the bound.
- Existing-key update is distinguished from new-key admission.
- Capacity is scoped to the actual resource: worker, family, map, peer or process.
- Eviction cannot silently erase active security state, lockouts, required cooldowns or replication tombstones.
- A u64 config limit cannot be packed into a narrower field without validation.
- Parser limits apply while reading, before unbounded allocation.
- Error/telemetry paths are bounded; attacker strings cannot create unbounded labels or malformed exposition.

## 7. Concurrency and snapshots
- Every authoritative transition has one linearization point.
- Check-then-insert, enumerate-then-remove and capacity-check-then-mutate are serialized or atomically reserved.
- No synchronous lock guard is held across `.await`.
- Snapshot creation/restore observes a coherent point across records, counters, indexes and WAL position.
- Failed restore leaves pre-restore state intact or forces clean rebuild; mixed old/new state is forbidden.
- Counters reflect actual state transitions, not attempts.
- Multi-lock ordering is documented.

## 8. Persistence and replay
- WAL LSNs are monotonic/continuous according to WAL contract; exhaustion is an explicit error, never wrap/saturation alias or panic.
- Successful sync establishes durability for all covered appends.
- Checkpoint LSN is durable, not future, and never regresses.
- Recovery is deterministic and idempotent.
- Snapshot validation is complete before mutation or restore is staged transactionally.
- Snapshot plus WAL tail after snapshot LSN reconstructs uninterrupted authoritative state.
- Replay seeds every derived counter/index using invariant-preserving paths.
- Recovery protocol limits are compatible with all retained state.

## 9. Cross-module transition contracts
| Producer -> consumer | Required contract |
|---|---|
| IPC/dashboard/native -> ingress types | authenticate where required; validate, bound and replay-protect before accepting |
| protocol -> IPC handlers | bytes become typed requests; key role authorizes operation class |
| detection -> enforcement queue | bounded, typed, evidence-backed command; queue rejection rolls back admission |
| forecasting -> enforcement queue | advisory only; same admission and retry semantics |
| enforcement -> WAL | persist canonical effective mutation before reporting durability |
| enforcement -> Store | one authoritative transition; indexes/counters update atomically |
| enforcement -> XDP | projection; distinguish insert, refresh, delete, absent and map error |
| detection -> CGNAT SHM | canonical family-aware identity, ABI version and expiry clock |
| enforcement -> mesh | causal mutation; distinguish applied/already-present/rejected; ACK only accepted state |
| policy -> BGP | exact authorized route intent; local write is not peer acceptance |
| modules -> metrics/dashboard | read-only observation; health reflects actual boundary |

## 10. Failure and health
- WAL recovery failure is fatal unless explicit volatile fallback is enabled and loss of durability is reported.
- Enforcement actor failure is fatal to the protection pipeline.
- XDP failure follows configured fallback policy; fallback is not equivalent to XDP.
- Mesh/upstream may degrade independently only when local protection remains intact and status exposes the loss.
- Metrics failure cannot corrupt enforcement.
- Process alive != pipeline ready. Readiness follows successful startup handshakes.
- Shutdown stops admission, drains or explicitly rejects queued work, final-flushes owned workers, joins them within bounds and releases resources.

## 11. Verification obligations
For each invariant: unit tests for transitions; property tests for identity/arithmetic/round-trip; concurrency tests for races; integration tests for handoffs; recovery tests comparing uninterrupted vs snapshot+replay; fault injection for false success/divergence; C/Rust ABI parity; CI on exact reviewed head. A helper test is insufficient if production caller uses different clocks, ordering, capacities or concurrency.

## 12. Change control
Changes to public types, serialized forms, WAL records, IPC frames, SHM layout, BGP encoding, mesh deltas, TTL, ownership or health must update owning module invariants, this cross-module contract where relevant, migration notes and regression/integration tests. Unresolved audit findings remain unresolved until code and tests demonstrate closure.
