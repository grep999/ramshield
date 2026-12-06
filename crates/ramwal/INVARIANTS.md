> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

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
