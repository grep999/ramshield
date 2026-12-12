> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 5, HEAD `02368628`):** Discovery invariants 2-4,13 re-opened at source — future windows rejected past trusted now + window seconds with saturating arithmetic (`crates/ramshield-discovery/src/ingest.rs:128,153`); counters saturating `:61-79,178-201`. Invariants 1,5-12,14: **UNVERIFIED** here. Tests: `cargo test -p ramshield-discovery --offline` EXIT 0 (above combined run).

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
