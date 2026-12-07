> **Current-version applicability (2026-12-07):** Carried forward to current `master` baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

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
