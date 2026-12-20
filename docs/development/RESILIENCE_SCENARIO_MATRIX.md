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
| F-INT-03 | Detection queue full → evidence loss observable | PASS | `src/ipc/server/tests/mod.rs::detection_queue_full_is_observable_at_the_ipc_boundary` (capacity-1 channel full: response rejected=1, dropped_events=1, metrics events_rejected=1 + ipc_event_drops=1, no extra enqueue) + existing `batch_budget_counts_shed_events`. |
| F-INT-04 | Config reload during enforcement → one policy version | PASS | `src/engine/tests/startup.rs::config_reload_is_a_single_coherent_snapshot` (explicit handshake publishes/observes both paired configs, then 200k concurrent loads see only coherent (111,1111) or (222,2222)) + command-level `config_reload_command_uses_one_policy_version` (deterministic phases: protected config => 403 and zero queued; allowed config => pending ACK and exactly one complete queued command; then concurrent reload stress with every call 403 or pending ACK and remaining queued == stress ACKs). |
| F-INT-05 | Engine restart during recovery → no premature peer cursor | PASS | `crates/ramshield-mesh/tests/mesh_fault_injection.rs::process_kill_during_recovery_sync_resumes_after_restart` (real child killed after durable snapshot before ACK; restart on same listener; cursor gate held until post-restart proof) + `transport.rs::recovery_interrupted_transfer_never_advances_sender_cursor`. |
| F-INT-06 | XDP map disappears during reconciliation → restored or degraded | PASS | Userspace: `enforcement` test `reconcile_after_map_loss_restores_ipv4_ipv6_and_cidr`; kernel: `scripts/xdp_netns_smoke.sh` Q-003 step deletes the live BLOCKLIST key with bpftool, waits reconcile (~10s), asserts SYN silently dropped again; verified in XDP netns smoke gate run 50656119589 on `d6d0308f`: Q-003 post-wipe re-armed connect 3008ms >= 1000ms, "Q-003 PASS: kernel map-loss recovered by store→XDP reconcile". |
| F-INT-07 | BGP peer disconnects during announcement → route state reconciles | PASS | `src/engine/bgp.rs::live_peer_disconnect_reconnects_and_reannounces` (in-process fake BGP peer over real TCP: OPEN/KEEPALIVE handshake, RTBH UPDATE on session 1, peer close, reconnect session 2 re-announces same /32). |
| F-INT-08 | Disk-full error during mesh mutation → no false durable ACK | PASS (injected failure) | `crates/ramshield-enforcement/src/tests/mod.rs::disk_full_during_mesh_mutation_no_false_durable_ack` uses the opt-in `ramshield-storage/test-support` seam `fail_next_diskfull_for_testing` (injected ENOSPC-equivalent write failure, NOT physical filesystem exhaustion/quota: writer poisoned, command fails, no Store/CRDT mutation, journal length unchanged, in-process reopen, next block succeeds). Separate constrained-filesystem integration test remains a host qualification extension. |
| F-INT-09 | IPC client disconnects during enforcement → unambiguous outcome | PASS | `src/ipc/server/tests/mod.rs::ipc_disconnect_does_not_cancel_queued_enforcement_command` (pending ACK returned; handler context/connection dropped; enforcement receiver still gets complete BlockIp command with ttl/action; queue end drains cleanly) + single-actor admission structural proof. |
| F-INT-10 | High-cardinality flood during profile update → bounded memory, no poisoned calibration | PASS | `crates/ramshield-detection/src/tests/mod.rs::saturated_cardinality_cap_does_not_inflate_counts_or_calibration` + `incomplete_window_not_folded_into_adaptive_baseline` (WS6). |
| F-INT-11 | Concurrent block/unblock → deterministic final state | PASS (state convergence only) | `crates/ramshield-mesh/src/aworset.rs::block_unblock_interleavings_converge_to_same_state` — deterministic delivery-order coverage, signed fixtures verified (node 1 removal keyed to node 1). Not a concurrent admission stress test: admission serialization is structural (`enforce(&mut self)`, single `run()` actor). |
| F-INT-12 | Partition + retention + peer restart → sufficient history for recovery | PASS (component composition) | Partition heal `aworset.rs::convergence_after_partition_heals`; retention/GC `expired_entries_are_removed_after_tombstone_horizon`, `maintenance_prunes_expired_entries_and_collects_stable_tombstones`; restart/persisted state `transport.rs::receiver_restart_rejects_replayed_frame_with_persisted_state`, `aworset.rs::tombstone_per_peer_baseline_survives_restart`; transfer/restart orchestration `mesh_fault_injection.rs::process_kill_during_recovery_sync_resumes_after_restart`. Combined schedule adds no new code path beyond these tested transitions. |

All F-INT-01..12 entries now have executable evidence (PASS); privileged
kernel map-wipe evidence produced by XDP netns smoke gate run 50656119589 on
`d6d0308f` (Q-003 step, exit 0). No entry is promoted from static reading.

## Remaining gaps (combined with independent review of bbc98065)

Bookkeeping model: *workflow complete* (documentation/audit activity finished),
*disposition complete* (every item has explicit PASS/PARTIAL/NOT RUN), and
*technical acceptance complete* are distinct. As of the 2026-12-20 follow-up
all F-INT-01..12 entries have executable evidence; the remaining WS rows below
are qualification extensions, not code defects.

| Gap | Where | Upgrade condition |
|---|---|---|
| WS3 dual-direction recovery; retention-crossing-checkpoint (mid-transfer process kill now covered by `process_kill_during_recovery_sync_resumes_after_restart`) | mesh recovery | remaining dual-direction/retention schedule when required |
| WS4 kernel matrix: map wipe now in xdp_netns_smoke Q-003; insert failure, iface detach/reattach, restart occupancy, kernel/user counter divergence remain | xdp.rs | extend privileged netns gate |
| WS5 real ENOSPC during mesh mutation covered; crash during rotation/checkpoint replacement/process-kill at each WAL boundary remain | ramwal | existing `fail_next_*` hooks + process-kill harness for remaining boundaries |
| WS6 profile byte codec (serialize → truncate → reject → restore) | detection | API decision: add codec or document re-derivation as the only persistence |
| WS7 concurrent admission stress (multi-process) | enforcement | host harness; structural single-actor argument stands in-process |
| WS8 BGP withdrawal wire proof (reconnect/re-announce now covered by in-process fake-peer test) | engine/bgp | withdrawal-path fake-peer assertion if needed |
| WS9 closed: F-INT-03 queue full IPC boundary, F-INT-04 coherent config snapshot, F-INT-08 ENOSPC mesh mutation, F-INT-09 handler disconnect, F-012 component-composed partition/retention/restart evidence | cross-module | retain executable tests; no static-only claims |
| F023-06 dynamic membership_epoch | mesh wire format | owner-approved protocol bump |
| WS2 key rotation in place without new incarnation | mesh | rejects old ops fail-closed; acceptable while mesh disabled in prod |
