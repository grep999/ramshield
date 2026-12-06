> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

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
