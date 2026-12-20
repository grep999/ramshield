# Metric and Dataset Contract Inventory (audit §12)

Scope: audit `ramshield_independent_audit_2026-12-20_xoxo.md` §12.

Reconciled counts (verified against `lib.rs` + `prometheus.rs` emit sites at `audit/2026-12-20-followup`): **102** `AtomicU64` fields = **97 exported** + **5 internal/unexported**; **99** Prometheus metrics = **97 field-backed** + **2 derived** (`ramshield_uptime_seconds`, `ramshield_bloom_fp_ppm`); **15** structured datasets.

Status: **PARTIAL** — export map VERIFIED (counts above agree with source); consumer traces for many rows remain open under `M-INV-01` (audit §12.11 independent review).

Scope: audit `ramshield_independent_audit_2026-12-20_xoxo.md` §12.

Convention: status vocabulary per audit §11.2 (`VERIFIED`, `PARTIAL`, `UNKNOWN`, `NOT APPLICABLE`). Every `PARTIAL` row means the producer/export anchor is recorded but the full consumer/direction/persistence contract has not yet been exhaustively traced.

## 1. Metrics registry (`ramshield-metrics::Metrics`)

Source: `crates/ramshield-metrics/src/lib.rs` (fields, `AtomicU64`); `crates/ramshield-metrics/src/prometheus.rs` (`emit!` export). All are process-lifetime monotonically-increasing counters unless type=gauge. Exposure: Prometheus text endpoint. Reset: process restart. Loss: in-process atomic increments only; never persisted. Units/domain: help string below; all timestamps not carried by these counters except uptime/gauges.

| Dataset ID | Field | Prometheus name | Type | Contract (help/source doc) | Evidence | Status |
|---|---|---|---|---|---|---|
| MS-requests_total | `requests_total` | `ramshield_requests_total` | counter | Total IPC requests received. | lib.rs:28 / prometheus.rs:28 | PARTIAL |
| MS-blocks_total | `blocks_total` | `ramshield_blocks_total` | counter | Total blocks issued. | lib.rs:29 / prometheus.rs:34 | PARTIAL |
| MS-events_ingested | `events_ingested` | `ramshield_events_ingested_total` | counter | Total events ingested. | lib.rs:30 / prometheus.rs:40 | PARTIAL |
| MS-pre_aggs_flushes | `pre_aggs_flushes` | `ramshield_pre_aggs_flushes_total` | counter | Detection pre-aggregation flushes; each one walks the whole shared aggregate map. | lib.rs:36 / prometheus.rs:46 | PARTIAL |
| MS-events_rejected | `events_rejected` | `ramshield_events_rejected_total` | counter | Total events rejected (conflated: auth 401s + connection refusals + channel-full drops). | lib.rs:40 / prometheus.rs:58 | PARTIAL |
| MS-ipc_event_drops | `ipc_event_drops` | `ramshield_ipc_event_drops_total` | counter | Event-channel-full drops (clean subset of events_rejected_total). | lib.rs:42 / prometheus.rs:64 | PARTIAL |
| MS-ipc_auth_rejections | `ipc_auth_rejections` | `ramshield_ipc_auth_rejections_total` | counter | Auth-rejected frames — 401s (clean subset of events_rejected_total). | lib.rs:44 / prometheus.rs:70 | PARTIAL |
| MS-ipc_authz_rejections | `ipc_authz_rejections` | `ramshield_ipc_authz_rejections_total` | counter | Total IPC requests rejected with 403 for authorization reasons. | lib.rs:47 / prometheus.rs:277 | PARTIAL |
| MS-ipc_rejected_connections | `ipc_rejected_connections` | `ramshield_ipc_rejected_connections_total` | counter | Connections refused at the accept semaphore (clean subset of events_rejected_total). | lib.rs:49 / prometheus.rs:76 | PARTIAL |
| MS-frames_rejected | `frames_rejected` | `ramshield_frames_rejected_total` | counter | IPC frames rejected at parse or auth-stripped decode. | lib.rs:50 / prometheus.rs:52 | PARTIAL |
| MS-events_shed | `events_shed` | `ramshield_events_shed_total` | counter | Total low-signal events shed at the IPC high-water mark. | lib.rs:53 / prometheus.rs:82 | PARTIAL |
| MS-native_ingest_drops | `native_ingest_drops` | `ramshield_native_ingest_drops_total` | counter | Total observation events the native capture producer could not deliver downstream (channel full or closed). | lib.rs:64 / prometheus.rs:88 | PARTIAL |
| MS-native_frames_walked | `native_frames_walked` | `ramshield_native_frames_walked_total` | counter | #90: frames the TPACKET_V3 drain loop walked out of completed blocks. | lib.rs:70 / prometheus.rs:94 | PARTIAL |
| MS-native_parse_rejects | `native_parse_rejects` | `ramshield_native_parse_rejects_total` | counter | #90: frames received by the capture path but rejected by L3 parsing. | lib.rs:73 / prometheus.rs:100 | PARTIAL |
| MS-native_tpacket_rejects | `native_tpacket_rejects` | `ramshield_native_tpacket_rejects_total` | counter | TPACKET_V3 descriptors rejected before L3 parsing due to invalid packet metadata or descriptor chains. | lib.rs:76 / prometheus.rs:106 | PARTIAL |
| MS-native_ingest_emitted | `native_ingest_emitted` | `ramshield_native_ingest_emitted_total` | counter | #90: observation events actually handed to the downstream channel. | lib.rs:78 / prometheus.rs:112 | PARTIAL |
| MS-discovery_drops | `discovery_drops` | `ramshield_discovery_drops_total` | counter | Discovery subsystem drops: tee overflows, ingest failures, flush failures. Zero while discovery is disabled. | lib.rs:81 / prometheus.rs:130 | PARTIAL |
| MS-ipc_active_connections | `ipc_active_connections` | (not exported) | gauge/internal | Live gauge of open IPC connections. Owned by Metrics (not the IPC server) so the dashboard SSE strea | lib.rs:84 | PARTIAL |
| MS-native_socket_packets | `native_socket_packets` | `ramshield_native_socket_packets_total` | counter | #90: frames the kernel delivered to the capture sockets (PACKET_STATISTICS). | lib.rs:88 / prometheus.rs:118 | PARTIAL |
| MS-native_socket_drops | `native_socket_drops` | `ramshield_native_socket_drops_total` | counter | #90: frames the capture ring had no room for (PACKET_STATISTICS drops). | lib.rs:90 / prometheus.rs:124 | PARTIAL |
| MS-native_ingest_drops_disconnected | `native_ingest_drops_disconnected` | `ramshield_native_ingest_drops_disconnected_total` | counter | Subset of native ingest drops caused by the downstream channel being closed rather than full. | lib.rs:95 / prometheus.rs:136 | PARTIAL |
| MS-native_capture_workers_expected | `native_capture_workers_expected` | `ramshield_native_capture_workers_expected` | gauge | Capture worker slots the native capture path plans to run. | lib.rs:98 / prometheus.rs:142 | PARTIAL |
| MS-native_capture_workers_started | `native_capture_workers_started` | `ramshield_native_capture_workers_started` | gauge | Capture worker slots that were actually started. | lib.rs:102 / prometheus.rs:148 | PARTIAL |
| MS-native_capture_workers_running | `native_capture_workers_running` | `ramshield_native_capture_workers_running` | gauge | Capture worker slots alive right now. | lib.rs:106 / prometheus.rs:154 | PARTIAL |
| MS-native_capture_worker_failures | `native_capture_worker_failures` | `ramshield_native_capture_worker_failures_total` | counter | Capture attempts that failed. | lib.rs:108 / prometheus.rs:160 | PARTIAL |
| MS-ingest_channel_depth | `ingest_channel_depth` | `ramshield_ingest_channel_depth` | gauge | Current buffered events in the bounded ingest queue. | lib.rs:111 / prometheus.rs:166 | PARTIAL |
| MS-ingest_channel_depth_peak | `ingest_channel_depth_peak` | `ramshield_ingest_channel_depth_peak` | gauge | High-water mark of the bounded ingest queue since process start. | lib.rs:119 / prometheus.rs:172 | PARTIAL |
| MS-active_cidr_blocks | `active_cidr_blocks` | `ramshield_active_cidr_blocks` | gauge | Active IPv4/IPv6 CIDR prefixes applied to the kernel LPM trie (userspace mirror). | lib.rs:123 / prometheus.rs:178 | PARTIAL |
| MS-batches_total | `batches_total` | `ramshield_batches_total` | counter | Total detection batches processed. | lib.rs:124 / prometheus.rs:184 | PARTIAL |
| MS-promotions_total | `promotions_total` | `ramshield_promotions_total` | counter | Total IPs promoted to tracking. | lib.rs:125 / prometheus.rs:190 | PARTIAL |
| MS-cold_skipped_total | `cold_skipped_total` | `ramshield_cold_skipped_total` | counter | Total cold IPs skipped. | lib.rs:126 / prometheus.rs:196 | PARTIAL |
| MS-blocks_detection | `blocks_detection` | `ramshield_blocks_detection` | counter | Blocks from detection engine. | lib.rs:127 / prometheus.rs:202 | PARTIAL |
| MS-blocks_subnet | `blocks_subnet` | `ramshield_blocks_subnet` | counter | Blocks from subnet module. | lib.rs:128 / prometheus.rs:208 | PARTIAL |
| MS-blocks_forecast | `blocks_forecast` | `ramshield_blocks_forecast` | counter | Forecast blocks accepted by the enforcement channel. | lib.rs:129 / prometheus.rs:226 | PARTIAL |
| MS-forecast_blocks_rejected_total | `forecast_blocks_rejected_total` | `ramshield_forecast_blocks_rejected_total` | counter | Forecast blocks the enforcement channel rejected (full or closed); accepted blocks are in ramshield_blocks_forecast. | lib.rs:133 / prometheus.rs:232 | PARTIAL |
| MS-enforcement_dropped | `enforcement_dropped` | `ramshield_enforcement_dropped_total` | counter | Block commands dropped on a full detection-to-enforcement channel (attacker unblocked in kernel). | lib.rs:138 / prometheus.rs:214 | PARTIAL |
| MS-detection_suppressed_protected | `detection_suppressed_protected` | `ramshield_detection_suppressed_protected_total` | counter | Detection block candidates suppressed because the source is loopback or a configured protected address (self-block guard, F-55). | lib.rs:141 / prometheus.rs:220 | PARTIAL |
| MS-capacity_exceeded_count | `capacity_exceeded_count` | `ramshield_store_ram_refusals_total` | counter | Total records the store refused to admit because of the RAM budget. | lib.rs:143 / prometheus.rs:285 | PARTIAL |
| MS-capacity_exceeded_ips | `capacity_exceeded_ips` | `ramshield_store_ram_refused_ips_total` | counter | Total IPs the store refused to admit because of the RAM budget. | lib.rs:145 / prometheus.rs:291 | PARTIAL |
| MS-forecast_ticks | `forecast_ticks` | `ramshield_forecast_ticks` | counter | Forecast ticks executed. | lib.rs:146 / prometheus.rs:342 | PARTIAL |
| MS-forecast_samples_dropped_total | `forecast_samples_dropped_total` | `ramshield_forecast_samples_dropped_total` | counter | Threat samples evicted or rejected at the bounded forecasting handoff queue. | lib.rs:148 / prometheus.rs:238 | PARTIAL |
| MS-entropy_ticks | `entropy_ticks` | `ramshield_entropy_ticks` | counter | Entropy check ticks executed. | lib.rs:149 / prometheus.rs:348 | PARTIAL |
| MS-hw_rps_bits | `hw_rps_bits` | (not exported) | gauge/internal |  | lib.rs:150 | PARTIAL |
| MS-hw_z_bits | `hw_z_bits` | (not exported) | gauge/internal |  | lib.rs:151 | PARTIAL |
| MS-hw_forecast_bits | `hw_forecast_bits` | (not exported) | gauge/internal |  | lib.rs:152 | PARTIAL |
| MS-entropy_bits | `entropy_bits` | (not exported) | gauge/internal |  | lib.rs:153 | PARTIAL |
| MS-numerical_calculation_failure_total | `numerical_calculation_failure_total` | (not exported) | gauge/internal | Number of times a numerical calculation (CUSUM, variance, windup ceiling) produced a non-finite valu | lib.rs:156 | PARTIAL |
| MS-adaptive_breach_total | `adaptive_breach_total` | `ramshield_adaptive_breach_total` | counter | Adaptive CUSUM breaches triggered. | lib.rs:158 / prometheus.rs:628 | PARTIAL |
| MS-non_monotonic_timestamp_total | `non_monotonic_timestamp_total` | `ramshield_non_monotonic_timestamp_total` | counter | Detector samples rejected for a non-monotonic timestamp (clock stepped backward). | lib.rs:160 / prometheus.rs:641 | PARTIAL |
| MS-detector_invalid_input_total | `detector_invalid_input_total` | `ramshield_detector_invalid_input_total` | counter | Detector samples rejected for invalid input or corrupted internal state. | lib.rs:162 / prometheus.rs:647 | PARTIAL |
| MS-baseline_frozen_ips_gauge | `baseline_frozen_ips_gauge` | `ramshield_baseline_frozen_ips_gauge` | gauge | IPs currently with a frozen baseline (in Breached mode). | lib.rs:165 / prometheus.rs:653 | PARTIAL |
| MS-cgnat_classify_ticks | `cgnat_classify_ticks` | `ramshield_cgnat_classify_ticks` | counter | CGNAT graduated classification cycles. | lib.rs:167 / prometheus.rs:378 | PARTIAL |
| MS-cgnat_tier_allow | `cgnat_tier_allow` | `ramshield_cgnat_tier_allow` | counter | CGNAT allow-tier verdicts. | lib.rs:168 / prometheus.rs:384 | PARTIAL |
| MS-cgnat_tier_challenge | `cgnat_tier_challenge` | `ramshield_cgnat_tier_challenge` | counter | CGNAT challenge-tier (429+JS) verdicts. | lib.rs:169 / prometheus.rs:390 | PARTIAL |
| MS-cgnat_tier_powdrop | `cgnat_tier_powdrop` | `ramshield_cgnat_tier_powdrop` | counter | CGNAT proof-of-work drop verdicts. | lib.rs:170 / prometheus.rs:396 | PARTIAL |
| MS-cgnat_tier_block | `cgnat_tier_block` | `ramshield_cgnat_tier_block` | counter | CGNAT hard-block verdicts. | lib.rs:171 / prometheus.rs:402 | PARTIAL |
| MS-shm_publish_count | `shm_publish_count` | `ramshield_shm_publish_total` | counter | SHM rule-table publishes. | lib.rs:173 / prometheus.rs:408 | PARTIAL |
| MS-shm_lookup_count | `shm_lookup_count` | `ramshield_shm_lookup_total` | counter | SHM rule-table lookups. | lib.rs:174 / prometheus.rs:414 | PARTIAL |
| MS-shm_cache_hits | `shm_cache_hits` | `ramshield_shm_cache_hits` | counter | SHM rule-table lookups hitting an active rule. | lib.rs:175 / prometheus.rs:420 | PARTIAL |
| MS-hll_insert_count | `hll_insert_count` | `ramshield_hll_insert_total` | counter | HLL cardinality-sketch inserts. | lib.rs:177 / prometheus.rs:426 | PARTIAL |
| MS-cms_increment_count | `cms_increment_count` | `ramshield_cms_increment_total` | counter | Count-min sketch increments. | lib.rs:178 / prometheus.rs:432 | PARTIAL |
| MS-cms_decay_ticks | `cms_decay_ticks` | `ramshield_cms_decay_ticks` | counter | Count-min sketch decay sweeps. | lib.rs:179 / prometheus.rs:438 | PARTIAL |
| MS-xdp_v4_drops | `xdp_v4_drops` | `ramshield_xdp_v4_drops` | counter | XDP kernel IPv4 drops (COUNTERS PerCpuArray). | lib.rs:182 / prometheus.rs:468 | PARTIAL |
| MS-xdp_v6_drops | `xdp_v6_drops` | `ramshield_xdp_v6_drops` | counter | XDP kernel IPv6 drops (COUNTERS PerCpuArray). | lib.rs:183 / prometheus.rs:474 | PARTIAL |
| MS-xdp_attribution_gaps | `xdp_attribution_gaps` | `ramshield_xdp_attribution_gaps` | counter | XDP drop events whose source IP is not userspace-blocked (kernel/userspace drift indicator). | lib.rs:184 / prometheus.rs:480 | PARTIAL |
| MS-xdp_blocked_ips_zero_drops | `xdp_blocked_ips_zero_drops` | `ramshield_xdp_blocked_ips_zero_drops` | gauge | Blocked IPs with zero attributed XDP drops since block (early-release candidate gauge). | lib.rs:185 / prometheus.rs:486 | PARTIAL |
| MS-xdp_wire_pass | `xdp_wire_pass` | `ramshield_xdp_wire_pass` | counter | XDP kernel wire passes (COUNTERS PerCpuArray). | lib.rs:186 / prometheus.rs:492 | PARTIAL |
| MS-xdp_parse_fails | `xdp_parse_fails` | `ramshield_xdp_parse_fails` | counter | XDP kernel parse failures (COUNTERS PerCpuArray). | lib.rs:187 / prometheus.rs:510 | PARTIAL |
| MS-xdp_apply_failures | `xdp_apply_failures` | `ramshield_xdp_apply_failures_total` | counter | Block/unblock decisions that failed to reach the kernel; the wire keeps passing the target while userspace+ WAL believe it is blocked (CIDR trie full / XDP failure). | lib.rs:195 / prometheus.rs:516 | PARTIAL |
| MS-wal_lsn | `wal_lsn` | `ramshield_wal_lsn` | gauge | Last committed WAL sequence number. | lib.rs:197 / prometheus.rs:498 | PARTIAL |
| MS-pending_expirations | `pending_expirations` | `ramshield_pending_expirations` | gauge | Pending TTL expirations in enforcement ring. | lib.rs:199 / prometheus.rs:504 | PARTIAL |
| MS-mesh_record_ban_count | `mesh_record_ban_count` | `ramshield_mesh_record_ban_total` | counter | Mesh CRDT ban records. | lib.rs:201 / prometheus.rs:444 | PARTIAL |
| MS-mesh_record_unban_count | `mesh_record_unban_count` | `ramshield_mesh_record_unban_total` | counter | Mesh CRDT unban records. | lib.rs:202 / prometheus.rs:450 | PARTIAL |
| MS-mesh_purge_ticks | `mesh_purge_ticks` | `ramshield_mesh_purge_ticks` | counter | Mesh CRDT TTL-purge sweeps. | lib.rs:203 / prometheus.rs:456 | PARTIAL |
| MS-mesh_hlc_ticks | `mesh_hlc_ticks` | `ramshield_mesh_hlc_ticks` | counter | Mesh HLC logical-clock ticks. | lib.rs:204 / prometheus.rs:462 | PARTIAL |
| MS-last_batch_events | `last_batch_events` | (not exported) | gauge/internal |  | lib.rs:205 | PARTIAL |
| MS-last_batch_promoted | `last_batch_promoted` | (not exported) | gauge/internal |  | lib.rs:206 | PARTIAL |
| MS-last_batch_blocks | `last_batch_blocks` | (not exported) | gauge/internal |  | lib.rs:207 | PARTIAL |
| MS-auth_login_failures_total | `auth_login_failures_total` | `ramshield_auth_login_failures_total` | counter | Dashboard login attempts that failed (wrong password or lockout). | lib.rs:209 / prometheus.rs:604 | PARTIAL |
| MS-auth_login_successes_total | `auth_login_successes_total` | `ramshield_auth_login_successes_total` | counter | Dashboard login attempts that succeeded. | lib.rs:211 / prometheus.rs:610 | PARTIAL |
| MS-blocks_expired_total | `blocks_expired_total` | `ramshield_blocks_expired_total` | counter | Total IP blocks that expired via TTL or manual unblock. | lib.rs:213 / prometheus.rs:244 | PARTIAL |
| MS-wal_segments_pruned_total | `wal_segments_pruned_total` | `ramshield_wal_segments_pruned_total` | counter | Total WAL segments pruned by retention policy. | lib.rs:215 / prometheus.rs:250 | PARTIAL |
| MS-xdp_evictions_total | `xdp_evictions_total` | `ramshield_xdp_evictions_total` | counter | Total XDP evictions from LRU maps. | lib.rs:217 / prometheus.rs:256 | PARTIAL |
| MS-auth_lockout_total | `auth_lockout_total` | `ramshield_auth_lockout_total` | counter | Total dashboard login lockout events. | lib.rs:219 / prometheus.rs:262 | PARTIAL |
| MS-auth_verification_wait_ms | `auth_verification_wait_ms` | `ramshield_auth_verification_wait_ms` | gauge | Latest Argon2 verification wait duration in ms. | lib.rs:221 / prometheus.rs:268 | PARTIAL |
| MS-csrf_blocked_total | `csrf_blocked_total` | `ramshield_csrf_blocked_total` | counter | Dashboard API requests blocked by the cross-origin CSRF guard. | lib.rs:223 / prometheus.rs:616 | PARTIAL |
| MS-csrf_allowed_total | `csrf_allowed_total` | `ramshield_csrf_allowed_total` | counter | Dashboard API requests allowed through the CSRF guard. | lib.rs:225 / prometheus.rs:622 | PARTIAL |
| MS-bloom_bits | `bloom_bits` | `ramshield_bloom_bits` | gauge | Bloom advisory-cache observability (Patch A). The bloom is a revisit cache for *promoted* IPs, not a | lib.rs:233 | PARTIAL |
| MS-bloom_inserts_epoch | `bloom_inserts_epoch` | `ramshield_bloom_inserts_epoch` | gauge |  | lib.rs:234 | PARTIAL |
| MS-bloom_clears_total | `bloom_clears_total` | `ramshield_bloom_clears_total` | counter | Bloom epoch clears (advisory cache resets). | lib.rs:235 / prometheus.rs:324 | PARTIAL |
| MS-bloom_saturation_clears_total | `bloom_saturation_clears_total` | `ramshield_bloom_saturation_clears_total` | counter | Bloom saturation-driven clears (n≥m/20). | lib.rs:236 / prometheus.rs:330 | PARTIAL |
| MS-reconcile_age_seconds | `reconcile_age_seconds` | `ramshield_xdp_reconcile_age_seconds` | gauge | Seconds since the last successful store→XDP reconciliation (grows when reconcile is failing). | lib.rs:238 / prometheus.rs:528 | PARTIAL |
| MS-xdp_projection_stale | `xdp_projection_stale` | `ramshield_xdp_projection_stale` | gauge | Whether the active configured XDP projection is stale according to the engine freshness contract (1=true, 0=false). | lib.rs:240 / prometheus.rs:522 | PARTIAL |
| MS-reconcile_last_success_unix | `reconcile_last_success_unix` | `ramshield_xdp_reconcile_last_success_unix` | gauge | Unix timestamp of the last successful reconciliation. | lib.rs:244 / prometheus.rs:534 | PARTIAL |
| MS-reconcile_failures_total | `reconcile_failures_total` | `ramshield_xdp_reconcile_failures_total` | counter | Failed reconciliation attempts (kernel-side map update or read errors). | lib.rs:246 / prometheus.rs:540 | PARTIAL |
| MS-reconcile_successes_total | `reconcile_successes_total` | `ramshield_xdp_reconcile_successes_total` | counter | Successful reconciliation runs. | lib.rs:247 / prometheus.rs:546 | PARTIAL |
| MS-bgp_session_established | `bgp_session_established` | `ramshield_bgp_session_established` | gauge | BGP speaker: session established (1) or not (0). | lib.rs:249 / prometheus.rs:552 | PARTIAL |
| MS-bgp_announce_total | `bgp_announce_total` | `ramshield_bgp_announce_total` | counter | BGP speaker: RTBH/FlowSpec announcements sent. | lib.rs:251 / prometheus.rs:558 | PARTIAL |
| MS-bgp_withdraw_total | `bgp_withdraw_total` | `ramshield_bgp_withdraw_total` | counter | BGP speaker: RTBH/FlowSpec withdrawals sent. | lib.rs:253 / prometheus.rs:564 | PARTIAL |
| MS-bgp_hmac_failures_total | `bgp_hmac_failures_total` | `ramshield_bgp_hmac_failures_total` | counter | BGP speaker: HMAC verification failures on received messages. | lib.rs:255 / prometheus.rs:570 | PARTIAL |
| MS-bgp_fsm_flaps_total | `bgp_fsm_flaps_total` | `ramshield_bgp_fsm_flaps_total` | counter | BGP speaker: FSM session flaps. | lib.rs:257 / prometheus.rs:576 | PARTIAL |
| MS-history_drops | `history_drops` | (not exported) | gauge/internal | F-58: history records dropped because a mutex was poisoned. | lib.rs:265 | PARTIAL |


## 2. Structured datasets

| Dataset ID | Canonical name / fields | Producer → consumers | Units / time / window | Loss & capacity | Persistence / export | Evidence | Status |
|---|---|---|---|---|---|---|---|
| D-TC | `TrafficCounters` store snapshot fields: `events_last_second`, `unique_ips_window`, `last_flush_ns`, `promoted_ips`, `subnet_window`, `threat_sample`, `threat_samples_dropped`, `ram_limit_mb` (+ internals) | detection `flush_batch` → `Store.traffic.record_flush` → forecasting rate input, dashboard summary, Prometheus selected fields | rate events/s computed over full worker-local+shared window (A-005); `unique_ips_window` capped at 65536; window is wall-clock 1 s reset for unique estimator | saturation 65536; threat_sample bounded queue drops counted | in-memory only; not persisted (WAL persists blocks, not counts) | `crates/ramshield-storage/src/record.rs:6`; `crates/ramshield-detection/src/flush.rs:15-45` | VERIFIED (A-005 local contract; rest PARTIAL) |
| D-IPAGG | Detection worker-local `IpAgg` fields: `count`, `bytes`, `status_dist[5]`, `proto_fp`, `first_ts_ns`, `last_ts_ns`, `l7_count`, `http2_*`, route fields | IPC/native events → `absorb_or_emergency` worker map → `merge_local_started` → pre_aggs → flush | event timestamp wall ns (`timestamp_ns`); local buffer opens rate window at first event (A-005) | `LOCAL_MERGE_SOFT_CAP` bound; overflow flushes via pre_aggs | in-memory only | `crates/ramshield-detection/src/batch.rs:19`; workers.rs | VERIFIED for window start; other fields PARTIAL |
| D-PREAGG | Shared `pre_aggs` DashMap<IpAddr, IpAgg> + `pre_aggs_batch_start_ns` | worker merge → flusher CAS (`flush_pre_aggs_to_store`) | monotonic `mono_ns` start; min-combined earliest worker start; pressure-flush keeps consumed start | `pre_aggs_max_size` cap; merge lock; flush race preserves tail | in-memory only | `crates/ramshield-detection/src/pre_aggs.rs`; batch start field lib.rs:141 | VERIFIED (A-005) |
| D-SUB | `SubnetRecord {network, total_rps, host_bitmap[4], last_updated_ns, window_start_ns}` + `SubnetKey=u128` + `subnet_index` membership | subnet aggregation (`merge_subnet_window`) → subnet scan gate → enforcement batch block → dashboard subnet rows | wall-clock event `now_ns`; fixed 4 s window (`SUBNET_WINDOW_NS`); key encoding IPv4 `/24` tagged bit32 (`SUBNET_KEY_V4_TAG`), IPv6 `/64` high 64 (low64=0) | MAX_SUBNET_TABLE_KEYS=100000 (refused + counted); MAX_SUBNET_INDEX_KEYS=131072 (ceiling_hits metric); v6 windowed member count rejects future timestamps (A-010) | in-memory only; CIDR state checkpointed separately | `crates/ramshield-storage/src/record.rs:278`; `store/subnets.rs:1,147`; `subnet.rs:1` | VERIFIED (A-003/A-009/A-010); other fields PARTIAL |
| D-DISC-HEALTH | Discovery `CollectorHealth {capture_drops, ingest_drops, malformed}` attached per window via `WindowAccumulator.health` / `health_reported` | IPC tee producer drops (`DiscoveryTap.producer_drops` delta) + owner staging drops → `WindowAccounting::close` → `record_window_health` → sealed ledger window state (`Observed`/`Degraded`/`Missing`) | per-window (hourly, 3600 s) UTC wall window starts; producer counters monotonic → delta only for closing window; unidentified events not malformed (A-007) | owner staging cap 256/iteration; producer channel bounded 4096 (try_send drop + counted); index/ledger pending caps | ledger persisted when pending empty (`data_path`); discovery profile store persisted by `Discovery::flush` | `crates/ramshield-discovery/src/ingest.rs:35,179,246`; `src/engine/discovery.rs:WindowAccounting` | VERIFIED (A-007) |
| D-DISC-SNAP | `DiscoverySnapshot {schema_version, observation_days, observations_accepted, observations_too_old, oldest_hour, newest_hour, hours}`; `HourSummary` fields (samples, packets, bytes, protocols[5], top_ports, source_distribution, destination_distribution, drops, queue/cpu/memory peaks) | Discovery::observe/snapshot → IPC `GetDiscoverySummary` and republish after sealed windows | hour UTC bucket from event `timestamp_secs`; accepted observations counts process lifetime | top_ports capped `max_ports_per_hour`; buckets bounded by observation_days/max_metric_memory_bytes | in-memory + profile store file; snapshot via IPC read-only | `crates/ramshield-discovery/src/lib.rs:307,326`; ingest.rs | PARTIAL |
| D-DISC-PROFILE | Service profiles: volume observations + cardinality estimates (`source_cardinality`/`dest_cardinality` via sketches; `ServiceDistributionAssessment`) | `record_completed_window` with `source_key: None` from glue (A-008; no producer identity) → `observe_cardinality` skips None; real keys preserved via `Discovery::observe` | hour UTC; only Clean windows count; source cardinality unavailable until producer key exists | estimator saturation u64::MAX treated insufficient; observation threshold 10 | profile store persisted; assessment report-only | `crates/ramshield-discovery/src/lib.rs:346,625-700`; metric.rs | VERIFIED for A-008 source key contract; rest PARTIAL |
| D-UP | `SaturationSignal {event,interface,observed_bps,observed_rps,utilization_pct,threshold_pct,timestamp_ms}` + upstream rx bytes sampling | `upstream::run` reads interface RX byte counter + `metrics.events_ingested` delta → webhook POST/BGP announce | interface RX bytes over elapsed wall seconds (poll_ms); utilization vs link_capacity_mbps; cooldown monotonic Option<Instant> (A-006) | no queue; one sample per poll; webhook bounded 5 s timeout; cooldown cap 86400 sanity | not persisted; webhook external; BGP announced state process state | `src/engine/upstream.rs:15-100` | VERIFIED (A-006 local timing/startup); rest PARTIAL |
| D-XDP | BPF map counters/state: v4/v6 drop counters, wire_pass, parse_fails, blocked-IP map, trusted overlay, autonomous config/state; userspace `xdp counters read` logs | eBPF classifier updates per-packet; userspace enforcement reads maps; metrics mirrors selected xdp_* counters | per-packet events; no wall time in counters; userspace reads on enforcement tick | bounded maps; parse failures PASS (fail-open counted); byte order explicit be16 (A-004) | kernel maps volatile (map loss resets); not persisted | `crates/ramshield-xdp/ramshield-xdp-bpf/src/main.rs:69,446`; `crates/ramshield-enforcement/src/xdp.rs` | VERIFIED for A-004 parser bound; other maps PARTIAL |
| D-SHM | SHM rule entries: probe key (splitmix64), `RuleIdentity {family, prefix_len, net_hi, net_lo}`, tier, TTL; C readers | detection subnet scan → SHM publish (subnet_tier != ALLOW, non-key0) → external C reader lookup | rule TTL `subnet_burst_ttl_secs*1000`; key0 reserved sentinel refused + warned | table bounded; publish saturation metric; identity family disambiguates hash collisions | shared memory external ABI; not Rust-persisted | `crates/ramshield-cgnat/src/shm.rs:165`; `subnet_scan.rs:250-330` | PARTIAL |
| D-MESH | Mesh gossip/CRDT datasets: `AworsetBlocklist` entries/tombstones, recovery snapshots/pagination, HLC state, broadcast report; metrics mesh_record_ban/unban, purge_ticks, hlc_ticks | enforcement WAL/journal → mesh broadcast → peer merge; recovery snapshot pages | HLC/lamport causal stamps; LSN durability ack (`mesh_ackable` except MeshAdmissionRejected) | capacity admission reservation (A-002); MAX_INCOMING_QUEUE; recovery entry caps | aworset state WAL-backed / snapshot checkpoint; replication wire frames | `crates/ramshield-mesh/src/aworset.rs`; `crates/ramshield-mesh/src/transport.rs`; tests mesh_acceptance | VERIFIED for A-002 admission/durability; broad mesh surface PARTIAL |
| D-BGP | BGP session/announcement state (OPEN/keepalive, RTBH/FlowSpec encoded announcements, announced-prefix set) + `bgp` counters | engine/bgp.rs + intelligence → session wire; reconnect clears announced set and reconciles diff | BGP timers in session; no rate window metric | authorized prefix + cap bounds; encode tests | in-memory session; external BGP peer wire | `crates/ramshield-bgp/src/session.rs`; `src/engine/bgp.rs` | PARTIAL (live peer wire NOT RUN per docs) |
| D-CKPT | Checkpoint snapshot datasets: `IpBlockSnapshot` (ip,reason,since_ns,expires_at_ns abs wall), `CidrSnapshot` abs wall deadline, mesh_state; `SnapshotRestore` seeds | engine checkpoint loop build → JSON file; boot `restore_from_snapshot` → Store/expiry seeds | absolute Unix ns deadlines; restore classifies against `now_ns` wall; monotonic not persisted | MAX_ACTIVE_CIDRS prevalidated; ownership-scoped rollback; fatal `SnapshotRollbackFailed` (A-001) | WAL dir snapshot file, replay tail from snapshot LSN; not exported | `src/engine/checkpoint.rs:27-303`; boot.rs:510-575 | VERIFIED (A-001/R1); field-level contract PARTIAL |
| D-DISC-SRC | Events with no producer source identity: `l7.host_hash==0` or absent l7 classified None → `WindowAccounting.unidentified`; source_key None | IPC handlers tee → owner classify; completed window `source_key: None` | per-window count local; not in health; window ledger unaffected | drop counters separate; no fabricated keys | not exported; no fake source cardinality in profiles | `src/engine/discovery.rs` classify/WindowAccounting; tests A-007/A-008 | VERIFIED |
| D-DASH | Dashboard/IPC snapshots & API exports (metrics text, summary, status, module stats, pipeline flow, protection state, subnet rows, history ring 80) | Engine state/metrics → dashboard HTTP routes / IPC responses | point-in-time snapshots; history ring drops counted `history_drops` | bounded history ring; auth gating | HTTP/IPC egress only; no persistence | `crates/ramshield-metrics/src/types.rs`; `src/dashboard`; `src/ipc/server/handlers.rs` | PARTIAL |

## 3. Direction and identity semantics (§12.6)

- Native capture / XDP: ingress relative to captured interface (`PACKET_IGNORE_OUTGOING=1`); `events_shed`, `ipc_event_drops` are IPC ingress relative to ramshield process.
- `upstream.observed_bps/observed_rps`: bytes received on configured upstream interface (rx counter delta) over wall seconds; bytes ingested by detection (`events_ingested` delta) — not symmetric with packet wire bytes.
- Event `bytes`: payload bytes carried by producer event (IPC telemetry or capture frame), direction ingress toward protected service as declared by producer.
- Subnet identity: IPv4 /24 vs IPv6 /64 disjoint via family tag (A-003); reverse index keyed by same `subnet_key_u128`; host bitmap IPv4-only, IPv6 cardinality from windowed reverse index + future-timestamp rejection (A-010).
- Time domains: persistence/checkpoint and event timestamps are wall-clock Unix ns (`now_ns`/event `timestamp_ns`); rate windows and discovery health windows use wall UTC hour / monotonic `mono_ns` where noted; `upstream` uses `Instant` monotonic cooldown (A-006).


## 4. Families checklist (§12.5) coverage

| Family | Exists | Evidence / status |
|---|---|---|
| A. Packet ingress observations (AF_PACKET/TPACKET_V3, XDP) | yes | `src/engine/native.rs`; BPF `crates/ramshield-xdp/.../main.rs`; PARTIAL |
| A. Packet/byte counts + protocol/transport/address/port observations | yes | native parser -> ConnectionEvent; `l7` metadata; PARTIAL |
| A. Interface/direction/VLAN/tunnel/fragment/encap metadata | partial | interface known; no VLAN/tunnel/fragment encap dataset found; UNKNOWN/NOT PRESENT |
| A. Per-flow / per-service observations | partial | service = producer host_hash (`l7`); no full flow table; PARTIAL |
| A. IPC-provided traffic events/counters | yes | `src/ipc/server/handlers.rs` single/batch events; PARTIAL |
| A. Mesh-received state/peer observations | yes | aworset/recovery/transport; PARTIAL |
| A. BGP route/peer/intelligence inputs | yes | bgp + bgp-intel crates; live wire fake-peer reconnect test `engine/bgp.rs::live_peer_disconnect_reconnects_and_reannounces` (F-INT-07); PARTIAL for wider BGP-intel route efficacy |
| A. Kernel map and shared-memory observations | yes | XDP maps + ramshield-cgnat shm; PARTIAL |
| A. Configuration-derived thresholds/parameters | yes | `ramshield-config` validated config flows into detection/forecasting; PARTIAL |
| A. External health/webhook/upstream integration signals | yes | upstream rx counter sampling + webhook POST; PARTIAL |
| B. Worker-local counters/maps | yes | `IpAgg` local maps; VERIFIED window (A-005) |
| B. Shared pre-aggregation datasets | yes | `pre_aggs`; VERIFIED (A-005) |
| B. Packet/byte profiles and traffic distributions | yes | `TrafficCounters`, `HourSummary`, discovery profiles; PARTIAL |
| B. Per-IP/subnet/service/protocol/direction aggregates | yes | IpRecord counters; SubnetRecord; discovery service profiles; PARTIAL |
| B. Event rates and rate windows | yes | `events_last_second` full-window rate (A-005); forecast hw_rps; VERIFIED local |
| B. Sliding/tumbling window state | yes | subnet 4 s tumbling; discovery 1 h; estimator 1 s; PARTIAL |
| B. Burst/pulse/temporal correlation | yes | IpRecord pulse tracker; adaptive breach; tests; PARTIAL |
| B. Cardinality estimates/sketches | yes | HLL/unique window; subnet bitmap/index; discovery cardinality sketches; PARTIAL |
| B. Detection scores/confidence/threshold comparisons | yes | threat_score, anomaly/forecast/entropy modules; PARTIAL |
| B. Forecasting features/predictions/model state | yes | forecaster hw_* priors/forecasts; PARTIAL |
| B. Discovery profiles/completed windows/quality/calibration | yes | ledger/profile/health; VERIFIED window accounting (A-007/A-008) |
| B. Enforcement admission/resident/occupancy/reconciliation counters | yes | enforcement service queues/metrics; PARTIAL |
| B. Mesh replication/ack/recovery/convergence | yes | aworset/mesh metrics; VERIFIED admission (A-002) |
| B. BGP announcement/reconciliation state/counters | yes | engine/bgp.rs; PARTIAL |
| B. Resource/operational queue depth/drops/memory/latency | yes | metrics native/ipc queue depth, capacity exceeded, drop counters; PARTIAL |
| C. Prometheus metrics endpoint | yes | `crates/ramshield-metrics/src/prometheus.rs` registry above; VERIFIED export mapping |
| C. Dashboard/API metric responses | yes | dashboard routes + IPC; PARTIAL |
| C. IPC responses/status snapshots | yes | handlers.rs responses; PARTIAL |
| C. Logs/structured audit events exposing metric values | yes | tracing logs (xdp counters read, flush_batch summaries); PARTIAL |
| C. Detection alerts/event summaries | yes | mitigation emission + block records; PARTIAL |
| C. Forecast outputs/prediction state | yes | forecaster tick outputs + metrics bits; PARTIAL |
| C. Enforcement decisions/dataplane status | yes | enforce service + XDP counters; PARTIAL |
| C. Mesh state transfer/acks/recovery responses | yes | mesh frames/recovery pages; PARTIAL |
| C. BGP announcements/withdrawals/route attributes | yes | bgp session encode; PARTIAL |
| C. SHM records consumed by external C | yes | ramshield-cgnat shm + C bench; PARTIAL |
| C. Operator reports/diagnostics/health endpoints | yes | dashboard summary/health; PARTIAL |
| C. Exported profile/discovery data | yes | discovery data_path JSON; PARTIAL |

## 5. Known gaps / open items for independent review (§12.11 items 6-8)

- **Internal/unexported metrics fields (5)** (in `Metrics`, no Prometheus emit): `ipc_active_connections`, `last_batch_events`, `last_batch_promoted`, `last_batch_blocks`, `history_drops` — consumed internally/dashboard or diagnostic-only; deliberate non-export (dashboard/status paths own them).
- **Derived Prometheus metrics (2, not `Metrics` fields)**: `ramshield_uptime_seconds` (process uptime) and `ramshield_bloom_fp_ppm` (false-positive estimate computed from `bloom_bits`/`bloom_inserts_epoch`) — exported by `prometheus.rs` alongside the 97 field-backed metrics.
- **Conflated counter**: `events_rejected` documented as aggregate of `ipc_event_drops` + `ipc_auth_rejections` + `ipc_rejected_connections`; consumers must not sum both.
- **Discovery drops semantics**: `ramshield_discovery_drops_total` combines producer tee overflow (A-007 counted), owner record_batch failures and flush failures; per-window health uses the producer atomic delta, not the metric total.
- **Name/semantics**: `events_last_second` stores a RATE (events/s over the full batch window), not a count; field name retained for compatibility (`record.rs`, F7).
- **Direction**: `upstream observed_bps` is interface RX relative to host upstream NIC; `events_ingested` counts IPC events; do not equate.
- **Timestamp domains**: wall `timestamp_ns` on events/checkpoints vs monotonic `mono_ns` rate windows and `Instant` upstream cooldown; future wall timestamps rejected in IPv6 freshness (A-010).
- **Not independently reviewed**: this inventory v1 is generated/anchored from source; full per-row producer→consumer tracing for every `MS-*` metric and all indirect consumers remains open. Metric coverage stays PARTIAL per §12.11 until reviewer acceptance.


## 6. Verification

Document created from source anchors listed above at commit `168f6ba7` (branch `audit/2026-12-19-remediation`). No runtime claims beyond tests cited per dataset; rows marked PARTIAL/UNKNOWN are not certification.

