> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 5, HEAD `02368628`):** Metrics invariants 1,3 re-opened at source — metrics crate exposes counters/gauges with no Store/XDP mutation API in `lib.rs`; attempted/admitted/committed/projected/failed distinguished in prometheus emit under bounded labels (`prometheus.rs:91-169,229,275-303`); collection reads only. Invariants 2,4-12: **UNVERIFIED** here. Tests: `cargo test -p ramshield-metrics --offline` EXIT 0 (combined run cycle 5).

---

# ramshield-metrics — Invariants

**Meaning:** observational projections; metrics never become enforcement authority.

**Modules:** `counters.rs`; `types.rs`; `history.rs`; `cache.rs`; `system.rs`; `xdp_health.rs`; `prometheus.rs`; `lib.rs`.

## Local invariants
1. Metrics never authorize/commit/unblock or alter decision.
2. Each counter has one documented meaning and increments exactly at that lifecycle stage.
3. Attempted/admitted/committed/projected/failed/retried are distinct.
4. Gauges derive from coherent current state; stale values are marked.
5. Histories and label cardinality bounded.
6. Attacker IPs/error strings/reasons cannot create unbounded Prometheus series.
7. HELP/TYPE/value escaping follows exposition grammar including backslash/newline.
8. Cache invalidation follows source mutation; freshness is explicit.
9. Missing source is unavailable/unknown, not zero where zero implies healthy.
10. Collection failure does not fail enforcement.
11. XDP freshness is Engine-derived and same in dashboard/Prometheus.
12. Units and conversions explicit/overflow-safe.

## Transitions
Producers report lifecycle stages -> metrics aggregate -> Engine computes health -> dashboard/Prometheus expose same status. Metrics never infer peer acceptance from local write.

## Proof obligations
Counter exactness/concurrency, bounded history, cache invalidation, cardinality, exposition escaping, stale-vs-zero and dashboard parity.
