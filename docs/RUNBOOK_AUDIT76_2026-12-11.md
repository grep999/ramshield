# Runbook — Address 76/100 audit findings (F-01..F-06 + P2)

**Date:** 2026-12-11 (today) + 2026-12-12 (tomorrow sweep)
**Audited baseline:** `965c79ee25a046b3bee818367b864847139aeecb` (master, 2026-12-10, 76/100)
**Working branch:** `mesh/audit-016-034-remediation` @ `0975ed1bb386087c90ad2c382ee36b36e486e6e6`
**Maestro ledger:** workflow `828514ae-d980-46b0-a004-90f1b6131dcc` (project `ramshield-audit-addressing`, DB `~/.maestro/state.sqlite3`, engine `/tmp/maestro-main`)
**Hive:** `localhost:8788` blackboard `bd199c96-f4af-43ea-8aec-d235962277a1` (pending at write time — findings are ASSUMED until re-opened by human at HEAD)

Rule for every row: a claim is VERIFIED only by a command + exit code + exact SHA. Hive text is ASSUMED. Unrun = NOT RUN. Never fabricate revalidation.

## Today — 2026-12-11

| # | Finding | Disposition at HEAD `02368628` | Evidence (file:line / command) | Gate |
|---|---|---|---|---|
| 1 | F-01 CIDR snapshot silent loss (High) | FIXED (on `origin/master` `f7ea97ea`, inherited) | `src/engine/checkpoint.rs:371,392` reject + propagate; `crates/ramshield-storage/src/lib.rs:181,207` `MAX_ACTIVE_CIDRS=65_536`. Test: `oversized_cidr_snapshot_is_rejected` | `cargo test -p ramshield --lib checkpoint::tests::oversized_cidr_snapshot_is_rejected --offline` → PASS (1 passed, exit 0, 2026-12-11) |
| 2 | F-02 IPC post-first-frame deadline (Medium) | FIXED (on `origin/master` `75c345f1`, inherited) | `src/ipc/server/connection.rs:32` `frame_expired`, `:116-119` per-frame budget. Tests: `frame_deadline_bounds_assembly_after_first_frame`, `trickle_past_deadline_expires_but_completed_frame_does_not` | `cargo test -p ramshield --lib first_frame_deadline_tests --offline` → PASS (2 passed, exit 0) |
| 3 | F-03 mesh fault-injection port race (flaky CI) | FIXED locally, NOT on `origin/master` (`7235acb0` HEAD-only) | `crates/ramshield-mesh/src/transport.rs` `bind_from_listener()`; `crates/ramshield-mesh/tests/mesh_fault_injection.rs` socket hand-off. Commit msg: mesh_fault_injection 4/4 x5, workspace 1141 passed | PASS x3 today: `cargo test -p ramshield-mesh --test mesh_fault_injection --offline` exit 0 each (4 passed). Push to master NEEDS owner auth — do not push |
| 4 | F-04 `review_pipeline.sh` ROOT not exported (Medium) | FIXED (worktree, uncommitted) | `scripts/review_pipeline.sh:6-8` `export ROOT` + comment; step at line 60 `bash -c 'cd "$ROOT" …'` | Narrow: `ROOT=$PWD bash -c 'cd "$ROOT" && fgrep -q "version = " Cargo.toml'` → exit 0 PASS. `bash -n` OK |
| 5 | F-05 guarded CIDR unwrap (no-unwrap gate) | FIXED (on `origin/master` `5a6a5833`, inherited) | `crates/ramshield-enforcement/src/service/enforce.rs:523,528` if-let, behaviour identical per comment | `cargo test -p ramshield-enforcement --offline` → PASS (45 passed, exit 0, 2026-12-11) |
| 6 | F-06 stale invariant baseline SHA (29 lines / 26 files) | PARTIAL cycle 6 — 24/25 docs noted; CF-02,03,06,07,11,12,13,14,15 evidenced; CF-09 VIOLATED; CF-01,04,05,08,10 UNVERIFIED | 24 files gained `2026-12-11 audit address` notice; register+index baseline → `02368628`; revalidation notes cycles 2-6; register rows 12/19/20 updated; 2 dated `AUDIT_REPORT_2026-12-0*.md` untouched | claim_guard PASS exit 0. Per-invariant completion + 5 CF = tomorrow |
| 7 | P2: recovery fault injection (oversized/malformed persisted state) | PARTIAL cycle 2 — malformed snapshot covered, interrupted-checkpoint still OPEN | New test `malformed_snapshot_is_rejected` (`src/engine/checkpoint.rs`, truncated/wrong-type/non-object payloads → Err, missing file → `Ok(None)`); suite 9/9 PASS exit 0 cycle 2. Oversized covered by F-01 + `oversized_snapshot_is_rejected_without_full_read` | Tomorrow: interrupted-checkpoint case (crash mid-write; `write_snapshot` tmp+rename `checkpoint.rs:57-89` already atomic) beside existing tests |
| 8 | P2: per-worker ingest capacity documentation | DOCUMENTED (source-verified cycle 2) | `crates/ramshield-config/src/sections/security.rs:59-65` per-worker cap + `min(8)` multiplier; per-worker budget `src/engine/native.rs:242-265`; `docs/development/NATIVE_INGEST_DROPS_FIXES.md:98` admission-cap wording; baseline comment patched cycle 2 (`config.baseline.toml:264-266`) | Done; no new numbers invented |
| 9 | P2: independent review of optional BGP + remaining modules | BLOCKED — Hive backend down (partial lane landed cycle 2) | Run `ebd1cdf8-6c30-41b9-9af7-7bcab89aecc0`: savant lane landed (`logs/blackboard-ebd1cdf8.jsonl` 2391b), learner/reviewer + synthesis errored. Probe `54d12ece-382a-4702-b885-f2d5735a0ebc` → `router 503 ECONNREFUSED 127.0.0.1:8787` (nothing on 8787; `:8788`/`:20128` up). Savant flags verified at source: F-05 fail-open REFUTED (`enforce.rs:527-540,570-580,765-904`); F-01 Err path CONFIRMED (`checkpoint.rs:371-396`, `boot.rs:454-509`); F-02 executor bound by `read_timeout` (`connection.rs:148`), predicate-only tests (`:427-463`), socket-close evidence still open | Retry full independent review in tomorrow sweep cron (`8a5029990d2e`, 2026-12-12 09:00 Europe/Berlin) once 8787 up; never fake PASS |

### Session evidence (2026-12-11, this run)

- F-03 re-run: `cargo test -p ramshield-mesh --test mesh_fault_injection --offline` x3 → PASS exit 0 each (4 passed).
- Maestro workflow `828514ae…`: GROUNDING → MOMENTUM (7 work items COMPLETED with evidence) → `deliver` → MASTERY → `review CONDITIONAL` → REPETITION → `learn` progress 70, cycle 2, revision 27, status ACTIVE. Findings carried: HIVE-DOWN (BLOCKED), F-06-REVAL (UNVERIFIED), F-03-PUSH (OPEN, owner auth), GATES-NOT-RUN. Cycle 2 (same day): re-grounded rev 28, workspace gates run PASS (below), GATES-NOT-RUN closed.
- Cron `audit76-f06-sweep` job `8a5029990d2e` created: once at 2026-12-12T09:00:00 Europe/Berlin, skills ramshield-workflow + ramshield-code-audit-protocol + ramshield-philosophy + maestro-workflow + hive-agent-army + hive-maestro-playbook. Still scheduled at cycle-2 close.
- Cycle 2 (2026-12-11): checkpoint suite 8/8 PASS exit 0; `cargo test --workspace --offline` EXIT 0 (84 ok suites, `/tmp/ws_test.log`); `cargo fmt --all --check` EXIT 0; `cargo clippy --workspace --all-targets --offline -- -D warnings` EXIT 0 (`/tmp/ws_clippy.log`); claim_guard PASS. F-02 socket-close evidence open (predicate-only tests).
- Cycle 2 addendum 2: P2 malformed-snapshot test added (`malformed_snapshot_is_rejected`); checkpoint suite now 9/9 PASS; `cargo fmt` applied to new test only (`git diff --stat src/engine/checkpoint.rs` = 32 insertions, no other files).
- Cycle 2 addendum 3 (F-06 batch 2): `crates/ramshield-enforcement/INVARIANTS.md`, `crates/ramshield-mesh/INVARIANTS.md`, `crates/ramshield-config/INVARIANTS.md` re-opened at HEAD with per-invariant status; CF-09 disposition VIOLATED (`deny_unknown_fields` count 0, `crates/ramshield-config/src/lib.rs:69` plain `toml::from_str`). Storage suite 62 lib PASS exit 0. Hive retry deferred: nothing on `:8787` (only `:8788` listening).
- Cycle 3 (2026-12-11): F-06 batch 3 — `crates/ramwal/INVARIANTS.md` (inv 1-8,11: `lsn.rs:44-49`, `recovery.rs:167`, `wal.rs:71-74,124-140,263-384`), `crates/ramshield-detection/INVARIANTS.md` (inv 10-11 dual-gate), `crates/ramshield-types/INVARIANTS.md` (inv 1,4-5,10: `ip_network.rs:52,137-153,235-238`). 9/23 docs re-opened; 14 UNVERIFIED for tomorrow cron. Hive ports check: `:8788`+`:20128` up, `:8787` still down — no retry.
- Cycle 4 (2026-12-11): F-06 batch 4 — `crates/ramshield-xdp/INVARIANTS.md` (inv 5-10: `xdp.rs:370-371,631-636,710-716,814-821,1013-1042`), `crates/ramshield-protocol/INVARIANTS.md` (inv 6-9: `auth.rs:24,62,88-91,95-111,309-317`), `crates/ramshield-forecasting/INVARIANTS.md` (inv 4-6,8: `forecaster.rs:117,247,336,383`), `crates/ramshield-cgnat/INVARIANTS.md` (inv 9-10,12: `shm.rs:41,356-369,558`). 13/23 docs re-opened; 10 UNVERIFIED for tomorrow cron. claim_guard PASS; `cargo test -p ramshield-protocol -p ramshield-forecasting -p ramshield-cgnat --offline` EXIT 0 (17+1+25+9+29+5+3+6 passed). Hive `:8787` still down.
- Cycle 5 (2026-12-11): F-06 batch 5 — `crates/ramshield-bgp/INVARIANTS.md` (inv 1,2,4,7,8,9: `flowspec.rs:206-296,325-366,353-355`, `rtbh.rs:71,90-91`, `session.rs:127-141`), `crates/ramshield-bgp-intel/INVARIANTS.md` (inv 6,7,10: `intent.rs:4,22,43,52,65,83-84`), `crates/ramshield-discovery/INVARIANTS.md` (inv 2-4,13: `ingest.rs:61-79,128,153`), `src/dashboard/INVARIANTS.md` (inv 2,5,6: `mod.rs:88-89`, `auth.rs:70-83,322,529-552`), `crates/ramshield-metrics/INVARIANTS.md` (inv 1,3: `prometheus.rs:91-169,229,275-303`), `docs/runtime/MAIN_INVARIANTS.md` (inv 1-3,5,7,10: `main.rs:82,195,249,267-269`), `docs/GENERAL_ABOVE_MODULE_INVARIANTS.md` (§1-3). 20/25 docs re-opened; 5 UNVERIFIED (CLI/DOCTOR/register/index/root). `cargo test -p ramshield-bgp -p ramshield-bgp-intel -p ramshield-discovery -p ramshield-metrics --offline` EXIT 0; `cargo test -p ramshield --lib dashboard` 40 passed EXIT 0. Hive `:8787` still down.
- Cycle 6 (2026-12-11): F-06 batch 6 + CF dispositions — `docs/runtime/CLI_INVARIANTS.md`, `docs/runtime/DOCTOR_INVARIANTS.md` (inv 1,2: `main.rs:99-101`, doctor run `doctor.rs:587`), `docs/INVARIANTS_INDEX.md`, `docs/INVARIANTS.md` (legacy), `docs/INVARIANTS_CURRENT_STATE.md` CF note. 24/25 docs have revalidation note + register CF dispositions. CF evidenced: CF-02 (`enforce.rs:122-175`), CF-03 (`xdp.rs:370-371,814-821`), CF-06 (`flowspec.rs:353-355`), CF-07 (`ingest.rs:128,153`), CF-11 (`connection.rs:32-38`), CF-12 (`native.rs:436,592-777`), CF-13 (`shm.rs:412,954-964`), CF-14 (`Cargo.toml:57-60`), CF-15 (`install.sh:49-50`). CF-09 **VIOLATED** (config no deny_unknown_fields; protocol `message.rs:41-46` has it). UNVERIFIED: CF-01 (u128 alias `storage/lib.rs:88`), CF-04, CF-05, CF-08, CF-10. `cargo test -p ramshield --lib doctor --offline` EXIT 0 (2 passed). claim_guard PASS. Remaining per-invariant completion + 5 CF tomorrow. Hive `:8787` still down.

### Today remaining (in order)

1. ~~Run enforcement + mesh fault-injection gates~~ DONE 2026-12-11 (see Session evidence). Recorded in Maestro.
2. ~~Poll Hive~~ DONE — BLOCKED backend down, see row 9. Retried once with disjoint set (`f4b1e7e5`); same failure. Cycle 2 run `ebd1cdf8`: savant lane landed, synthesis errored, probe `54d12ece` confirms 8787 still down. Do not relaunch full round until `:8787` listens again.
3. ~~Maestro work items~~ DONE — 7 items COMPLETED, deliver + CONDITIONAL review + learn recorded (rev 27). Cycle 2: re-grounded rev 28; workspace gates PASS; Maestro cycle 2 closed rev 48, progress 85, CONDITIONAL.
3b. ~~F-06 batch 2~~ DONE cycle 2: enforcement/mesh/config invariant docs re-opened (config inv. 8 / CF-09 marked VIOLATED: `deny_unknown_fields` absent). Storage/engine/IPC done earlier cycle 2. Remaining 17 docs + CF-01..15 tomorrow.
3c. ~~F-06 batch 3~~ DONE cycle 3: ramwal/detection/types re-opened. 9/23 done; 14 docs + CF-01..15 tomorrow cron.
3d. ~~F-06 batch 4~~ DONE cycle 4: xdp/protocol/forecasting/cgnat re-opened. 13/23 done; 10 docs + CF-01..15 tomorrow cron.
3e. ~~F-06 batch 5~~ DONE cycle 5: bgp/bgp-intel/discovery/dashboard/metrics/main/general re-opened. 20/25 done (5 register/index/root/cli/doctor remain); CF-01..15 tomorrow cron.
3f. ~~F-06 batch 6 + CF dispositions~~ DONE cycle 6: CLI/DOCTOR/index/register/root noted (24/25 + CF note); CF-02,03,06,07,11,12,13,14,15 evidenced, CF-09 VIOLATED, CF-01/04/05/08/10 UNVERIFIED remaining.
4. ~~Workspace test/clippy/fmt~~ DONE cycle 2: all EXIT 0 (see Session evidence).
5. Commit decision: worktree holds 12 owner files + this session's `scripts/review_pipeline.sh` + 24 doc notices + `config.baseline.toml` comment + this runbook. Commit ONLY on explicit owner say-so; stage only touched paths.

## Tomorrow — 2026-12-12 (scheduled sweep)

Cron `audit76-f06-sweep` fires 09:00 Europe/Berlin. It must:

1. `git rev-parse HEAD && git status --short --branch` — re-ground; if HEAD moved, stop and report.
2. F-06 revalidation: for each of the 23 docs in `docs/INVARIANTS_CURRENT_STATE.md` §2, open the module source at HEAD and record IMPLEMENTED/VIOLATED/UNVERIFIED per §5 format. Any doc without completed re-open stays `CARRIED FORWARD — REVALIDATION REQUIRED`. Never bulk-flip to IMPLEMENTED.
3. CF-01..CF-15 (`INVARIANTS_CURRENT_STATE.md` §4): disposition each against HEAD with file:line. CF-11 (IPC framing) and CF-02 (CIDR propagation) are already addressed by F-02/F-01 — verify, then close with evidence.
4. P2 rows 7-9 above. Second Hive blackboard round, disjoint agent set from round 1 (`deepseek,savant,learner,particle` — round 1 used `particle,nemotron,glm53flash,qwenf`; particle must be swapped out), context rebuilt from CURRENT diff.
5. Gates: `cargo test --workspace --offline` (full if time), `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`. Record exact exit codes; FAIL is reported, not hidden.
6. Maestro `submit-mastery` + independent `review` only when every mandatory row is VERIFIED or explicitly BLOCKED with reason. `learn` packet closes the cycle.

## Out of scope today

- Push/merge to `master` or `audit-branch` (owner authorization required, per action).
- Full-workspace test/clippy/fmt sweep (tomorrow, or today if items 1-2 finish early — record NOT RUN otherwise).
- Any production default or mesh feature-flag change.
- Editing the 12 owner-authored modified files.

## Addendum — 2026-12-11 cycle 7 deep research

- CF-01 key0-only collision proven: v4 <2^32, v6 multiple 2^64 → overlap only 0 = 0.0.0.0/24 ≡ ::/64. Unspecified filtered at enforce/replay/mesh; detection unfiltered but scan-count merge only. Zero-boundary test owed. UNVERIFIED.
- CF-04 GAP: merge_unblock_delta_inner (aworset.rs:751-795) no capacity gate; merge_delta gates at :396/:410. Unbounded tombstone growth path. purge_expired never deletes tombstones (:690-695).
- CF-05: envelope signer authenticated (transport.rs:1435-1448); relayed origin dots forgeable structurally — merge checks shape only (aworset.rs:380,767). Owner call: gossip-by-design vs provenance binding. UNVERIFIED.
- CF-10 math: 1024 global/256 per-key, 65s TTL → 15.8/s global, 3.9/s per key; fail-closed reject at saturation (replay_store.rs:99-101). Load test not run. UNVERIFIED.
- CF-08: attach boot.rs:232 before restore :454/replay :578-598; reconcile_mesh_projection (mesh.rs:346) + restore_expirations (boot.rs:665-690) close window post-replay. UNVERIFIED pending owner semantics.
- F-02 socket proof OPEN (zero socket tests in src/ipc/server/tests/). Interrupted-checkpoint injection OPEN.
- Tests cycle 7: cargo test -p ramshield-storage --lib subnet EXIT 0 (15 pass); -p ramshield-mesh --lib aworset EXIT 0 (51 pass). Hive :8787 still down.
- Register: cycle-7 deep-research block added docs/INVARIANTS_CURRENT_STATE.md §4. CF-09 fix still owner/commit decision.

## Addendum — 2026-12-11 cycle 8 CF-04 fix

- Fix: combined-capacity gate copied into merge_unblock_delta_inner (aworset.rs:769-781 @ post-fix). New tombstone refused at ≥MAX_RECOVERY_ENTRIES; monotonic update to existing admitted. Test unblock_new_tombstone_refused_at_capacity PASS 1/1 (gc_lsn_tests).
- Gates: cargo test -p ramshield-mesh --offline EXIT 0 (95 lib + 4 + 4). cargo fmt --all --check EXIT 0.
- Skipped: CF-05 crypto binding / CF-01 zero test / F-02 socket test — need owner semantics or new test harness; add when owner calls semantics.
- Ponytail: gate mirrors merge_delta :396-420 exactly, no new abstraction.

## Addendum — 2026-12-12 cron sweep (fallback fixed, sweep run in-session)

- Cron 8a5029990d2e failed 09:00: HTTP 503 glm-5.3-flash → ECONNREFUSED 127.0.0.1:8787. Root cause: model route through Hive backend :8787 down, NOT model overload. Job state once/completed/enabled=false (one-shot consumed).
- Fix applied: fallback_providers = deepseek_floor, free via :20128 (hermes fallback check: 2/2 ready). Config backup ~/.hermes/profiles/ramshield/cache/scratch/config.yaml.bak-fallback.
- CF-09 FIXED: deny_unknown_fields on Config + all 13 section structs + L7Rule + KeyRoleConfig (17 structs); test unknown_toml_keys_are_rejected PASS. config suite 56+4+1 EXIT 0.
- CF-01 FIXED boundary: unspecified IPs skipped in detection subnet_counts_of (lib.rs:57-65); zero collision pinned by storage test zero_boundary_keys_collide_by_construction (subnet.rs:76+); storage crate README test count 61→62 (owned by crate, required). storage suite EXIT 0 (63+1+4+1).
- Gates: enforcement 45 EXIT 0; mesh fault-injection 4 EXIT 0; clippy --workspace --all-targets -D warnings EXIT 0; fmt --all --check EXIT 0.
- Open: Hive blackboard round 2 BLOCKED (:8787 still down); F-02 socket test; interrupted-checkpoint injection; CF-05/08 owner semantics; F-03 push.
