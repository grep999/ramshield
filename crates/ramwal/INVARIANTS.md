> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 3, HEAD `02368628`):** ramwal invariants 1-8, 11 re-opened at source — LSN `checked_next` exhaustion returns `None`, never wraps (`crates/ramwal/src/lsn.rs:44-49`); strict continuity rejects holes across segments (`recovery.rs:167` `checked_add(1)` + F-007 prefix-only rule); `written_lsn >= durable_lsn` frontier (`wal.rs:71-74`), sync advances durable, write failure poisons (`wal.rs:263-384`, `WalState::Poisoned`); config validation fail-fast (`wal.rs:124-140`). Invariants 9-10, 12: **UNVERIFIED** here. Tests: `cargo test -p ramwal --offline` PASS exit 0 (cycle 2 workspace).

---

# ramwal — Invariants

**Meaning:** append-only durability primitive; owns framing, LSN, segment lifecycle, recovery and sync, not RamShield block policy.

**Modules:** `config.rs`; `error.rs`; `lsn.rs`; `record.rs`; `segment.rs`; `recovery.rs`; `wal.rs`; `testkit.rs`; CLI.

## Local invariants
1. LSNs strictly increase; exhaustion returns error, never wraps, saturates into duplicate or panics.
2. Recovery accepts only complete frames with valid lengths/checksums/sequence metadata.
3. Torn trailing writes differ from middle-of-log corruption.
4. LSN continuity is checked across segment boundaries.
5. written_lsn >= durable_lsn >= checkpoint_lsn under documented frontier semantics.
6. Successful sync makes all covered appends durable.
7. Checkpoint cannot exceed durable/current LSN or regress.
8. Segment deletion only after durable checkpoint makes it unnecessary.
9. Page API has hard maximum independent of caller limit; pagination cannot hide gaps/duplicates.
10. Recovery memory is bounded; long-lived handle does not retain full decoded history unnecessarily.
11. Offsets, lengths and file sizes use checked arithmetic.
12. Corruption never silently yields plausible incomplete security history.

## Transitions
Enforcement chooses semantic mutation -> storage adapter serializes typed record -> WAL appends/syncs -> checkpoint records Store snapshot at durable frontier -> boot replays strictly after snapshot LSN.

## Proof obligations
LSN exhaustion, torn tail, middle corruption, cross-segment gap, checksum, oversized frame, page cap/continuity, sync durability, checkpoint order, safe segment deletion and bounded recovery memory.


## Durability vocabulary
written_lsn = highest complete process-visible record; durable_lsn = highest record covered by successful durability barrier; checkpoint_lsn = highest durable record represented by snapshot. These frontiers are not interchangeable.
