> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 4, HEAD `02368628`):** Protocol invariants 6-9 re-opened at source — production verifier requires replay store, never `None` (`crates/ramshield-protocol/src/auth.rs:95-111`); skew bounded `MAX_CLOCK_SKEW_MS=10_000` `:24,62`; nonce recorded only after MAC (`:88-91` `check_and_record`); replay test `replay_same_frame_is_rejected :309-317`. Invariants 1-5, 10-12: **UNVERIFIED** here. Tests: workspace PASS cycle 2 (protocol included).

---

# ramshield-protocol — Invariants

**Meaning:** wire-level IPC framing, authentication and replay boundary.

**Modules:** `message.rs` framing/types; `auth.rs` HMAC/skew/replay; `auth/replay_store.rs` bounded nonce state; `lib.rs` exports/version.

## Local invariants
1. Frame length is checked before allocation/indexing/deserialization; maximum applies while reading.
2. Decoder consumes exactly one frame and rejects truncation, trailing ambiguity and unsupported versions.
3. Length narrowing is checked.
4. MAC binds complete canonical bytes, version, key identity and relevant context.
5. HMAC comparison is constant-time.
6. Replay protection is mandatory in production verification; omission must not be a normal public production path.
7. Nonce is recorded only after timestamp/skew and MAC succeed.
8. Replay state is bounded per key and globally; eviction cannot silently reopen an active replay window.
9. Clock unit and skew policy are explicit; invalid future timestamps reject.
10. Auth failures do not leak secret-dependent detail.
11. Typed Request/Response preserves semantics; cryptographic validity is not operation authorization.
12. Protocol evolution is versioned and round-trip compatible.

## Transitions
Connection supplies bounded complete frame -> protocol authenticates/decodes -> IPC authorizes key role -> handler receives typed authorized request -> response encoded with checked lengths/bounded errors.

## Proof obligations
Fuzz lengths/truncation/trailing bytes/UTF-8; version mismatch; MAC mutation; replay; timestamp boundaries; capacity; key rotation; encode/decode round-trip.


## Security ordering
bounded frame -> version/shape -> timestamp/skew -> MAC -> replay admission -> role authorization -> typed handler. Never record nonce before MAC succeeds; cryptographic validity does not skip role authorization.
