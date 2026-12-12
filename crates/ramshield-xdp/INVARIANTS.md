> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 4, HEAD `02368628`):** XDP invariants 5-10 re-opened at source — capacity admitted BEFORE insert so LRU cannot evict a required block (`crates/ramshield-enforcement/src/xdp.rs:370-371,631-636,710-716` `admit_resident`), reconcile `>=` capacity guard refuses exact-full incompleteness (`:814-821`), refresh admitted at capacity (`:1013-1042` tests). Invariants 1-4, 11-15: **UNVERIFIED** here (BPF object not rebuilt this cycle). Tests: enforcement 45 PASS cycle 1; workspace PASS cycle 2.

---

# ramshield-xdp — Invariants

**Meaning:** userspace XDP loader and BPF packet path; projection boundary from authoritative userspace decisions to kernel ingress.

**Modules:** `src/lib.rs` loader/applier; `build.rs` artifact; `bpf/main.rs` map/type declarations; `ramshield-xdp-bpf/src/main.rs` parser/program; tests.

## Local invariants
1. Maps project Store desired state; they are not independent detector.
2. Known blocked unexpired key => DROP; expired/unknown/malformed/unsupported => PASS, except explicit separate autonomous policy.
3. Parsing bounds-checks Ethernet/VLAN, IPv4/IPv6 extensions, fragmentation and transport headers.
4. Non-first fragments are classified consistently with autonomous budgets; protocol-specific limits cannot be bypassed by fragment shape.
5. v4/v6 capacity counters match independent map limits.
6. Resident counters equal actual map occupancy after boot/update/refresh/delete/eviction/reconcile.
7. Counter increments only on new resident key; refresh is not new admission.
8. Lookup error != missing key; propagate map errors.
9. Reconcile idempotent, updates counters and accepts exact-capacity correct map.
10. LRU eviction is expected; userspace desired state survives and periodic reconcile repairs it.
11. Attach/config failure follows fallback policy and is visible in readiness.
12. BPF/userspace map layouts and widths identical.
13. Per-CPU budgets are truly per CPU; widths not truncated.
14. Packet parser never reads beyond data_end and uses verifier-safe bounded loops/arithmetic.
15. Apply success means map operation success, not universal instantaneous observation.

## Transitions
Enforcement supplies desired keys -> applier updates map -> BPF classifies packets -> metrics expose errors/freshness -> Engine computes protection posture.

## Proof obligations
Verifier build, v4/v6 capacities, counter parity, refresh idempotence, exact cap, map errors, LRU repair, malformed packets, fragments, budgets, attach failure, live netns smoke.


## Packet outcome truth table
| Condition | Result |
|---|---|
| malformed/truncated/unsupported parse | PASS |
| valid packet matches active unexpired block | DROP |
| no matching block | PASS |
| matching entry expired | PASS; userspace expiry/reconcile cleans it |
| autonomous budget exceeded | only configured explicit guard action |
