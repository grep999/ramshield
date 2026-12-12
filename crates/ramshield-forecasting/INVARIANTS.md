> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 4, HEAD `02368628`):** Forecasting invariants 4-6, 8 re-opened at source — cooldown begins only after queue admission, queue-full does not count as dispatched (`crates/ramshield-forecasting/src/forecaster.rs:336,383` retain-on-admit + saturation comment; tests `mod.rs:181`); saturating time arithmetic (`forecaster.rs:117,247`, `lib.rs:155`). Invariants 1-3, 7, 9-10: **UNVERIFIED** here. Tests: workspace PASS cycle 2 (forecasting included).

---

# ramshield-forecasting — Invariants

**Meaning:** advisory model over detection history; it proposes candidates but cannot authorize or commit a block.

**Modules:** `models.rs` estimates; `hypothesis.rs` evidence; `forecaster.rs` evaluation/cooldown/dispatch; `lib.rs` worker integration.

## Local invariants
1. Forecast output is advisory; enforcement is sole commit authority.
2. Samples carry timestamps/window identity or are drained into a known bounded window; stale samples cannot be reinterpreted as current.
3. Idle/stale guard cannot leave old un-timestamped samples queued for later combination.
4. Cooldown begins only after enforcement queue admits command.
5. Queue rejection rolls back cooldown/dedup reservation.
6. Capacity pressure cannot clear all active cooldowns; preserve unexpired entries or reject new candidate.
7. Confidence, horizon and score are finite, bounded and calibrated; NaN/Infinity cannot trigger mitigation.
8. Model arithmetic and sample count are checked/bounded.
9. Model state has explicit retention/reset and cannot grow without bound.
10. Worker enablement/reload semantics are explicit.

## Transitions
Detection supplies aggregates/evidence -> forecasting emits candidate -> bounded enforcement queue -> enforcement decides/commits -> metrics distinguish forecast/admitted/rejected/committed.

## Proof obligations
Queue-full retry, cooldown saturation, stale queue across idle, invalid/nonfinite samples, extreme horizons, deterministic replay, worker lifecycle.


## Dispatch state machine
sample -> validate -> bounded model -> candidate -> reserve dispatch -> queue admission -> commit cooldown. Queue failure releases reservation.
