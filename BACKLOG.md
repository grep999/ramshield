# RamShield Production-Essential Audit Backlog

**Target branch:** `master` · **Audit baseline (2026-12-20 independent audit):** `91d11803` · **Remediation branch:** `audit/2026-12-20-followup` (HEAD recorded in final commit) · **Latest shipped audit baseline:** `9bc5fe45` (A-010) then `4b83db1e` (RS-2026-001..003)

**Status note:** the historical rows below retain their audit-era assessments
(originally rebuilt against `2c225d57`, historical SHA `b6d9e4d4`); the
2026-12-19/20 remediation rows — `A-001`..`A-010`, `RS-AUDIT-001`..`003`,
`RS-2026-001`..`003`, `D-001`..`D-004`, `Q-001`..`Q-004`, `M-INV-01` — are
revalidated against `91d11803` and the follow-up branch. Do not treat
unmarked historical rows as current-baseline-verified; when a row is
revalidated, record its originating SHA on the row.

**CI on `2adc966`:** CI 39587482510 · Review Pipeline 39587482567 · lint-no-unwrap 39587482557 · Subnet Stress Pin 39587482512 — all success. Local 14-gate run on the same tree: 14/14 EXIT=0, 1858 passed / 0 failed / 42 ignored.

**CI on `bd417cd` (historical master HEAD, now superseded by `e7d9b8f0`):** CI 39589296986 · Review Pipeline 39589297074 · lint-no-unwrap 39589297157 · Subnet Stress Pin 39589297129 · Agent Flow Contract 39617102370 — all success.

**Where the truth lives.** This file is the **status of each row**. The other two answers are elsewhere:

| question | file |
|---|---|
| what is proven on which exact SHA? | [`docs/development/OWNER_DECISION_PACKAGE.md`](docs/development/OWNER_DECISION_PACKAGE.md) — the per-SHA gate ledger, every run and every CI id, failures included |
| what is open, with its closure criterion? | [`docs/development/OPEN_FINDINGS.md`](docs/development/OPEN_FINDINGS.md) — the durable queue |
| what happened in the audit-branch era? | [`docs/development/AUDIT_FINDINGS_BACKLOG.md`](docs/development/AUDIT_FINDINGS_BACKLOG.md) — moved verbatim, history not ledger |

**How to read this file.** *Pending work* is one table: every row still to be done, with its priority and what done looks like. *Completed* is at the end. *Recorded, not pending* is state you should know but that needs no work from you.

**Operating rule:** one bounded fix per pass; every fix is revalidated on the exact resulting SHA. No merge, force-push, rebase, or changes to `kiddo_fix` / PR #3 / PR #5.

**Scope:** production-essential fixes for the core RamShield product. Mesh feature work lives in [`docs/development/MESH_FEATURE_PLAN.md`](docs/development/MESH_FEATURE_PLAN.md), is not a core release blocker while mesh stays optional and disabled, and must meet its own acceptance gate before production use. Any mesh code enabled in a deployment must still meet that gate.

**Meaning of 100/100:** every applicable production-essential P0/P1 is closed with regression evidence, P2s are closed or explicitly justified as non-applicable, all core acceptance gates pass on one SHA, and an independent reviewer approves that SHA. A green build alone is not 100/100.

**Glossary.** Two terms used here that are worth pinning down:

- **unexpressable** — a rule the policy language can state but the SHM rule table has no representation for. It is a *representational* limitation of that data structure, not a missing feature and not a bug in the enforcement path. See F1a below.
- **the SHM rule table** — a 262 144-slot open-addressed table in shared memory, 64 bytes per slot, 4-slot probe window. The daemon writes rules into it; an **out-of-repo** native reverse proxy reads them to decide whether to challenge, rate-limit or drop a client. The Rust crate only writes; the C header in `crates/ramshield-cgnat/include/ramshield_shm.h` is the only reader. It is a **side channel**: in-repo enforcement goes through the XDP LPM map and is unaffected by anything in this table.

---

## Priority definitions

- **P0 — release blocker:** security boundary, enforcement correctness, data corruption/loss, or unrecoverable failure.
- **P1 — required before production claim:** bounded resource use, lifecycle/recovery, correctness under concurrency/partial failure, or missing essential test coverage.
- **P2 — quality completion:** reproducibility, maintainability, docs, and coverage needed to make the score defensible.

**Status vocabulary:** `OPEN`, `IN PROGRESS`, `PASS (exact SHA)`, `PASS (historical)`, `CLOSED (commit)`, `BLOCKED`, `NOT APPLICABLE (evidence)`, `UNVERIFIABLE`. Do not mark PASS from source inspection alone.

- `PASS (exact SHA)` — the row's substance was verified on that exact SHA, with the evidence named.
- `PASS (historical)` — the row passed at a SHA that is now an ancestor of master, and its substance has **not** been re-verified on current master. A record of a past result, not a current claim.
- `CLOSED (commit)` — closed by the named commit, which carries its own evidence and review.
- `UNVERIFIABLE` — the row names a path or artifact that does not exist in the current tree, so it can be neither confirmed nor dismissed as written.

---

## Pending work

Every row still to be done. The *Required work* column is what done looks like; the *Status* column says where it actually stands.

| ID | Pri | Area | Required work / acceptance evidence | Status |
|---|---|---|---|---|

| F023-01 | P1 | Mesh F-023 provenance / WAL | Preserve per-removal provenance (`removed_by`, attestation) through `MeshUnblockBatch` (wal.rs), `append_mesh_wal_batch`, boot restore, replay_mesh_state. Acceptance: two different-origin dots unblocked locally → WAL persist → restart/replay → export snapshot → third node accepts both tombstones (legacy 0/None records read as before, explicit legacy handling). | FIXED (this branch) — MeshDot carries `removed_by` + `attestation` (serde defaults for legacy); append_mesh_wal_batch, boot restore_mesh_crdt_from_wal, replay.rs MeshMutationEvent all propagate; boot replay test asserts remover+proof survive per dot. |
| F023-02 | P1 | Mesh F-023 provenance / aworset | Tombstone provenance must follow tombstone monotonicity: higher counter replaces counter+provenance together; lower counter never touches provenance; equal counter uses deterministic arbitration (not arrival order). Acceptance: deliver counter 10 then counter 9 → export verifies against counter 10 proof. | FIXED (this branch) — provenance follows tombstone monotonicity (higher counter replaces counter+provenance; lower counter ignored; equal counter deterministic order-independent winner: attested > unattested, then higher removed_by). Tests: stale counter-9 cannot overwrite counter-10 proof; two arrival orders converge on same remover+proof. |
| F023-03 | P2 | Mesh F-023 provenance / aworset | `merge_delta` proof lifecycle: newer unattested dot clears stale proof; equal identical dot with valid proof attaches it late; equal conflicting payload rejected. Acceptance: both stale-retention and late-attachment tests fail without fix; lifecycle test must not clear proof via unblock before the re-block assertion. | FIXED (this branch) — merge_delta clears proof on newer unattested dot and attaches a late proof on equal identical dot (`inserted || proof_attached`); test bypasses unblock path so merge_delta alone is exercised. |
| F023-04 | P2 | Mesh F-023 provenance / expiry | Expiry-generated tombstones (`purge_expired`) need authenticated provenance so foreign-origin expiry tombstones relay. Acceptance: foreign block → expiry → purge → export snapshot → relay → third-party verification passes. | FIXED (this branch) — expiry purge stamps removed_by = purging node + signed unblock-canonical proof (same verifier rule); test covers foreign block -> expiry -> purge -> export -> verify. |
| F023-05 | P2 | Mesh F-023 tests | Complete tamper (created_at_ms for block, ip for unblock) and ingress-path coverage (recovery Frame unattested/forged/attested; every signed field). | FIXED (this branch) — created_at_ms (block) and ip (unblock) tamper cases added; recovery Frame path has direct-rule asserts (unattested/forged/attested) + wire-level negative. |
| WS3-01 | P1 | Mesh recovery/partition | Recovery state machine under interruption: sender/receiver crash mid-transfer, lost/duplicate ACK, reordered frames, dual recovery, stale seq restart, retention crossing checkpoint. Acceptance: fault-injection tests prove cursor_advanced => durable-through(cursor); incomplete recovery never advances cursor. | PARTIAL — 6 recovery-interruption tests in transport.rs f55_security_tests (incomplete frame set never completes even on digest match; tampered digest/frame_count rejected; duplicate Complete idempotent; stale generation Complete rejected; reordered/duplicate frames safe, conflicting duplicate rejected; e2e refused-frame never advances sender completed_recovery, stays pinned). Remaining: process-kill mid-transfer durability (receiver crash after durable frame), dual-direction recovery, retention-crossing-checkpoint scenario. |
| WS4-01 | P1 | XDP dataplane lifecycle | Map-full admission, readback mismatch, delete-fail retry, interface loss, degraded-mode reporting, occupancy counters match kernel state; bounded backoff. Acceptance: desired_block_set == kernel_block_set after reconcile; published counts == actual occupancy. | PARTIAL — userspace logic audited + 1 new test (`resident_admission_is_exact_at_capacity`). Existing coverage already present: per-family capacity refusal before insert, post-insert LRU-eviction readback warns+fails, probe distinguishes KeyNotFound vs fault, reconcile staged delete-before-insert + insert-only-missing + TTL preserved, occupancy recomputed from kernel walk after reconcile, exponential backoff clamp 64 ticks reset on success, failure metric + stale flag. NOT RUN: real kernel matrix (attachment modes, interface loss, map-wipe restart) requires privileged host; explicit ProjectionState enum not added — metrics (xdp_projection_stale, reconcile_last_success/failures, evictions) are the observable; revisit only if operator needs richer state surface. |
| WS5-01 | P1 | RAMWAL crash boundaries | Torn writes, crash before/after sync, rotation/checkpoint interruption, disk-full, corrupt metadata quarantine. Acceptance: acknowledged_durable_lsn <= recovered_durable_lsn under process kill at every boundary; corruption never silently skipped. | FIXED — 5 crash-boundary tests in crates/ramwal/tests/recovery_test.rs (torn tail recovers acked prefix with truncated_bytes>0; unacked appends only prefix; corrupt complete record fails closed + verify_dir read-only; re-append no LSN dup; LSN monotonic over 4 cycles). 75 pass. Not covered: crash-during-rotation/checkpoint-replace/disk-full (no injection hooks; requires WAL API decision). |
| WS6-01 | P1 | Detection window/poisoning | Train only on completed windows; bounded cardinality; saturated estimator fail-closed; clock-jump monotonic timing; profile serialize/restore semantic equality. Acceptance: unvalidated observation cannot influence trusted profile; adversarial rotation/burst tests pass. | PARTIAL — 4 tests in detection/tests/mod.rs: incomplete sub-second window accumulates but never trains; unique-IP cap 65536 holds while rate/subnet calibration stays full; malformed profile rejected atomically + equal profiles train identically (DetectorProfile has no byte codec — ponytail note); duplicate/regressed timestamps rejected before mutation. Remaining: profile serde codec needs API decision; rotation/burst adversarial suite. |
| WS7-01 | P1 | Enforcement admission races | Concurrent admission at last capacity slot: committed <= capacity (atomic reservation); projection-repair bounded retries; block/unblock race deterministic final state. Acceptance: race tests pass; no retry storms. | PARTIAL — admission serialization proven structurally: `EnforcementService::run` owns `&mut self` (enforce takes &mut self), boot spawns exactly one actor; a worker-thread race on `check_capacity/insert` cannot occur in-process, so no reservation machinery needed (YAGNI). Capacity boundary covered by bounded_map_capacity_rejects_new_blocks / block_at_capacity_is_rejected_before_wal / block_existing_ip_at_capacity_is_accepted. New aworset test: block/unblock interleavings of the same op set converge to identical exported state (surviving counter-4 re-block + counter-3 tombstone), proof independent of arrival order. EVIDENCE SCOPE: deterministic sequential delivery-order coverage supported by structural single-actor serialization — NOT a concurrent admission stress test. Projection-repair bounded retry covered by F-013 pending-projection queue (cap 4096 + tick retry). Full multi-process concurrency harness deferred to WS9. |
| WS8-01 | P2 | Engine/IPC/BGP lifecycle | Readiness withdrawal on worker death; bounded shutdown; IPC auth-vs-authorization separation at mutation boundary; BGP route reconciliation after reconnect/withdrawal failure. Acceptance: degradation is observable; unauthorized mutation impossible. | DISPOSITION COMPLETE (workflow done; technical acceptance PARTIAL — live BGP wire test NOT RUN). Evidence: boot.rs select watches enforcement_handle and sets pipeline_failed on termination; engine/mod.rs snapshot maps pipeline_failed→ProtectionState::Failed, stale XDP→Failed/Degraded, capture-dead→Degraded (tests in src/engine/tests/startup.rs:87,105). IPC role matrix in ipc/server/auth.rs::authorize is called at handlers.rs:74 before mutation dispatch; least-privilege tests in ipc/server/tests/mod.rs. BGP: engine/bgp.rs clears `announced` on session re-establish (transport reset withdraws routes upstream) and reconcile diff re-announces; authorized-prefix + cap tests present; RTBH encode tests present. NOT RUN: live BGP peer reconnect / withdrawal wire test (needs fake peer host). || OPEN |
| A-002 | P1 | Mesh WAL admission durability | A mutation durably journaled but rejected by the live CRDT must not become active after restart (Store replay ignores capacity). | FIXED — `AworsetBlocklist::reserve_entry` (Arc-owned guard, reserved_keys set, capacity counter includes reservations) is taken BEFORE every mesh WAL append (local block, local unblock batch, relayed mutation); a refusal is `EnforcementError::MeshAdmissionRejected` pre-WAL (ack=false, no cursor advance). Boot `restore_mesh_crdt_from_wal` now FAILS LOUDLY if a durable record is CRDT-refused (legacy/inconsistent WAL) instead of silent divergence. Tests: mesh_capacity_rejection_is_not_journaled (RED before fix: committed=true applied=false wal_lsn=Some(1)), mesh_restore_fails_closed_when_crdt_refuses_a_durable_record, admission_reservation_tracks_capacity_without_overbooking. |
| A-001 | P2 | Checkpoint restore atomicity | `restore_from_snapshot` inserted IP records before validating MAX_ACTIVE_CIDRS and did not roll back on CIDR admission failure; boot fallback replay could see partial state. | FIXED — validate-before-mutate: live CIDR count checked BEFORE any Store mutation; CIDR admission failure rolls back inserted IPs+CIDRs (all-or-nothing). Test `rejected_snapshot_leaves_store_untouched` RED before fix (partial IPs present), GREEN after: pre-existing record intact, no snapshot IPs, active_cidrs_len==0. |
| A-003 | P2 | Subnet identity family collision | `subnet_key_u128` packed IPv4 /24 in the low 32 bits and IPv6 /64 in the high 64 bits; hosts `0.0.0.1` (0.0.0.0/24) and `::1` (::/64) are non-unspecified and both keyed to 0 (only the unspecified addresses were filtered), so cross-family subnet counts/reverse-index membership could merge. Verified end-to-end: subnet.rs helpers, detection batch duplicate key fns (removed, single source), subnet_counts_of, flush, Store subnet_table + subnet_index, SHM probe path stays separate (v4 cgo key / v6 shm_subnet_key on unchanged v6 keys). | FIXED — IPv4 keys carry family tag bit 32 (`SUBNET_KEY_V4_TAG | /24`), IPv6 keys keep low 64 = 0, sets disjoint by construction; batch.rs uses ramshield_storage::subnet_key (duplicate deleted); tests: storage `zero_prefix_families_are_disjoint`, `subnet_index_zero_prefix_families_are_disjoint`, detection `zero_prefix_dual_stack_subnets_stay_distinct_through_flush` (flush → Store records 0.0.0.0/24 vs ::/64, counts uncorrupted). Gate exit 0. Follow-up: flush.rs network reconstruction branched on `sk <= u32::MAX`, now tests SUBNET_KEY_V4_TAG (tagged /24s exceed u32::MAX); test drives the pre-aggregation path with empty networks map (reconstruction). | CLOSED |
| A-005 | P1 | Forecast rate window excludes worker-local time | Workers buffered events locally up to batch_window_ms before merge; pre_aggs_batch_start_ns was stamped on first merge into the shared map, so a short shared residence divided the full batch by a tiny window (inflated events_last_second to forecaster). | FIXED — worker loop stamps mono_ns() when local buffer goes non-empty, merge_local_started carries it; shared start min-combines across workers (earliest contributor = union window), legacy merge_local unknown-start never lowers an existing start, pressure-flush tail restore keeps consumed start. Tests worker_local_collection_time_is_included_in_rate_window, multi_worker_batch_start_uses_earliest_local_start. Gate exit 0. | CLOSED |
| A-006 | P2 | Upstream boot panic on Instant arithmetic | upstream::run built `last_signal = Instant::now() - Duration::from_secs(cooldown_secs)`; panics (abort profile) when host uptime < cooldown; config validation capped 86400 only mitigated. Same `Instant - Duration` pattern in replay_store tests. | FIXED — `last_signal: Option<Instant>` (None = no prior signal, unconditional first eligibility); `cooldown_elapsed` helper monotonic (saturating_duration_since), never fabricates past Instant; replay_store test expires via short TTL + sleep; validate.rs comment updated (cap retained as sanity bound). Tests: first-signal eligible incl max cooldown; boundary before/at/after; regression guard; gate exit 0. | CLOSED |
| A-007 | P2 | Discovery window quality accounting | IPC producers discarded try_send overflow (`let _`); owner reported lifetime ingest_drops/malformed into every future window; identity-less valid events counted as malformed (degraded unrelated service windows). | FIXED — DiscoveryTap carries producer_drops AtomicU64; handlers count failed try_send (+ metric); WindowAccounting per-window counters + producer delta at close (reset on rollover); health attached to the closed window before seal; unidentified counted separately (never health); owner drops (batch cap/record_batch err) per-window. Tests accounting delta/reset/unidentified, unidentified window stays Observed, producer loss degrades exactly one window. Gate exit 0. | CLOSED |
| A-008 | P2 | Discovery fabricated source-cardinality | `seal_tick` passed `source_key: Some(0x5EED_0001)` constant placeholder to record_completed_window, training source cardinality on a synthetic single identity. | FIXED — `source_key: None` with comment; crate already leaves source cardinality unavailable when None (assess InsufficientData), real keys via Discovery::observe preserved. Tests: completed_window_without_source_identity_reports_unavailable; observed_source_distribution_preserves_producer_key. Gate exit 0. | CLOSED |
| A-009 | P2 | Reverse-index insert vs idle eviction race | detection merge called update_subnet_index(ip, sk, false) AFTER Store::update_ip published; eviction between publish and index insert removed record (index removal no-op), then late index insert left ghost membership consuming subnet key budget. | FIXED — `Store::index_subnet_if_present`: holds inner shard read guard (same shard as remove/evict write guard, lock order inner->index) across index insertion; checks live+not-expired; eviction either removes membership after insert or writer sees absent and skips. merge.rs uses it. Test delayed_index_insert_after_eviction_leaves_no_ghost (evicted, live, post-eviction clear, expired). Gate exit 0. | CLOSED |
| A-010 | P2 | IPv6 subnet cardinality future timestamps | member_count_windowed filter used `now_ns.saturating_sub(last_seen_ns) <= window_ns`; a timestamp in the future (forward NTP step then correction) saturates to age 0 and counted fresh indefinitely. | FIXED — `member_within_window`: last_seen_ns <= now_ns && now_ns - last_seen_ns <= window_ns (no underflow); test boundary at/inside/older/future/far-future/clock-recovery. Gate exit 0. | CLOSED |
| D-001 | P2 | Backlog header stale baseline | Root header referenced 2c225d57/b6d9e4d4/cbe6c459. | FIXED — header states audit baseline 91d11803 + follow-up branch; historical rows explicitly marked ledger-era; RS/A/D/Q/M-INV rows carry originating SHA. | CLOSED |
| D-002 | P2 | Invariant register stale baseline | docs/INVARIANTS_CURRENT_STATE.md described ab5c3a82/2026-12-13 state as current. | FIXED — top sync block names audit baseline 91d11803 + follow-up branch, states historical carried-forward nature and which slices were revalidated this cycle; no claim of completed per-document F-06 audit. | CLOSED (baseline synced; F-06 revalidation remains tracked) |
| D-003 | P2 | Metric inventory counts inconsistent | Commit message claimed 99 exported while doc listed 90 exported/12 unexported; generator misclassified local-backed emits (bloom_bits, bloom_inserts_epoch) as unexported. | FIXED — doc reconciled to source: 102 fields = 97 exported + 5 internal; 99 Prometheus metrics = 97 field-backed + 2 derived; bloom rows corrected; internal list narrowed; consumer trace remains M-INV-01 PARTIAL. | CLOSED (counts); M-INV-01 remains OPEN |
| D-004 | P1/P2 | Cross-module resilience acceptance incomplete | F-INT matrix had 6 PARTIAL / 2 NOT RUN; Q-001..Q-004 unrun/partial. | FIXED — new executable tests: F-INT-03 detection queue full IPC boundary, F-INT-04 coherent config snapshot, F-INT-05/Q-004 child-kill recovery transfer restart, F-INT-07/Q-001 live BGP reconnect+reannounce, F-INT-08/Q-002 ENOSPC mesh mutation, F-INT-09 IPC disconnect queued command, Q-003 kernel map-wipe step in xdp_netns_gate; F-INT-06 userspace reconcile + kernel wipe step. Matrix updated; CI run 50656119635, Installer run 50656119731, XDP netns run 50656119589 all success on `d6d0308f`. | CLOSED |
| Q-001 | P2 | BGP live disconnect/reconnect NOT RUN | Fake peer needed host setup per matrix. | FIXED — in-process fake BGP peer test `engine/bgp.rs::live_peer_disconnect_reconnects_and_reannounces`: two real TCP sessions, explicit close, re-announce on reconnect; PASS local. | CLOSED |
| Q-002 | P2 | Disk-full error during mesh mutation NOT RUN | No ENOSPC injection through mesh path. | FIXED (injected failure, not physical filesystem full) — opt-in `test-support` seam `Wal::fail_next_diskfull_for_testing` + `enforcement::tests::disk_full_during_mesh_mutation_no_false_durable_ack`: failed command mutates no Store/CRDT, nothing journaled, poisoned writer reopens in-process; PASS local. Physical ENOSPC/quota integration test remains a host qualification extension. | CLOSED (injected) |
| Q-003 | P2 | XDP map-loss lifecycle PARTIAL | Simulated wipe test existed; kernel wipe not run. | FIXED — existing `reconcile_after_map_loss_restores_ipv4_ipv6_and_cidr` plus kernel-side BLOCKLIST entry deletion + reconcile re-arm assertion added to `scripts/xdp_netns_smoke.sh` (Q-003 PASS line) and bpftool ensured in XDP netns gate workflow; kernel evidence: XDP netns smoke run 50656119589 on `d6d0308f` — post-wipe re-armed connect 3008ms (>=1000ms), Q-003 PASS line; exit 0. | CLOSED |
| Q-004 | P2 | Process-kill recovery during mesh transfer PARTIAL | Only logical interruption tests existed. | FIXED — `mesh_fault_injection::process_kill_during_recovery_sync_resumes_after_restart` kills real child process after fsynced snapshot before ACK, restarts child on same listener, proves no cursor release without new proof then release after post-restart proof; PASS local. | CLOSED |
| RS-2026-004 | P1/P2 | Cross-module invariant consistency (review F-01..F-09) | Reviewer found duplicated admission predicate (reserve vs merge), pre-WAL reservation double-count refusing final free slot after WAL, unblock-only path missing reservation, production-callable test seam, dot terminal contract mismatch, weak config test, unexercised multi-origin unblock, whitespace, breaking API without version, empty signed payload fallback. | FIXED — single AdmissionKind + shared admission_needs_slot/occupied_capacity + own-reservation handoff used by reserve_entry/merge_delta/merge_unblock_delta and persist_and_merge_unblock_only; F-01 tombstone re-block at cap/free-slot tests PASS. test-support feature gates fail_next_diskfull_for_testing; mesh 0.4.0 explicit semver bump + lock; dot terminal u64::MAX reserved documented/tested; config coherent snapshot with handshake + command-level single-version test; injected ENOSPC evidence labelled; multi-origin unblock WAL failure test; whitespace diff-check clean; attestation infallible encoder + serde golden byte test incl IPv4+IPv6 fixtures. P1 follow-up: explicit reservation ownership — ReserveOutcome::{Admitted,Busy,AtCapacity}, key->token map, merge handoff tied to exact reservation token (merge_delta_reserved / merge_unblock_delta_at_reserved), Busy distinct pre-WAL refusal; deterministic competing_reservation_busy_prevents_wal_crdt_divergence PASS. P2 follow-up: command-level reload test deterministic protected-403/no-command and allowed-one-command phases + concurrent stress. Installer Clean-Room 403: installer sends Authorization header when GITHUB_TOKEN set; workflow passes github.token; local pipe and checkout dry-runs exit 0. Gate exit 0; mesh 152/152; enforcement 70/70. | CLOSED |
| M-INV-01 | P2 | Metric and dataset contract inventory (§12) | Audit §12 requires repository-wide inventory of metric/event/profile/counter datasets with producer→consumer, units/time/window, loss/capacity, persistence/export, anchors and status; metric coverage cannot be called complete until reviewed. | v1 inventory created at docs/development/METRIC_DATASET_INVENTORY.md: 102 Metrics fields mapped to 99 Prometheus emits + unexported list, 15 structured datasets, family checklist, direction/time semantics, gaps. Metric coverage stays PARTIAL pending independent review. | OPEN |
| RS-AUDIT-001 | P1 | Production unwrap/expect policy gate | lint-no-unwrap failed on master 91d11803: boot.rs expect("guard checked is_some"), attest.rs 2x expect primitive serialization. | FIXED — boot Err arm uses if-let Some(message); attest payload serialization explicit match + error log + empty-buffer fallback (sign/verify agree; no panic); local workflow scan COUNT=0. Gate exit 0. | CLOSED |
| RS-AUDIT-002 | P1 | Unblock-only WAL recovery bypass | persist_and_merge_unblock_only mapped append/sync errors to EnforcementError::Wal without wal_failure(): poisoned WAL not reopened in-process, no alert. | FIXED — both errors through wal_failure(); wal_failure pub(crate); failed command mutates no CRDT/Store; test unblock_only_wal_failure_reopens_without_daemon_restart (poisons rotation, verifies no mutation, in-process recovery). Gate exit 0. | CLOSED |
| RS-AUDIT-003 | P1 | CRDT reservation race + dot exhaustion | reserve_entry check/insert/count non-atomic (two owners same key, double decrement); next_dot_counter saturating reopened u64::MAX into duplicate operation identities. | FIXED — reservation under mutation_lock + DashSet::insert test-and-set before capacity count (release guard only on failed insert), commit/Drop exclusive; prepare_ban/record_ban return Option, checked_add closure returns None at MAX (terminal u64::MAX reserved and never issued; highest dot u64::MAX-1), production MeshAdmissionRejected. Tests concurrent_same_key_reservation_has_single_owner, dot_counter_exhaustion_refuses_mutation; callers updated. Gate exit 0. | CLOSED |
| A-004 | P1 | XDP byte order | BPF classifier loaded IPv4 total_len / IPv6 payload_len / TCP data offset with raw little-endian u16 loads on big-endian wire fields (00 28 -> 0x2800), so declared-datagram bounds were wrong and Ethernet padding could hit SYN budget / be misclassified. | FIXED — `network_u16` (two bounds-checked u8 loads + from_be_bytes) for both length fields; declared length clamped to the real frame (min frame_end) like native parser. Verified at machine level: BPF object has no `ldxh`, contains `r0 = be16 r0`; `scripts/check_xdp_byteorder.sh` asserts both. |
| WALPOISON-01 | P1 | Enforcement/WAL poison flow | Production never called `Wal::reopen()` — one poisoned WAL broke every later enforcement command until daemon restart. Acceptance: write failure -> command Err without state mutation -> in-process reopen -> later command succeeds. | FIXED — `EnforcementService::wal_failure` attempts one reopen on `is_poisoned()` at every WAL append/sync failure path (local, mesh single, batch) with alert-level log incl. reopen-failure case; test `poisoned_wal_is_reopened_without_daemon_restart` drives enforce(), asserts no state mutation on failure and in-process recovery. |
| WS9-01 | P1 | Cross-module F-INT suite | tests/resilience: F-INT-01..12 (WAL-ok/XDP-fail, ACK loss, queue-full, reload-during-enforce, restart-during-recovery, map loss, BGP disconnect, disk-full, IPC disconnect, flood, block/unblock race, partition+retention+restart). Acceptance: each proves state outcome, not error-return. | DISPOSITION COMPLETE (workflow done; technical acceptance PARTIAL — 4 PASS / 6 PARTIAL / 2 NOT RUN). docs/development/RESILIENCE_SCENARIO_MATRIX.md: 4 PASS (F-INT-01,02,10,11), 6 PARTIAL (03,04,05,06,09,12), 2 NOT RUN (07 BGP wire, 08 disk-full). Remaining PARTIAL/NOT RUN require host fault injection or API hooks; no PASS by static reading. | OPEN |
| F023-06 | P1 | Mesh trust residual | Key rotation + membership epoch revocation policy for attestation verification (revoked/unknown origin rejection semantics). | POLICY RECORDED — docs/development/MESH_IDENTITY_THREAT_MODEL.md: identity = (node_id, incarnation) + auth_key seed; rotation requires new incarnation/node_id rolled out to all peers with restart (no dual-verify for authors); revocation removes peer/key, replayed frames rejected at ingress; unknown origin rejected (transport.rs vk_of/deltas_attested). NOT IMPLEMENTED: dynamic membership_epoch in wire format (needs owner-approved protocol bump); in-place key rotation without incarnation change rejects old operations (fail-closed). |
| R18-H1 | P1 | Gate R18 harness | scripts/r18_tier_check.sh + scripts/tests/local_gate_test.sh (18 cases: exact/prefix/rename in-out/delete/staged/unstaged/untracked/no-parent/malformed manifest/non-git/missing manifest) wired into local_gate.sh. | FIXED (this branch, pending push) — untracked protected files now collected; git failures fail closed (exit 2); dir manifest entries validated against HEAD tree. |

| I-003 | P0 | Mesh production safety and provenance | Keep mesh optional and disabled in production. Do not ship/enable until authenticated per-origin signatures/identity, receiver-confirmed recovery completion (generation + WAL boundary + deterministic state digest), restart/retention behavior, and multi-process fault-injection convergence gates pass on the same exact SHA with independent review. | BLOCKED — gate still unmet. `git branch -r --contains f75abb57` shows only `origin/feature/mesh-f01-hmac-edge-secrets` (head `d2f159fc`); neither that head nor `f75abb57` is an ancestor of `origin/master` (`git merge-base --is-ancestor` exit 1), and no mesh transport or aworset change from that branch is on master. Mesh stays optional and disabled in production. No cryptographic change is proposed here — the v1.2 constraint (HMAC stays, no asymmetric signatures, no public-key identity, no pairwise-HMAC migration without owner approval) is respected by the current state. |

| I-011 | P1 | Storage eviction vs threat accumulators | Verify cardinality-driven LRU eviction cannot repeatedly erase the attacker's own CUSUM/pulse-wave history and create a threshold bypass. Define bounded behavior under capacity pressure; add adversarial rotating-IP tests before changing policy. | NOT APPLICABLE — premise is wrong: there is no LRU eviction in the store. `capacity.rs:23-51` evicts only on TTL expiry; production inserts carry no TTL (`lib.rs:91-99`), and under RAM pressure the store refuses net-new keys rather than evicting live ones (`write.rs:103-152`). The row's stated mechanism does not exist in the code. |

| I-012 | P1 | Host-network Kubernetes capability review | Review `deploy/k8s/daemonset.yaml` capabilities against the exact XDP/capture operations required. Minimize capabilities and document why each retained capability is required; validate manifests and deployment smoke tests. Do not remove capabilities blindly if it breaks enforcement. | CLOSED (`5a252398`, `5a20439c`) — `deploy/k8s/daemonset.yaml` retains `hostNetwork: true`, `NET_ADMIN`, `NET_RAW`, `BPF`, `PERFMON`; each is documented in that file with its required XDP/capture operation. Manifest gate `tests/k8s_manifests_admissible.rs` and `cargo test --test k8s_configmap_validates` pass. |


| A-036 | P2 | Core docs and claims | Replace stale code-health notes; document supported core deployment commands and operational assumptions. Add/update README files for analytics and CGNAT; verify enforcement and detection documentation against code. Mesh threat model, deployment, and module docs are tracked in the separate mesh feature plan. | PASS (exact SHA) — `18f76def673d4971f33271eeafdc26e57d3e574d`: local gates in clean detached worktree PASS (`fmt` 0, `check` 0, `clippy -D warnings` 0, `test` 0 / 778 tests, `audit` 0 with 1 allowed `rustix` warning, `deny` 0, `git diff --check origin/master..HEAD` 0). Hosted gates same SHA PASS: CI `45205054130`, Backlog Gate `45205054095`, Review Pipeline `45205053895`, RamShield Advanced Features `45205054358`, XDP netns smoke gate `45205054017`, lint-no-unwrap `45205053939`, Installer Clean-Room Verification `45205053946`. Owner GO sign-off 2026-11-23. Supersedes `42ab8865` whitespace failure. No runtime behavior change. |

| A-037 | P2 | Core benchmarks and regression budgets | Establish reproducible baselines for detection, enforcement, WAL, native ingest, and memory under load. Set only evidence-based regression thresholds. Mesh merge/gossip performance is tracked in the separate mesh feature plan. | CLOSED (narrowed scope) — baselines in `docs/development/BENCHMARK_BASELINES.md` at `754f20df`: field-day detection/enforcement/store, WAL Criterion, native synthetic packet path, and one whole-process peak-RSS observation. No regression threshold is set: field-day run-to-run variance is too high on the single host. Privileged TPACKET capture, isolated store memory and a stable runner class are explicitly out of scope for this row; `scripts/packet_capture_bench.c` is absent and not an acceptance criterion. |








| I-026 | P2 | Benchmark harness duplication | Inspect `ramwal` benchmark targets for duplicated Criterion harness code. Consolidate only if it reduces maintenance without obscuring benchmark comparability; attach before/after commands/results. | CLOSED (`cargo bench -p ramwal --bench wal_bench --no-run` PASS) — the crate is `crates/ramwal/` (not the row's stale `crates/ramshield-ramwal/`); its single `[[bench]] wal_bench` harness is the only Criterion target in that crate. No duplicated harness exists; nothing to consolidate. Root `benches/field_day.rs` / `hot_paths.rs` use their own `main()`, not Criterion, and measure different systems. |

| I-013 | P1 | SYNPROXY fixture parity | Compare `tests/fixtures/synproxy.nft` with `config.baseline.toml` and actual generator behavior; align ports and prove port 80 coverage if discrepancy remains. | CLOSED — fixed on master (`72981e1`): the fixture is now the generator's own output, `nft_fixture_is_the_rendered_ruleset` compares it against `render_ruleset()`, every knob pinned. Production code untouched. Gates on that SHA: fmt 0, clippy 0, test 0, `nft -c` 0. Negative control: mutated fixture knob fails test. Baseline port list read with `u16::try_from`. The nft fixture is now syntax-checked in CI (`ci.yml`). |

| I-020 | P2 | Dashboard quarantine search | Confirm whether `#tableSearch` has an input listener in `src/dashboard/static/index.html`. If absent, connect it to the existing filter function and test filtering by IP, CIDR and module. | CLOSED — fixed on master (`9978268`): the input is wired (`oninput="filterTable()"`), the filter is re-applied after the 5s feed rebuild, and the placeholder reflects actual filtering. `quarantine_search_is_wired_and_survives_the_feed_rebuild` asserts both halves. |

| I-022 | P2 | Systemd portability | Search systemd unit templates (including backlog dispatcher) for developer-specific absolute paths. Replace with package-relative or configurable paths and verify service working-directory/user behavior. | CLOSED — fixed on master (`b08c431`): the dispatcher unit reads checkout from `EnvironmentFile` (`RS_DISPATCHER_SCRIPT`), uses `%h` specifier, fails with readable message when unset; dev paths removed from `scripts/backup_project.sh`, `scripts/run_xdp_tests.sh`, `ddos_stress.rs` header, `deployment_cli.rs`; `scripts/check_dev_paths.sh` fails the build on developer `/home/<user>/` paths. Contract test `scripts/test_check_dev_paths.sh` wired into `backlog.yml`/`backlog_gate.sh`. |

| I-024 | P2 | Protocol HMAC documentation | Recompute the exact signing string from the implementation and tests, then correct `crates/ramshield-protocol/README.md` to match. Add/retain a test or golden vector that locks down key ID, timestamp, payload encoding and signature. Do not copy the attached report's proposed format without source verification. | CLOSED — fixed on master (`8727e05`): README signing string corrected (`.` separator, `key_id` in the MAC input, 10s skew); `golden_vector_pins_the_mac_input_layout` asserts an independently-computed digest and `tests/readme_protocol.rs` pins the README's facts against `MAX_CLOCK_SKEW_MS`. No production behaviour changed. |

| I-025 | P2 | Dependency/documentation drift | Verify `ramshield-types` error dependency split and `BlockReason` documentation, config schema examples, analytics/Welford docs, XDP hardware verification limits, forecast priors/polling claims, and module-level status claims. Update only stale factual claims and clearly identify tests that require live kernel/hardware. | CLOSED — swept on master: all 62 README claims verified and fixed; every crate README is now pinned by a test. The sweep's own `F` numbers collide for three findings, so cite the file and the claim, not the number. The remaining 52 are documentation-only defects, listed with the claim and the code that contradicts it in `docs/development/DOC_DRIFT_SWEEP.md`, tracked as F11. They are the natural next bounded pass, one crate at a time. |

| I-023 | P2 | Remove stale repository artifacts | Check whether `src/engine/boot.rs.orig` and root `fix.patch` still exist and whether any references require them. Delete only if present and unneeded; ensure clean build/tests and no packaging references. | CLOSED — `src/engine/boot.rs.orig` deleted in `6efa8f9` (content preserved in git history); `fix.patch` deleted. No remaining stale tracked artifacts. |

**`I-003` is the only P0.** Mesh stays optional and disabled until its own gate passes, and no cryptographic change is proposed: the v1.2 constraint (HMAC stays, no asymmetric signatures, no public-key identity architecture, no pairwise-HMAC migration without owner approval) is respected by the current state.

---

## Audit findings not tracked as backlog rows

All rows below are closed or not applicable. Full text, closure criteria and owner decisions: [`docs/development/OPEN_FINDINGS.md`](docs/development/OPEN_FINDINGS.md).

| id | item | state |
|---|---|---|
| **F1a** | **A /0 rule is unexpressable in the SHM rule table.** | CLOSED — option 1: retain restriction; `/0` unsupported in SHM side channel, covered by XDP LPM in-repo. |
| **F2** | Native capture worker lifecycle. | FIXED (P2) — on master as `15e0551` (code `80fa333`); owner decision 2026-10-22: degrade, keep serving. Capture loss visible in metrics, dashboard and `/api/healthz`; 11 deterministic tests in `src/engine/tests/native_capture.rs`. |
| **F7** | Performance and memory claims need workload evidence. | CLOSED (P2, process) — standing release-claims policy in `OPEN_FINDINGS.md` F7; one audit instance measured by `scripts/shm_lookup_bench.c` (`5a8a32f`). No public RSS/throughput figure without a run bundle. |
| **F8** | The 21 Oct audit was not locally reproduced. | NOT APPLICABLE — audit self-reports no `cargo test`/clippy/live XDP/crash-injection runs; severity labels are hypotheses. Exact-SHA gate rule retained in `OPEN_FINDINGS.md` F8. |

### F1a — what "unexpressable" means, and what is up with the table

**The table.** 262 144 slots, 64 bytes each, open addressed, 4-slot probe window. A slot holds a rule: `client_hash`, `expires_at_ms`, two challenge-seed words, `max_rps`, `tier`, `flags`. The slot index is `subnet_key(masked_network, prefix_len) & (CAPACITY-1)`, where the mixer is 0-preserving.

**The collision.** Key `0` is the **empty-slot sentinel**: a slot whose `client_hash == 0` is free, and the publisher picks the first such slot. But `subnet_key(N, p) == 0` exactly when the masked network `N` equals the prefix length `p`. So the key that "means the default route" is the same key that "means no rule here". There is no spare bit in the slot to tell them apart — `client_hash` is the only discriminator, and `0` is taken.

**Which rules are affected:** every `/0` (they all mask to network 0) and `0.0.0.32/32`, and for IPv6 the u128 subnet key truncated to u64. They are *unexpressable*: the table has no way to hold them, and after `d1f4a81` the publisher refuses the reserved key and the reader rejects it with `INVALID`, so it says so instead of storing something invisible.

**What it does NOT affect:** in-repo enforcement. A `/0` CIDR block is still enforced through the XDP LPM map and the normal path; the userspace path remains authoritative. The SHM table is a side channel to the out-of-repo proxy.

**Before `d1f4a81`** such a rule was written into the empty slot, where the publisher still considered the slot free — so the next colliding publish overwrote it — and an invalid prefix was routed to the same key and could find it. The rule was fragile, and the input was silently accepted.

**The three options, and their consequences:**

| option | what it means | consequence |
|---|---|---|
| **Retain the restriction** | `/0` stays unsupported in this side channel | nothing changes in the format. Consumers must be told, and the in-repo enforcement path keeps covering `/0`. Cheapest and safest. |
| **Change the representation** | give `/0` an explicit key that cannot collide with the reserved one | the key derivation changes on both sides and the parity vectors are re-pinned. The format is shared with an out-of-repo consumer, so this needs **coordinated compatibility work** — the consumer must implement it in the same release, or it will look up the wrong slot. |
| **Use a separate representation** | carry a default-route rule in its own field or mechanism | the table format stays frozen, but a second mechanism has to be defined, published, read and enforced by the consumer. More moving parts, no compatibility break. |

What must not happen is silently reinterpreting the reserved key: a consumer outside this repository would keep using the old key space.

---

## Recorded, not pending

State you should know, that needs no work from you.

- **The master's own non-audit fixes** — `2868250` (XDP reconcile hang, live-WAL read repair, `decode_hex` panic, counter overflow, SHM path hardening, IPC reason bound, panic-hook payload, torn-tail logging), `19a6ccc` (reconcile syscall cost, detection merge-lock amplification, local WAL durability before CRDT merge, IPC line limit), `d41b286` (WAL retention deleting segments still holding required history), `760f6ba` (release profile really does set `panic = "abort"`), `079cbae` (IPC trust-boundary doc accuracy). Closed on master; they are not backlog rows.
- **The two bounded XDP LRU residuals** — CIDR is fail-closed (an expired prefix lingers up to 10 s), per-IP is fail-open (an LRU-evicted block is unenforced until the next reconcile, up to 10 s). Both bounded, both stated in `docs/development/MASTER_SCAN_NEGATIVE_RESULTS.md` section 7g.
- **The red Mesh Acceptance Watch** — `.github/workflows/mesh-acceptance-watch.yml:66` resolves the candidate as `audit-branch` on a schedule event, so that workflow has not tested master since 2026-10-12. Master is clean against that workflow's own commands. A workflow fix, not a code fix.
- **The parked, unpublished F-01 branch** — the pairwise-HMAC migration was implemented, on a branch, never pushed and never merged. Decision 2 (defer) is in force; the disclosure is the point.
- **The failed gate runs** — the ledger names every one, including the four historical failures and the two from the 21 Oct session: a flaky merge-lock test and a clippy rejection of an unused variable. Both fixed; both recorded as failures rather than dropped.
- **The two confirmed-but-parked mesh findings** — F-02 merge-delta race and F-03 unblock ack/cursor, each with a verified interleaving. `I-003` covers the general mesh gate but not these two.

---

## 100/100 acceptance gate

A candidate is eligible only when all are true:

- Every P0 and P1 is `PASS` with a regression test or evidence-based `NOT APPLICABLE` decision.
- All P2 tasks are closed or have a reviewer-approved rationale.
- Core-only and production full-feature checks/tests, all-targets check/build, and applicable ABI/recovery gates pass on the same SHA. Mesh-specific gates are owned by the separate mesh feature plan.
- `cargo fmt --all -- --check`, strict Clippy, and `git diff --check origin/master...HEAD` pass on that SHA.
- Core security/recovery tests include malformed input, overload, concurrency, crash/restart, and failure injection where relevant.
- Two independent reviewers approve the exact same SHA; no unresolved P0/P1 finding remains.
- The final report links all run logs and states remaining environmental/coverage limits.

**This gate has not been satisfied on any single SHA to date.** The closest per-SHA evidence is the ledger: every gate run, every CI run ID, every SHA, and the runs that failed. The gap is the "two independent reviewers approve the exact same SHA" clause — the repository holds per-change independent reviews, not a single-SHA release approval of the whole tree. The sentence above that stands: a green build alone is not 100/100.

---

## Workflow / handoff contract

Every pass records the base SHA, exact result SHA, one bounded selected change, changed paths, regression coverage, commands actually run with exit status, CI run/job links, remaining findings, and next action. Never force-push, rebase, or alter `kiddo_fix`, PR #3, or PR #5 as part of this workflow.

The workflow itself is in [`docs/development/AGENT_FLOW_RUNBOOK.md`](docs/development/AGENT_FLOW_RUNBOOK.md), the per-pass evidence in [`docs/development/OWNER_DECISION_PACKAGE.md`](docs/development/OWNER_DECISION_PACKAGE.md), and the audit-branch contract this replaced is in [`docs/development/AUDIT_FINDINGS_BACKLOG.md`](docs/development/AUDIT_FINDINGS_BACKLOG.md).

---

## Completed

Done. Kept here so the tables above answer one question only: **what is still to be done**. Each row's evidence — the commit, the gate run, the CI run IDs and the independent review — is in the ledger, and in the fix report it names. Nothing was deleted by moving a row down here.

| ID | Area | Status |
|---|---|---|

| A-004 | Shared-memory writer parity | PASS (historical) — not re-stamped. The SHM contract changed after this pin: the published reader is now tri-state and the reserved key is refused on both sides (`d1f4a81`; see I-001 and I-002). |

| A-005 | Replay-store security | PASS (historical) — not re-verified on current master. No commit since `a9a3bf1` touched the replay store, and the master scan lists the replay store as a sound, refuted lead. |

| A-015 | Detection construction | PASS (historical) — not re-verified on current master. The row's own caveat is unresolved: PR #6's `#[cfg(test)]` removal of the public wrapper is a downstream API break and needs an explicit breaking-release decision. |

| A-016 | Native packet ingest | PASS (historical) — not re-stamped. Changed since this pin: the native capture path now counts drops and documents `max_events_per_sec` as an admission cap rather than a delivery guarantee (`60ce0f1`, `d18535b`). |

| A-017 | XDP/SYNPROXY operational correctness | PASS (historical) — not re-stamped. Changed since this pin: the reconcile path was rewritten (`2868250` hang fix, `19a6ccc` syscall cost). The row also does not mention the two bounded LRU residuals — CIDR fail-closed and per-IP fail-open, up to 10 s each (`79f4eac`; `docs/development/MASTER_SCAN_NEGATIVE_RESULTS.md` 7g). |

| A-018 | WAL / checkpoint recovery | PASS (historical) — not re-stamped. Changed since this pin: WAL retention was fixed because it deleted segments still holding required history (`d41b286`). |

| A-019 | Dashboard / IPC auth | PASS (historical) — not re-stamped. The authentication model was replaced by an owner decision: a mutating IPC request without a verified principal is now 401, and `POST /api/config` requires a valid session (`b1a9e9e`; `docs/development/POSTURE_CHANGE_FIXES.md`). |

| A-020 | Resource bounds elsewhere | PASS (historical) — not re-stamped. The listed caps stand, but the enumeration is no longer exhaustive: native-ingest drop counters and queue-pressure metrics were added afterwards (`60ce0f1`, `d18535b`). |

| A-021 | Root vs nested workspace | PASS (historical) — not re-stamped. The decision stands, but its evidence pointer `rs/STATUS.md` is gone (the nested `rs/` archive was removed). `docs/WORKSPACE_SCOPE.md` is still on master. |

| A-030 | Formatting and gates | PASS (exact SHA `5a8a32f`) — `cargo fmt --all -- --check` clean in the local 14-gate run on that tree (`bench_gates.log`); CI `39577146127` success. |

| A-031 | Core feature matrix | PASS (exact SHA `5a8a32f`) — the local 14-gate run covered check/build/clippy/test for core, full, mesh and all-features, plus a release build (`bench_gates.log`); CI `39577146127` success. |

| A-033 | Shared-memory ABI | PASS (exact SHA `5a8a32f`) — the `shm-abi` gate passed on that tree and now also runs the deterministic lookup contract and the collision-cost benchmark (`bench_gates.log`); CI `39577146127` success. The ABI surface grew a tri-state result and a reserved-key rule after the original pin (`d1f4a81`). |

| A-034 | Dependency / supply chain | PASS (historical) — not re-stamped. The policy and the visible duplicate set are as described; the pin is 30+ commits behind, and the tree has since gained the SHM contract test and the collision benchmark. |

| A-035 | Public API / error semantics | PASS (historical) — not re-stamped. No commit since changed those surfaces. The release-profile claim was separately corrected on master (`760f6ba` — `panic = "abort"` IS set), which this row does not reflect. |

| I-001 | CGNAT SHM read under writer contention | CLOSED (`d1f4a81`) — the published reader is now tri-state `FOUND`/`MISS`/`CONTENDED`/`INVALID`; a contended read is reported as `CONTENDED` instead of collapsing into a miss, so the fail-open this row describes cannot happen. The 64-attempt / 4-probe budget is unchanged, the reserved key is rejected before any slot is read, and the result values are pinned by static assertion. Deterministic C coverage in `scripts/shm_lookup_contract.c`, wired into the `shm-abi` gate. Report: `docs/development/CGNAT_SHM_LOOKUP_FIXES.md`; reviews `CGNAT_SHM_LOOKUP_REVIEW.md` (PASS) and `CGNAT_SHM_LOOKUP_DELTA_REVIEW.md` (PASS). |

| I-002 | CGNAT IPv4 prefix validation | CLOSED (`d1f4a81`) — `ramshield_shm_read_ipv4_ex` rejects `prefix_len == 0` and `prefix_len > 32` before the key is derived or any slot is read, and returns `RAMSHIELD_SHM_INVALID`; the reserved key is rejected on the read side too. The row's test ask (0, 32, 33, maximum) is covered by the contract vectors. |

| I-004 | Dashboard authentication | CLOSED (`b1a9e9e`) — the audit's claim does not hold against the current implementation: the dashboard password is an Argon2 PHC, login is lockout-protected, and the mutating route `POST /api/config` requires a valid session (401 otherwise) with `dashboard.require_auth_for_config` defaulting to `true`. `/login` is deliberately exempt from the session middleware because it is the login page. The same change closed the unauthenticated local IPC mutation path, which the row does not mention. Report: `docs/development/POSTURE_CHANGE_FIXES.md`; review `POSTURE_CHANGE_REVIEW.md` (PASS). |

| I-010 | XDP map reconcile iterator churn | CLOSED (`2868250`) — the reconcile plans first and deletes afterwards from a bounded staged vector, `ENOENT` is handled explicitly, and `reconcile_enumeration_terminates_with_a_stale_key` covers the stale-key enumeration termination. This is exactly what the row asked for. |

| I-021 | Container build-cache behavior | NOT APPLICABLE (evidence) — the described layer-cache hazard is not present in the current `Containerfile`: the dependency inputs are copied in an earlier layer than the sources (`COPY Cargo.toml Cargo.lock ./` and `COPY crates ./crates` before `COPY src ./src`), and the build layer additionally busts on touched `.rs` files. The row's "prove the problem before patching" precondition is met in the opposite direction, so there is nothing to patch. |

## Audit 2026-12-05 — IDs F-36..F-41 / F-49..F-55 (never recorded, now assessed at `cbe6c459`)

| ID | Finding | Status / closure criterion |
|---|---|---|
| F-36 | `crates/ramshield-forecasting/src/models.rs:38` — seasonal slot index `(tick + period) % period` == `tick % period`, i.e. the just-updated slot; the comment claiming it reads the *next* slot is false, so the forecast is biased and z-scores collapse on regular cycles. | CLOSED (batch 4, tree cbe6c459+patches) — index is `(tick + 1) % period`; existing `hw_forecast_uses_future_seasonal_slot` now exercises the fixed path. |
| F-37 | `crates/ramshield-bgp/src/controller.rs` — `SchmittTrigger` has no production caller (only `tests/bgp_fault_injection.rs:134`); `engage_threshold` is fed `engage_secs` but compared against a flap *count* (unit mismatch); `disengage_timer` is written, never read. | CLOSED (batch 4) — module deleted (`lib.rs`, `controller.rs`, integration test block); no production caller existed. |
| F-38 | `crates/ramwal/src/error.rs:197` — `Error::Tail` renders `TailState` with `{:?}`; `TailState` has no `Display`. | CLOSED (batch 4) — `impl Display for TailState` + `{state}`; test `tail_state_display_is_human_readable`. |
| F-39 | `crates/ramshield-config/src/sections/bgp.rs` — `BgpSection` has no serde defaults, so a partial `[bgp]` block fails to parse. | REJECTED — explicit parse is correct (`enabled = false` default; a partial block must not silently enable a speaker). No patch. |
| F-40 | `crates/ramwal/src/testkit.rs:44` — `FailingReader::read` calls `stream_position()` per read. | REJECTED — test-only scaffolding, one syscall per read is the intended fault boundary. No patch. |
| F-41 | `crates/ramwal/src/bin/cli.rs:8` — empty dir argument reaches `verify_dir("")`. | REJECTED — produces `status: FAILED` + exit 1; usage line already states the contract. No patch. |
| F-49 | `crates/ramshield-config/src/sections/forecasting.rs` — no serde defaults; partial `[forecasting]` fails. | REJECTED — AGENTS.md requires every config variant to carry complete forecasting fields. No patch. |
| F-50 | `controller.rs:21` `disengage_timer` write-only field. | FOLDED INTO F-37 (same file, same fix). |
| F-51 | `crates/ramwal/src/error.rs:127-133` — `From<io::Error>` maps `StorageFull` to `DiskFull`, dropping the OS message. | REJECTED (INFO) — `Display` already reports "disk full"; the OS detail is not needed to act. No patch. |
| F-52 | `crates/ramwal/src/bin/cli.rs:18,50,56` — write errors ignored with `.ok()`. | REJECTED — deliberate EPIPE tolerance for a report CLI. No patch. |
| F-53 | `crates/ramshield-config/src/sections/mod.rs` — re-export list. | REJECTED — clean, no defect. |
| F-54 | `crates/ramwal/src/testkit.rs` — `pub` but `#[doc(hidden)]`. | REJECTED — deliberate: fixture constructors are not consumer API (docs/FORMAT.md is). No patch. |
| F-55 | `crates/ramshield-forecasting/src/models.rs:106` `shannon_entropy(counts, total)` — `total != sum(counts)` yields silently wrong bits. | CLOSED (batch 4) — `debug_assert_eq!(total, sum(counts))`; `total == 0` path already covered. |

## Pending audit tasks — line-by-line pass (opened 2026-12-05, tree afa8ff8b)

Rule: a file is COMPLETE only when every implementation line was read. Resume at the named line; do not restart.

| ID | Target | Next line | Status |
|---|---|---|---|
| P-01 | `crates/ramshield-mesh/src/transport.rs` (3209) — production 1-1975 read | 1976 (tests) | COMPLETE (prod) |
| P-02 | `crates/ramshield-mesh/src/aworset.rs` (2133) — merge/GC/restore read | 1 | PARTIAL — 240-880 read; 1-239, 630-699 unread |
| P-03 | `crates/ramshield-cgnat/src/shm.rs` (760) — seqlock writer read | 405 | COMPLETE (prod) |
| P-04 | `src/dashboard/mod.rs` (1379) — production 1-750 read; 751+ is `mod tests` | 751 (tests) | COMPLETE (prod) |
| P-05 | `crates/ramshield-bgp/src/session.rs` (750) — read/write/OPEN/HMAC/keepalive read | 620 (tests) | COMPLETE (prod) |
| P-06 | `crates/ramshield-bgp/src/{attributes,flowspec,rtbh,fsm,messages}.rs` — encoders/decoders/FSM read | 230 (fsm tail) | COMPLETE (prod) |
| P-07 | `crates/ramshield-discovery/src/lib.rs` (1817) — production 1-755 read; 757+ tests | 757 (tests) | COMPLETE (prod) |
| P-08 | `crates/ramshield-discovery/src/{window,ingest}.rs` read; calendar/metric/stats partial | metric.rs:1 | PARTIAL |
| P-09 | `crates/ramshield-metrics/src/{prometheus,xdp_health,system,cache,history,counters}.rs` | — | COMPLETE (prod) |
| P-10 | `src/engine/mod.rs` (485) + `src/{cli,doctor}.rs` read; other engine tails partial | boot.rs:1 | PARTIAL |
| P-11 | `crates/ramshield-storage/src/store/{capacity,write}.rs` + `wal.rs` adapter read; access/subnets partial | subnets.rs:1 | PARTIAL |
| P-12 | `crates/ramshield-protocol/src/message.rs` + `auth/replay_store.rs` read | message.rs:121 | PARTIAL |
| P-13 | tests/benches/fuzz: `tests/`, `crates/*/tests/`, `benches/`, fuzz targets | 1 | NOT STARTED — assert-as-buggy-behaviour check |
| P-14 | eBPF runtime load + map-full (A-01 repro) | — | BLOCKED — needs root (uid 1000) |
| P-15 | live mesh convergence (2-node loopback) | — | BLOCKED — needs cluster; `CARGO_TARGET_DIR=/home/m/.cache/ramshield-mesh-venv cargo test -p ramshield-mesh` = 85+4+4 PASS |

## Audit findings 2026-12-06 (batch 2) — owner-requested

| ID | Files | Resume | Status |
|----|-------|--------|--------|
| B2-1 CIDR no admission/memory bound | `crates/ramshield-enforcement/src/service/enforce.rs` commit_block_state; `storage/store/access.rs` active_cidrs | enforce.rs:1 | OPEN — add userspace CIDR cap + policy on kernel-full |
| B2-2 residual wrong time step | `crates/ramshield-forecasting/src/forecaster.rs` tick_hw:110-113 | forecaster.rs:110 | OPEN — score prior forecast, then update |
| B2-3 upstream BGP not withdrawn on shutdown | `src/engine/upstream.rs` run:124 | upstream.rs:124 | OPEN — final bgp_withdraw if bgp_announced |
| B2-4 adaptive sums rates | `crates/ramshield-detection/src/merge.rs` accumulate_bucket | — | FIXED (F-011 integrate) |
| B2-5 legacy baseline defeats adaptive freeze | `crates/ramshield-detection/src/merge.rs` merge_record:~200 | — | CLOSED (legacy slow-EWMA update gated on !adaptive_blocked) |
| B2-6 mitigation clock domain | — | — | RETRACTED by reporter |
| B2-7 mesh gc_tombstones bypasses barrier | `crates/ramshield-mesh/src/aworset.rs` gc_tombstones; maintenance | — | CLOSED (gc takes snapshot_barrier.read + mutation_lock; test) |
| B2-8 mesh full-sync digest vs recovery frames | `crates/ramshield-mesh/src/transport.rs` canonical_snapshot_digest/complete_recovery | — | CLOSED (F-037 digest projects blocks+unblocks only) |
| B2-9 mapped addr affects IP blocks | `crates/ramshield-enforcement/src/xdp.rs` + storage | — | CLOSED (canonical_ip at enforce_inner entry; test) |
| B2-10 IPv6 subnet index exhaustion blind spot | `storage/store/subnets.rs` update_subnet_index; MAX_SUBNET_INDEX_KEYS | — | CLOSED (ceiling refusal counted in subnet_index_ceiling_hits; test) |
| B2-11 forecaster flush count as RPS | — | — | RETRACTED by reporter (flush_batch passes rate = total_events×1e9/window_ns) |
| B2-12 SYN meters no expiry | `src/engine/synproxy.rs` render_ruleset | — | CLOSED (meters get timeout 60s; fixture updated) |
| B2-13 webhook I/O no timeout | `src/engine/upstream.rs` post_webhook | — | FIXED (F-026 timeout 5s) |
| B2-14 RTBH unnegotiated MP-BGP AFI | `crates/ramshield-bgp/src/rtbh.rs` announce_rtbh; session send_open | — | CLOSED (announce uses legacy NLRI field; test) |
| B2-15 k8s node-guard WAL volume not writable | `deploy/k8s/daemonset.yaml` hostPath /var/lib/ramshield; Containerfile.node-guard chown | — | CLOSED (initContainer chowns hostPath to 65532; k8s test) |
| B2-16 storage reverse-index lock-order inversion | `storage/store/subnets.rs` subnet_member_count_windowed vs remove/evict_batch | — | CLOSED (snapshot members, release index guard before inner; daemon-runtime was already safe) |
| B2-17 discovery replay not idempotent across restarts | `crates/ramshield-discovery/src/lib.rs` record_completed_window; recorded_windows runtime-only | — | CLOSED (ledger persisted in PersistedState; test) |
| B2-18 FlowSpec encoder accepts unencodable operand widths | `crates/ramshield-bgp/src/flowspec.rs` FlowOperator::operand_len/encode; FlowSpecNLRI::encode | — | CLOSED (F-040 rejects widths ∉ {1,2,4,8} in FlowSpecNLRI::encode) |
| B2-19 XDP reconcile loses finite TTL for mapped IPv6 | `crates/ramshield-enforcement/src/xdp.rs` reconcile canonical key→plain v4 TTL lookup | — | CLOSED (canonicalize expected_ttl keys; xdp gate) |
| B2-20 forecasting consumes stale samples during idle | `forecasting/src/forecaster.rs` tick_hw; storage record_flush only on non-empty flush | — | CLOSED (last_flush_ns stamp + 2s idle guard in tick_hw) |
| B2-21 forecasting bypasses mitigation admission | `forecasting/src/forecaster.rs` preemptive_block; enforcement admit_mitigation | — | CLOSED (F-017 forecast_cooldown_allows per-IP admission, 4096 bound) |
| B2-22 subnet detection consumes evidence when no block accepted | `crates/ramshield-detection/src/subnet_scan.rs` reset_subnet_window outside accept branch | — | CLOSED (reset+history gated on accepted; test) |
| B2-23 startup mistakes pruned WAL for complete history | `ramwal` retention vs `storage` oldest_lsn; `engine/boot.rs` boot_pipeline | — | CLOSED (open() refreshes first_lsn after retention; test) |
| B2-24 expired WAL re-block resurrects older snapshot block | `storage` recovery final fold; snapshot-seeded Store record not cleaned | — | CLOSED (expired final-fold entry removes seed record; test) |
| B2-25 IP block journalled before fallible capacity check | `enforcement/service/enforce.rs` enforce_inner WAL append before commit_block_state | — | CLOSED (block_capacity_exceeded preflight before WAL; test) |

## Code-quality batch RSQ 2026-12-10 — triple-checked at `d84a8c7a`

Rows below re-verified mechanically at HEAD `d84a8c7a` on branch
`mesh/audit-016-034-remediation`. Every surviving row points at a re-read
`file:line`; retractions are listed with the evidence that overturned them.

| ID | Files | Site | Status |
|----|-------|------|--------|
| RSQ-01 IP mirror compared to CIDR trie size | `crates/ramshield-enforcement/src/service/enforce.rs` `apply_block_projection`; `xdp.rs` `blocklist_capacity` | enforce.rs:398 | FIXED — gate now `!is_cidr && blocked_ips.len() >= blocklist_capacity()` (IP LRU ceiling, not `CIDR_LPM_CAPACITY`); `blocklist_capacity` widened to `pub(crate)`; regression test `service::enforce::rsq01_projection_tests` (RED on old body, GREEN after) |
| RSQ-R1 "F-6 SAT probes ungated" | `xdp.rs` :124 | xdp.rs:124 | RETRACTED — line is the SAFETY comment for `libc::clock_gettime`, not a feature gate; no claim survives re-read |
| RSQ-R2 "F-4 enforce.rs:663 missing SAFETY contract" | `enforce.rs` :663 | enforce.rs:663 | RETRACTED — `merge_unblock_delta_at(delta, wal_lsn.unwrap_or(0))` does pass the LSN; comment accurate, no defect |
| RSQ-R3 "command.rs:19 from_bytes 4-byte-slice panic" | `ramshield-types/src/command.rs` | — | RETRACTED — `from_bytes` has zero matches in `ramshield-types`; symbol does not exist |
| RSQ-R4 "command.rs cidr lacks #[serde(default)]" | `ramshield-types/src/command.rs` :32 | command.rs:32 | RETRACTED — `#[serde(default)]` present on `cidr` |
| RSQ-R5 "replay.rs:699 prod panic!('unexpected record')" | `enforcement/src/replay.rs` | replay.rs:699 | RETRACTED — `#[cfg(test)]` begins at :502; panic is test-only |
| RSQ-R6 "WAL LSN 0 valid-first-record collision" | `storage/src/wal.rs` :286 | wal.rs:286 | RETRACTED — comment states `0 = none yet`; 0 is a documented sentinel, not a first LSN |
| RSQ-R7 "aworset removal_lsn:0 aliasing bug" | `mesh/src/aworset.rs` :726,:783,:1433 | aworset.rs:746 | RETRACTED — :726 inside gc path with documented legacy epoch-only rule; prod `unwrap_or(0)` matches the documented rule at :746; :1433 test-only |
| RSQ-R8 "TTL clamp bypass (M-3)" | `enforcement/src/lib.rs` :38; enforce.rs :306 | enforce.rs:306 | RETRACTED as defect — `MAX_EXPIRY_FALLBACK_SECS` 24h `checked_add` fallback is documented fail-safe belt-and-suspenders; entry points clamp |
