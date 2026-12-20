# Cross-module resilience scenario matrix

Scope: F-INT-01..12 from the expanded flake/implementation remediation plan.
Status is per-scenario evidence relative to base `6c0a3073` on
`audit/2026-12-19-remediation` (matrix added in the immediate follow-up commit). `PASS` = executable test exists and was run
locally; `PARTIAL` = part of the scenario has an executable test, the rest is
named; `NOT RUN` = no executable proof here (host/privilege/API gap). No
"error returned" is counted as a state invariant.

| ID | Scenario | Status | Evidence / remaining gap |
|---|---|---|---|
| F-INT-01 | WAL succeeds, XDP fails → durable state recoverable | PASS | `crates/ramshield-enforcement/src/tests/mod.rs::pending_projection_tests` (4 lifecycle tests) + `service/enforce.rs::post_durable_storage_error_classifies_storage_only`; DurablePendingProjection → tick retry → reconcile. |
| F-INT-02 | Mesh ACK lost after WAL commit → retransmission idempotent | PASS | `crates/ramshield-mesh/tests/mesh_fault_injection.rs::duplicate_and_reordered_batches_converge_without_new_ack_lsn`, `crash_before_ack_restarts_and_converges_without_cursor_regression`. |
| F-INT-03 | Detection queue full → evidence loss observable | PARTIAL | IPC batch shed accounting: `src/ipc/server/handlers.rs::batch_budget_counts_shed_events`; detection-side queue-full accounting not separately proven end to end. |
| F-INT-04 | Config reload during enforcement → one policy version | PARTIAL | `enforce()` snapshots the command's `policy_version`; config handle is atomically swapped in engine. No dedicated concurrent reload/enforce race test. |
| F-INT-05 | Engine restart during recovery → no premature peer cursor | PARTIAL | `crates/ramshield-mesh/src/transport.rs::recovery_interrupted_transfer_never_advances_sender_cursor` + 5 assembly tests (WS3). Full process-kill/restart variant NOT RUN. |
| F-INT-06 | XDP map disappears during reconciliation → restored or degraded | PARTIAL | `xdp.rs::resident_admission_is_exact_at_capacity`, reconcile occupancy recompute from kernel walk, bounded backoff + `xdp_projection_stale` metric; actual map-wipe requires privileged kernel (NOT RUN). |
| F-INT-07 | BGP peer disconnects during announcement → route state reconciles | NOT RUN | `engine/bgp.rs` clears `announced` on session re-establish and reconcile re-announces; encoded-announce/authorization tests exist. Wire-level fake-peer test needs host setup. |
| F-INT-08 | Storage disk full during mesh mutation → no false durable ACK | NOT RUN | RAMWAL corruption/torn-tail tests (WS5) prove fail-closed on malformed bytes; disk-full injection hook absent. |
| F-INT-09 | IPC client disconnects during enforcement → unambiguous outcome | PARTIAL | Admission serialized by enforcement actor (`enforce(&mut self)`, single `run()`); WAL durable-before-ACK contract covered by F-013 tests. No socket-level disconnect test. |
| F-INT-10 | High-cardinality flood during profile update → bounded memory, no poisoned calibration | PASS | `crates/ramshield-detection/src/tests/mod.rs::saturated_cardinality_cap_does_not_inflate_counts_or_calibration` + `incomplete_window_not_folded_into_adaptive_baseline` (WS6). |
| F-INT-11 | Concurrent block/unblock → deterministic final state | PASS | `crates/ramshield-mesh/src/aworset.rs::block_unblock_interleavings_converge_to_same_state` (WS7). In-process admission race impossible (single actor). |
| F-INT-12 | Partition + retention + peer restart → sufficient history for recovery | PARTIAL | `crates/ramshield-mesh/tests/mesh_acceptance.rs::dropped_frame_converges_after_resend_over_real_tcp`, `concurrent_mutation_while_paginating_snapshot_converges`, fault-injection restart/duplicate tests. Combined partition+retention+restart schedule NOT RUN. |

Upgrading PARTIAL/NOT RUN requires either host fault injection (BGP, kernel map,
disk-full, process kill) or a concrete API hook; do not mark them PASS from
static reading.
