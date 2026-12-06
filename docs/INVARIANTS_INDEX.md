# Invariants Index

## System-level
- [General / above-module invariants](GENERAL_ABOVE_MODULE_INVARIANTS.md): authority, lifecycle, identity, time, boundedness, concurrency, persistence, transitions, failure and verification.

## Workspace crates
- [ramshield-types](../crates/ramshield-types/INVARIANTS.md)
- [ramshield-config](../crates/ramshield-config/INVARIANTS.md)
- [ramshield-protocol](../crates/ramshield-protocol/INVARIANTS.md)
- [ramshield-storage](../crates/ramshield-storage/INVARIANTS.md)
- [ramwal](../crates/ramwal/INVARIANTS.md)
- [ramshield-enforcement](../crates/ramshield-enforcement/INVARIANTS.md)
- [ramshield-detection](../crates/ramshield-detection/INVARIANTS.md)
- [ramshield-forecasting](../crates/ramshield-forecasting/INVARIANTS.md)
- [ramshield-discovery](../crates/ramshield-discovery/INVARIANTS.md)
- [ramshield-mesh](../crates/ramshield-mesh/INVARIANTS.md)
- [ramshield-bgp](../crates/ramshield-bgp/INVARIANTS.md)
- [ramshield-bgp-intel](../crates/ramshield-bgp-intel/INVARIANTS.md)
- [ramshield-cgnat](../crates/ramshield-cgnat/INVARIANTS.md)
- [ramshield-xdp](../crates/ramshield-xdp/INVARIANTS.md)
- [ramshield-metrics](../crates/ramshield-metrics/INVARIANTS.md)

## Runtime modules
- [Engine](../src/engine/INVARIANTS.md)
- [IPC](../src/ipc/INVARIANTS.md)
- [Dashboard](../src/dashboard/INVARIANTS.md)
- [Process entrypoint](runtime/MAIN_INVARIANTS.md)
- [CLI](runtime/CLI_INVARIANTS.md)
- [Doctor](runtime/DOCTOR_INVARIANTS.md)

## Reading rule
Read the general contract first, then the owning module contract, then the consumer module contract for any cross-module change. A module-local pass is insufficient if a transition contract is violated.
