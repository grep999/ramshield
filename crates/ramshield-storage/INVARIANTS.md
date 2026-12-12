> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 2, HEAD `02368628`):** Storage invariants re-opened at source — `insert_active_cidr` atomic ceiling (`crates/ramshield-storage/src/lib.rs:171-207`, `MAX_ACTIVE_CIDRS=65_536`), blocked-count/set and RAM accounting covered by crate tests (`cargo test -p ramshield-storage --offline` PASS exit 0, 62 lib + integration suites). Status per invariant: only 6 (CIDR set/counter), 7 (failed mutation rollback, via partial-restore cleanup) and 12 (staged restore) are **IMPLEMENTED (source-verified)** here; 1-5, 8-11 remain **UNVERIFIED** pending per-function re-open.

---

# ramshield-storage — Invariants

**Meaning:** authoritative in-memory local security state. Secondary indexes are derived and must be equivalent to primary records.

**Modules:** `record.rs` records/block state; `subnet.rs` subnet identity; `store/access.rs` reads; `store/write.rs` mutations; `store/capacity.rs` memory admission; `store/subnets.rs` subnet index; `checkpoint_shared.rs` snapshot barrier; `wal.rs` storage WAL adapter; `lib.rs` Store.

## Local invariants
1. blocked_count equals count of records whose state is Blocked.
2. blocked_set equals exactly the keys of blocked records.
3. TTL index equals records with finite expiry and points to matching record generation/expiry.
4. RAM accounting equals documented live-entry/key/index model.
5. Fresh insert admission is atomic; updating existing record is not treated as fresh allocation.
6. Active CIDR set and counter update through one path; restore cannot bypass counter.
7. Failed mutation leaves all primary/secondary structures unchanged.
8. Expiry/unblock/remove/replace updates every index exactly once.
9. Reads return coherent snapshots; callers cannot mutate authority through aliases.
10. Store does not claim durability; WAL owns persistence.
11. CIDR block query is explicit; per-IP record absence does not imply not blocked by CIDR.
12. Snapshot restore is all-or-nothing or staged off-line.

## Transitions
Enforcement is sole production writer. Checkpoint reads coherent Store under barrier and records durable LSN. Replay uses invariant-preserving insertion. Dashboard/metrics read only. XDP consumes desired state and cannot mutate Store.

## Proof obligations
After every success/failure assert primary/index/counter equations. Test capacity-full update, CIDR cap restore, concurrent insert/remove, TTL refresh/expiry, partial restore rollback and CIDR-vs-IP queries.


## Canonical equations
```
blocked_set = { ip | Store[ip].block_state is Blocked }
blocked_count = |blocked_set|
ttl_entries = count(live records with finite expiry)
active_cidrs = canonical CIDR records currently in force
ram_bytes = documented sum of live records and owned index memory
```
All equations hold after success, failure, replay, restore, expiry and concurrent mutation.
