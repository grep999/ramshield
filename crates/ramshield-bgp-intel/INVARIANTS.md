> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-12 RS-CUR-04 closure (cycle 9, HEAD `ab5c3a82`):** Intent::new now derives `decision_id` from ALL materially relevant fields — target, effect/collateral/churn/cost, efficacy posterior (tags 8/9), score, confidence, entropy, expiry — via a tagged FNV-1a digest (tags 1-13, `intent.rs:60-87`). `Intent::matches` compares `efficacy` through `same_efficacy` (mean+variance equality, `intent.rs:27-29,130`) so a changed efficacy posterior cannot match while other fields stay equal. Verified: `cargo test -p ramshield-bgp-intel --locked` PASS (6+9+0 tests). Remaining rows UNVERIFIED per §5.
> **2026-12-11 F-06 revalidation (cycle 5, HEAD `02368628`):** BGP-intel invariant 6,7,10 re-opened at source — intent binds target/scope/expiry/action, fingerprint covers all security fields including expiry (`crates/ramshield-bgp-intel/src/intent.rs:4,22,43,52,65,83-84,159-163` tests `intent_expires_and_matches`); no I/O/clock in module. Invariants 1-5,8,9,11: **UNVERIFIED** here. Tests: `cargo test -p ramshield-bgp-intel --offline` EXIT 0 (above combined run).

---

# ramshield-bgp-intel — Invariants

**Meaning:** Prefix Strain Field analytical core. Consumes bounded observations and emits Decision plus evidence-bound expiring Intent. No protocol I/O, WAL, Store or dataplane mutation.

**Modules:** `observation.rs` evidence; `field.rs` nodes/edges/strain; `efficacy.rs` Beta posterior; `decision.rs` action selection; `intent.rs` target binding/fingerprint; `lib.rs` API.

## Local invariants
1. Observations, weights, confidence, posterior parameters and derived strain are finite and in declared ranges.
2. NaN/Infinity rejected before arithmetic or mutation.
3. Batch observation atomic; invalid later node cannot leave earlier nodes modified.
4. Field dimensions, node indices, edges and work bounded.
5. Decision deterministic for same field/config/evidence snapshot.
6. Decision is not authorization; Intent binds exact target, scope, expiry and allowed action.
7. Prefix/ports immutable after authorization; missing binding is not wildcard permission.
8. Fingerprint covers all security-relevant fields including target, action params, efficacy, expiry and evidence identity.
9. Decision ID includes every field whose change materially changes decision.
10. Expired intent cannot be reused/implicitly renewed.
11. No BGP encoding, socket, FIFO, XDP, WAL or Store operation.

## Transitions
Validated analytics -> Observation -> Field -> Decision -> bound Intent -> BGP adapter revalidates fingerprint/target -> protocol object. Peer acceptance remains external.

## Proof obligations
Nonfinite/extreme weights, invalid-node atomicity, posterior boundaries, deterministic decision, fingerprint mutation matrix, target rebind, missing binding, expiry and adapter parity.


## Authorization separation
Field/Decision are analytical. Only explicit immutable target-bound unexpired Intent crosses to BGP adapter. Adapter revalidates fingerprint and every emitted rule dimension at use time.
