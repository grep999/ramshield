# RamShield Invariants Index

**Baseline:** current `master` at `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`  
**Documentation refresh:** 2026-12-07  
**Scope:** 23 invariant-bearing documents, plus the index and legacy reference.

This index is the entry point for the invariant specification. The documents define intended contracts and boundaries; they do not by themselves prove that the current implementation satisfies those contracts. Every claim must be classified and traced to source and tests as described in [INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md).

## System-wide contract

| Area | Document | Responsibility |
|---|---|---|
| System | [GENERAL_ABOVE_MODULE_INVARIANTS.md](GENERAL_ABOVE_MODULE_INVARIANTS.md) | Cross-module authority, lifecycle, durability, projection, identity, boundedness, and failure semantics. |

## Workspace crate contracts

| Module | Document | Responsibility |
|---|---|---|
| BGP intelligence | [ramshield-bgp-intel](../crates/ramshield-bgp-intel/INVARIANTS.md) | Decision evidence, intent binding, target identity, and authorization semantics. |
| BGP | [ramshield-bgp](../crates/ramshield-bgp/INVARIANTS.md) | BGP session, route construction, advertisement, withdrawal, and protocol boundaries. |
| CGNAT | [ramshield-cgnat](../crates/ramshield-cgnat/INVARIANTS.md) | Shared-memory ABI, rule identity, publication, and reader/writer consistency. |
| Configuration | [ramshield-config](../crates/ramshield-config/INVARIANTS.md) | Parsing, defaults, validation, compatibility, and fail-closed configuration behavior. |
| Detection | [ramshield-detection](../crates/ramshield-detection/INVARIANTS.md) | Sample ingestion, aggregation, rate tracking, threshold state, and detection output. |
| Discovery | [ramshield-discovery](../crates/ramshield-discovery/INVARIANTS.md) | Passive learning, completed-window semantics, bounded profiles, and calibration. |
| Enforcement | [ramshield-enforcement](../crates/ramshield-enforcement/INVARIANTS.md) | Decision journaling, authoritative state mutation, projections, expiry, and reconciliation. |
| Forecasting | [ramshield-forecasting](../crates/ramshield-forecasting/INVARIANTS.md) | Forecast input windows, model state, cooldowns, and bounded forecast lifecycle. |
| Mesh | [ramshield-mesh](../crates/ramshield-mesh/INVARIANTS.md) | Peer identity, authenticated provenance, CRDT convergence, tombstones, recovery, and bounded state. |
| Metrics | [ramshield-metrics](../crates/ramshield-metrics/INVARIANTS.md) | Metric identity, counter/gauge semantics, health projection, and observability consistency. |
| Protocol | [ramshield-protocol](../crates/ramshield-protocol/INVARIANTS.md) | Framing, authentication, replay protection, decoding, and request identity. |
| Storage | [ramshield-storage](../crates/ramshield-storage/INVARIANTS.md) | Authoritative in-memory records, secondary indexes, capacity accounting, subnet identity, and serialization. |
| Types | [ramshield-types](../crates/ramshield-types/INVARIANTS.md) | Canonical identities, network representation, command/event contracts, and shared type semantics. |
| XDP | [ramshield-xdp](../crates/ramshield-xdp/INVARIANTS.md) | BPF artifact behavior, packet parsing, map ABI, and dataplane verdict semantics. |
| WAL | [ramwal](../crates/ramwal/INVARIANTS.md) | Append ordering, durability barriers, segment lifecycle, recovery, and checkpoint interaction. |

## Root library facade

| Module | Document | Responsibility |
|---|---|---|
| Root library facade | [Library facade](../src/INVARIANTS.md) | Public re-exports, feature availability, panic-hook lifecycle and facade utility boundaries. |

## Daemon and runtime contracts

| Module | Document | Responsibility |
|---|---|---|
| Dashboard | [dashboard](../src/dashboard/INVARIANTS.md) | Authentication, authorization, configuration mutation, health, and UI/API consistency. |
| Engine | [engine](../src/engine/INVARIANTS.md) | Boot ordering, readiness, worker lifecycle, capture, shutdown, and cross-component orchestration. |
| IPC | [ipc](../src/ipc/INVARIANTS.md) | Socket lifecycle, authentication, authorization, framing, replay, resource bounds, and handler semantics. |
| CLI | [CLI](runtime/CLI_INVARIANTS.md) | Argument parsing, command dispatch, exit codes, and side-effect boundaries. |
| Doctor | [Doctor](runtime/DOCTOR_INVARIANTS.md) | Diagnostics, probes, reporting accuracy, and read-only guarantees. |
| Entrypoint | [Main](runtime/MAIN_INVARIANTS.md) | Process startup, signal handling, panic behavior, and top-level lifecycle. |

## Review and evidence

- [Canonical 329-ID catalogue](INVARIANTS_CATALOG.md) — stable IDs and module/system/operational/transition inventory.
- [2026-12-07 stabilization record](INVARIANT_STABILIZATION_2026-12-07.md) — exact-SHA findings and stabilization order.
- [Current-state register](INVARIANTS_CURRENT_STATE.md) — baseline, coverage, review statuses, carry-forward findings, and verification limits.
- [Legacy architectural notes](INVARIANTS.md) — retained for historical context; not the canonical index or proof of current implementation behavior.

## Required status vocabulary

Every invariant must eventually carry one of these statuses:

- **IMPLEMENTED** — verified in the current source, with a test or other reproducible evidence.
- **VIOLATED** — current source demonstrably breaks the invariant; cite the exact path and function/line and a reproducer where possible.
- **UNVERIFIED** — requirement is stated, but source/test evidence is insufficient.
- **NOT_APPLICABLE** — invariant does not apply to the configured build/runtime path; explain why.

Do not infer IMPLEMENTED from a passing unrelated test, a document's existence, or a successful build.
