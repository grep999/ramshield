> **Current-version applicability (2026-12-07):** Carried forward to current `master` baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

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
