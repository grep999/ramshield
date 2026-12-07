> **Current-version applicability (2026-12-07):** Carried forward to current `master` baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

---

# ramshield-discovery — Invariants

**Meaning:** passive learning from completed windows. It is not enforcement and cannot train on incomplete or future-dated samples.

**Modules:** `ingest.rs` batch/health/empty ingestion; `window.rs` window semantics; `metric.rs` profile identity; `stats.rs` estimators; `calendar.rs` workload/execution lifecycle; `lib.rs` retention/orchestration.

## Local invariants
1. Only completed valid windows train persistent profiles.
2. Window IDs align to declared time unit and are bounded relative to trusted now.
3. Future windows cannot advance watermarks, prune valid history or reserve unsealable pending entries.
4. Batch, health and empty ingestion enforce same future/alignment policy.
5. Retention and dedup share one monotonic frontier.
6. Metric/service/direction/cardinality dimensions are bounded.
7. Saturated estimators or insufficient clean observations return InsufficientData, never confident thresholds.
8. Profiles serialize and round-trip; map keys are representable by chosen format.
9. A window update is atomic; invalid later metric cannot leave earlier partial mutation.
10. Calendar transitions are complete: Overrun has explicit completion/abort path.
11. Existing execution ID update is allowed at capacity.
12. Actual duration means elapsed duration as documented, not only overtime.
13. Window-end/hour/retention arithmetic is checked.
14. Discovery cannot emit enforcement commands or mutate Store/XDP.

## Transitions
Telemetry -> ingest -> completed window -> bounded profile/stats -> optional advisory priors for detection/forecasting. Consumers respect maturity/confidence and do not treat insufficiency as normality.

## Proof obligations
Future injection through every ingestion route, rollover, retention, saturation/insufficient estimator, serialization, atomicity, Overrun->Completed, full-capacity update, duration semantics.


## Learning window contract
A sealed completed window is immutable training evidence. Corrections/retractions require explicit versioned correction semantics; they cannot silently mutate a sealed window while dedup and downstream profiles remain unchanged.
