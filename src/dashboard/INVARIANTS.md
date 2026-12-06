> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

---

# src/dashboard — Invariants

**Meaning:** read-mostly operator surface. Mutations are authenticated, origin-checked, validated and routed through authoritative paths.

**Modules:** `mod.rs` routes/AppState/API/CSRF/config; `auth.rs` password/session/lockout/middleware; HTML/static UI; Engine snapshot.

## Local invariants
1. Views are projections; reads do not mutate Store/dataplane.
2. Admin routes require valid session and operation authorization.
3. CSRF compares complete origin: scheme, host and effective port.
4. Proxy headers trusted only from configured trusted proxies.
5. Body size limited before deserialization; password length before Argon2.
6. Argon2 concurrency, memory, iterations, parallelism and PHC parameters have hard ceilings and bounded waiters.
7. Lockout eviction cannot erase active source lockout under attacker churn.
8. Session TTL finite and cookie policy consistent.
9. Public health reveals minimum liveness/readiness only; detailed protection posture not public by default.
10. Config read redacts secrets; write rejects placeholder.
11. Config mutation validates candidate and reports live-applied vs restart-required; ArcSwap alone is not runtime apply.
12. Manual commands use bounded enforcement queue and report queued vs committed vs projected.
13. Dashboard and Prometheus share Engine-derived XDP freshness/health.
14. History/stream resources bounded.

## Transitions
operator -> auth/origin -> config validation or EnforceCommand -> Engine/enforcement; dashboard reads Engine snapshots and never infers BGP/mesh acceptance from local write.

## Proof obligations
scheme mismatch, proxy trust, missing session, secret redaction, reload semantics, body-before-parse, Argon2 limits, lockout churn, max session TTL and public health disclosure.
