> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 4, HEAD `02368628`):** CGNAT invariants 9-10, 12 re-opened at source — seqlock publish ends even, open never shrinks file (`crates/ramshield-cgnat/src/shm.rs:41,356-369,558` test `publish_ends_with_even_seqlock_and_open_never_shrinks_file`); mixed-generation snapshot excluded by writer lock. Invariants 1-8, 11, 13: **UNVERIFIED** here (C-side ABI not re-opened). Tests: workspace PASS cycle 2 (cgnat included).

---

# ramshield-cgnat — Invariants

**Meaning:** publishes compact subnet rules for cooperating proxy consumers. SHM is a projection, not authoritative block database.

**Modules:** `cgnat.rs` tier/guard policy; `shm.rs` file/ABI/seqlock; `include/ramshield_shm.h` C contract.

## Local invariants
1. Rule identity is canonical and family-aware; hash collision cannot overwrite different prefix.
2. Hash is lookup accelerator only; compare full identity or detect collision.
3. IPv4/IPv6 occupy distinct key namespaces.
4. Tier/flags reflect actual classification; SHARED_INFRA only when actually shared.
5. Expiry unit and clock domain shared by Rust publisher and C consumer. Epoch-ms writer requires same epoch-ms reader.
6. Expired rules are absent; clock mismatch cannot make rules immortal.
7. ABI version, size, alignment, offsets, endian interpretation and capacity verified on both sides.
8. Reset/migration never truncates a mapped file while compatible readers may access it; coordinate/versioned replacement.
9. Seqlock writer publishes odd before payload and even after payload with release ordering; reader retries odd/change with matching acquire ordering.
10. Payload read is one coherent generation; no torn seed/metadata.
11. C prefix helper rejects prefix > family maximum, never clamps.
12. SHM failure visible; fallback explicit; no false success.
13. Capacity/probe limits bounded; full table cannot overwrite unrelated rule.

## Transitions
Detection derives canonical subnet/tier -> CGNAT guard validates -> SHM projects -> C consumer reads ABI and compares correct expiry clock. Store/WAL remains authority.

## Proof obligations
Rust/C size/offset/alignment, version mismatch, concurrent seqlock, reset with live mapping, v4/v6 collision pairs, reserved key, invalid prefix, TTL parity, full table, flag correctness.


## ABI checklist
C/Rust assert sizeof, alignof, every offsetof, integer width/signedness, endian, seqlock ordering, ABI version, capacity and expiry clock. Layout change requires version negotiation or safe file replacement.
