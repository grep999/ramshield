> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 5, HEAD `02368628`):** BGP invariants 1,2,4,7,8,9 re-opened at source — flowspec rejects empty NLRI/zero components and validates lengths/order/prefix (`crates/ramshield-bgp/src/flowspec.rs:206-296,325-366`; RS-AUD-024 at `:353-355`); RTBH carries mandatory NEXT_HOP 0.0.0.0 (`rtbh.rs:71,90-91`); hold-time zero after OPEN and 1/2 rejection (`session.rs:127-141`). Invariants 3,5,6,10-15: **UNVERIFIED** here. Tests: `cargo test -p ramshield-bgp --offline` EXIT 0 (74+7+14+1+7+1+5+9+104+23+23+2+8 passed).

---

# ramshield-bgp — Invariants

**Meaning:** optional eBGP signaling for explicitly configured RTBH/FlowSpec. Not local packet filter, routing-table manager or proof upstream applied route.

**Modules:** `messages.rs` framing/update validation; `attributes.rs` path attributes; `flowspec.rs` NLRI; `rtbh.rs` RTBH construction; `fsm.rs` state machine; `session.rs` TCP/open/keepalive/hold; `config.rs` policy; `intel.rs` intent adapter.

## Local invariants
1. Parser follows RFC field ordering and checks all lengths before slicing/allocation.
2. UPDATE validation covers withdrawn routes, path attributes and announced NLRI.
3. Keepalive ticker is session-scoped, not reset by unrelated inbound traffic.
4. Negotiated hold time zero disables hold timer; pre-OPEN timeout is separate.
5. One absolute deadline governs logical message read; header/body/HMAC stages cannot each consume fresh timeout.
6. FSM transitions legal; malformed message cannot partially update advertised state.
7. IPv4 RTBH announcement includes mandatory NEXT_HOP and valid attributes.
8. FlowSpec NLRI requires valid nonempty match components.
9. Component ordering/operators/prefixes/lengths follow protocol constraints.
10. Every emitted rule dimension is bound to authorized intent; missing prefix/port/protocol binding is rejection, not wildcard.
11. Target binding immutable after authorization or fingerprint-bound.
12. FIFO/socket write != peer acceptance. Announced state advances only after configured speaker confirms acceptance or is marked pending.
13. Withdraw/reconnect is idempotent; stale announced state cannot suppress retry.
14. Custom HMAC trailer is explicitly non-standard, not TCP-AO/MD5.
15. Targets, ASNs, communities, lengths and timers are policy-validated.

## Transitions
Policy -> immutable PSF intent -> adapter validates exact rule -> codec -> session -> speaker/peer acceptance. Local Store/XDP truth is unaffected by BGP failure.

## Proof obligations
RFC fixtures, valid/invalid NLRI, zero hold, fragmented reads, keepalive under traffic, RTBH NEXT_HOP, empty/mismatched FlowSpec, route rejection/retry, reconnect/withdraw.


## Operational caveat
Source documents custom HMAC trailer as a work-in-progress non-standard framing convention. Do not describe it as interoperable TCP-AO or TCP-MD5.
