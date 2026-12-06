> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

---

# ramshield-detection — Invariants

**Meaning:** converts bounded observations into evidence-backed mitigation commands. It owns neither block state nor persistence/dataplane.

**Modules:** `batch.rs` aggregation; `bloom.rs` advisory filter; `pre_aggs.rs` bounded aggregation; `workers.rs` worker lifecycle; `merge.rs` rate integration; `rate_tracker.rs` EWMA/CUSUM/pulse; `subnet_scan.rs` subnet candidates; `mitigation.rs` policy/admission; `flush.rs` window closure/dispatch; `lib.rs` orchestration.

## Local invariants
1. Detection emits typed intents only; never writes Store/WAL/XDP.
2. Every queue, worker buffer, pre-aggregation map, pending mitigation map and subnet batch is bounded.
3. Capacity reservation and insertion are atomic; per-worker budgets are actually per-worker.
4. Measurement interval integrates exactly once; last completed bucket and last flush timestamps are distinct.
5. Empty flush does not advance or double-count an open measurement interval.
6. Event time is validated; future samples cannot poison windows.
7. Rate/threshold/time arithmetic is checked and config bounds prevent panic-abort.
8. IPv4/IPv6 subnet identities are family-aware and collision-safe.
9. Bloom is advisory; it cannot manufacture a block or prove absence where security requires certainty.
10. Relative threshold uses prior baseline; current sample cannot move its own threshold.
11. Maturity/consecutive evidence gates precede mitigation.
12. Cooldown/dedup reservation is committed only after queue admission; rejection rolls it back.
13. CGNAT shared-infrastructure flag reflects classification, not a hardcoded true.
14. SHM failure is visible and cannot claim successful publication.
15. Worker shutdown is owned; final flush occurs or loss is explicitly reported.

## Transitions
IPC/native -> ConnectionEvent -> bounded channel -> worker aggregation -> completed batch -> rate/subnet evidence -> maturity/policy -> mitigation admission -> EnforceCommand -> enforcement. Every handoff bounded; failed handoff cannot advance downstream state.

## Proof obligations
Overlapping flush intervals, duplicate/future timestamps, arithmetic extremes, per-worker budget, atomic capacity, queue rejection rollback, family collision, Bloom clear race, baseline self-influence, evidence maturity and worker final flush.


## Pipeline
ConnectionEvent -> bounded channel -> worker-local aggregation -> shared pre-aggregation -> completed batch -> rate/subnet evidence -> maturity/policy -> mitigation admission -> EnforceCommand. Each arrow is a bounded handoff; failed handoff cannot advance downstream state as consumed.
