# Invariants — Current-State Register

> **2026-12-29 CF-04 close (landed `d5fd91d1`):** `AworsetBlocklist::merge_delta` / `merge_delta_reserved` now return `MergeOutcome` (`Applied` / `AlreadyPresent` / `NoChange` / `Rejected`) instead of a conflated `bool`; ACK/rejection handling fails closed on `Rejected` and `NoChange` (durable-but-unapplied; reconcile required), while `Applied`/`AlreadyPresent` remain accepted-existing/acknowledgeable. F-06 reservation mechanism was NOT reopened: the token-bound reservation plus shared mutation lock already exists and is covered by tests. See `crates/ramshield-mesh/INVARIANTS.md`.
>
> **2026-12-20 independent-audit sync (audit baseline `91d11803`, remediation branch `audit/2026-12-20-followup`):** This register is a carried-forward historical register, not a completed current-baseline invariant proof. Revalidated/remediated this cycle: A-001..A-010 and RS-2026-001..003 (boot/attest panic policy, unblock-only WAL poison recovery, reservation admission + dot exhaustion) plus the F-INT/Q resilience scenarios recorded in `docs/development/RESILIENCE_SCENARIO_MATRIX.md` and `BACKLOG.md`. Per-document revalidation of the 22 invariant docs (F-06) and carried-forward sections (enforcement/WAL/metrics/protocol/CGNAT/discovery/types/dashboard) remain OPEN at this baseline; do not cite this file as completed current-master verification.
>
> **2026-12-13 sync (HEAD `eec33f94`):** Dispositions below reference pre-phase-0 HEADs. CF-08 now FIXED in-tree (boot waits for first reconcile before pipeline_ready; stale counter still surfaces failure). CF-01/CF-04/CF-05/F-02/CF-09 unchanged by the phase-0 patch set. F55 (CF-05 forgeable origin) remains an owner protocol decision; N3/N4 fixed; see OPEN_FINDINGS.md.


**Repository:** `grep999/ramshield`
**Current audit baseline:** `master` — `91d11803cabf0bd6cdfad8377f55ff9e41b4690e` (2026-12-20 independent audit); remediation follow-up on `audit/2026-12-20-followup` (SHA in BACKLOG rows/commit report)

> **2026-12-12 RS-CUR closure (baseline `1bb72844` → `22e2556f`):** Four code findings from the current-review pass are now CLOSED with regression tests, not merely documented:
> - **RS-CUR-01** — `classify_l4()` preserved no protocol identity for non-initial fragments, so fragmented UDP evaded the UDP-only autonomous budget. Fixed in `ramshield-xdp-bpf/src/main.rs`: IPv4 charges the protocol byte (`l3_off+9`), IPv6 charges the Fragment header next-header, read from one bounds-checked 4-byte window that dominates every byte load. **Kernel-verified:** `XDP netns smoke gate` loads and attaches the program on `56bf9ca9` (run 48995650361, success), after two earlier attempts (`f1203440`, `3343ab42`) were rejected by the verifier with `invalid access to packet, off=0 size=1, R5(id,r=0)`; the emitted instruction stream was checked with `llvm-objdump` before the passing run. A latent bug was found in the same arm and fixed: the extension-chain continuation read the byte at `off+8` after a Fragment header, which for an *initial* fragment is the first byte of the L4 header rather than a protocol number; it now carries the Fragment header's own next-header value forward.
> - **RS-CUR-02** — one absolute deadline now governs the whole PDU; header/body/HMAC share `remaining_until()`. Test `remaining_at_shrinks_across_stages`.
> - **RS-CUR-03** — forecast accounting collapsed to one success branch. Test `accepted_forecast_block_is_counted_once`.
> - **RS-CUR-04** — `Intent::matches()` compares efficacy; `decision_id` mixes every decision field via tagged FNV-1a. Test `fingerprint_covers_every_field`.
> Full workspace: 1149 passed / 0 failed / 15 ignored; clippy `--all-targets -D warnings` clean; fmt clean.
>
> **Still UNVERIFIED at this baseline:** per-document revalidation of the 22 invariant docs (F-06) against `22e2556f`, and the cross-module boundaries listed in §5 (WAL→Store, enforcement→XDP projection, mesh provenance/recovery, packet capture→detection, config→runtime, BGP-intel→route advertisement). Do not read this note as that revalidation.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.
**Baseline date:** 2026-12-06  
**Documentation branch:** `docs/current-invariants-2026-12-06`  
**Purpose:** carry the complete invariant map onto the current master baseline and preserve traceability.

## 1. What this commit changes

This is a documentation-only synchronization against the current master baseline:

- Adds the 22 module/system/runtime invariant documents listed in [INVARIANTS_INDEX.md](INVARIANTS_INDEX.md).
- Adds this current-state register.
- Replaces the old index with a complete navigable index.
- Marks the older `docs/INVARIANTS.md` as legacy context rather than a source of current implementation truth.
- Adds a current-baseline applicability notice to each carried-forward invariant document.
- Makes no Rust, BPF, configuration, build, deployment, or test-source changes.

The invariant text was carried forward from the earlier audit branch at `89d6ed14bf3007c357ffd26ffb4277c9c4395755`. It has **not** been silently represented as fully re-audited against current master.

## 2. Coverage inventory

| # | Domain | Canonical invariant document | Current-baseline status |
|---:|---|---|---|
| 1 | BGP intelligence | `crates/ramshield-bgp-intel/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — RS-CUR-04 IMPLEMENTED at source (efficacy in `matches()`, full-field `decision_id`, `fingerprint_covers_every_field`); remaining invariants UNVERIFIED |
| 2 | BGP | `crates/ramshield-bgp/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — RS-CUR-02 IMPLEMENTED at source (absolute PDU deadline, `remaining_at_shrinks_across_stages`); remaining invariants UNVERIFIED |
| 3 | CGNAT | `crates/ramshield-cgnat/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 4 | Configuration | `crates/ramshield-config/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — CF-09 IMPLEMENTED at source (`deny_unknown_fields` on `Config` + every section); remaining invariants UNVERIFIED |
| 5 | Detection | `crates/ramshield-detection/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — CF-01 unspecified-address exclusion at source (`lib.rs:60-63`); remaining invariants UNVERIFIED |
| 6 | Discovery | `crates/ramshield-discovery/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 7 | Enforcement | `crates/ramshield-enforcement/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 8 | Forecasting | `crates/ramshield-forecasting/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — RS-CUR-03 IMPLEMENTED at source (single accounting branch, `accepted_forecast_block_is_counted_once`); remaining invariants UNVERIFIED |
| 9 | Mesh | `crates/ramshield-mesh/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — CF-04 IMPLEMENTED at source (unblock capacity gate + test); CF-05 provenance UNVERIFIED (owner semantics) |
| 10 | Metrics | `crates/ramshield-metrics/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 11 | Protocol | `crates/ramshield-protocol/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 12 | Storage | `crates/ramshield-storage/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — CF-01 zero-boundary test pinned (`subnet.rs:77-87`), inv. 6,7,12 IMPLEMENTED (cycle 2); rest UNVERIFIED |
| 13 | Types | `crates/ramshield-types/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 14 | XDP | `crates/ramshield-xdp/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — RS-CUR-01 fragment UDP accounting IMPLEMENTED and KERNEL-VERIFIED (`xdp-netns-smoke` success on `56bf9ca9`); remaining invariants UNVERIFIED |
| 15 | WAL | `crates/ramwal/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 16 | System | `docs/GENERAL_ABOVE_MODULE_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 17 | Index | `docs/INVARIANTS_INDEX.md` | UPDATED FOR CURRENT BASELINE |
| 18 | Dashboard | `src/dashboard/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 19 | Engine | `src/engine/INVARIANTS.md` | PARTIAL 2026-12-12 cycle 8 — inv. 4-6 IMPLEMENTED (cycle 2) + `malformed_snapshot_is_rejected` test; 1-3,7-18 UNVERIFIED |
| 20 | IPC | `src/ipc/INVARIANTS.md` | PARTIAL 2026-12-11 cycle 2 — inv. 3 IMPLEMENTED wiring (`connection.rs:19-127`), socket-close test open; 1,5-11 UNVERIFIED |
| 21 | CLI | `docs/runtime/CLI_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 22 | Doctor | `docs/runtime/DOCTOR_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 23 | Entrypoint | `docs/runtime/MAIN_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |

The user's 22-item list includes 15 crate documents, the system document, the index, and six daemon/runtime documents. The register has 23 rows because the index is counted as a navigation artifact in addition to the 22 invariant-bearing documents.

## 3. Cross-module contract map

| Flow | Authority / producer | Consumer / projection | Invariants that must hold across the boundary |
|---|---|---|---|
| Configuration → runtime | `ramshield-config` | Engine, detection, enforcement, IPC, dashboard | Validated values, explicit defaults, unknown-field policy, no silent security-sensitive misconfiguration. |
| Packet capture → detection | Native/TPACKET_V3 or XDP path | Detection workers and aggregation | Descriptor bounds, packet-length consistency, direction/protocol identity, bounded ingestion, loss accounting. |
| Detection → enforcement | Detection decisions | Enforcement service | Decision identity and provenance preserved; capacity failure semantics explicit; no false success. |
| Enforcement → WAL → Store | Enforcement service | WAL and authoritative Store | Durable decision cannot be stranded between journal and Store; replay is deterministic; Store projection failure is retryable and observable. |
| Enforcement → XDP | Store/enforcement desired state | Userspace XDP manager and BPF maps | Family-aware identity, accurate resident accounting, lookup errors are not absence, readiness only after reconciliation. |
| Enforcement → mesh | Local/remote mutation | CRDT, WAL, peer transport | Authenticated peer identity binds to mutation origin; tombstone and entry bounds apply on all growth paths; recovery remains possible. |
| BGP intelligence → BGP | Decision/intent | Route construction and advertisement | Target binding mandatory, decision identity complete, route scope constrained, withdrawals and expiry coherent. |
| IPC client → handler | Protocol/authentication layer | IPC server handlers | Framing and deadlines bounded for every frame; replay capacity matches supported rate; authentication is distinct from authorization. |
| Dashboard → configuration | Authenticated session | Configuration mutation path | Authorization is enforced at the mutation boundary; special bootstrap/development modes are explicit and constrained. |
| Snapshot → WAL recovery | Checkpoint and snapshot | Boot/replay pipeline | Snapshot LSN and durable WAL range are compatible; old segments are not discarded before durable checkpoint publication. |
| Metrics → health surfaces | Engine and component state | Dashboard/Prometheus/doctor | Health reflects real component readiness and projection freshness; no stale success signal. |

## 4. Carry-forward findings requiring revalidation

The following are observations from the earlier source review at `89d6ed14bf3007c357ffd26ffb4277c9c4395755`. They are deliberately **not** labelled current-master violations until rechecked against `9969832673f633d451640f2b3c989dd7cb3026a4`.

> **2026-12-11 CF dispositions (cycle 6, HEAD `02368628`):** CF-02 — WAL append `?` propagates, storage failure cannot phantom-block (`enforce.rs:122-175`). CF-03 — `admit_resident` before insert + `>=` reconcile guard (`xdp.rs:370-371,631-636,814-821`). CF-06 — FlowSpec rejects empty/zero components (`flowspec.rs:353-355`); intent binds target/expiry (`intent.rs:22,43,83`). CF-07 — future windows rejected all APIs (`ingest.rs:128,153`). CF-09 — **VIOLATED** for config (no `deny_unknown_fields` in config crate; protocol has it `message.rs:41-46`). CF-11 — per-frame absolute budget (`connection.rs:32-38,56`); socket-close test still OPEN. CF-12 — checked_mul/range/`valid_tpacket_block_len`/`checked_tpacket_*` (`native.rs:436,592-644,738-777`). CF-13 — zero key refused (`shm.rs:412,954-964`). CF-14 — `full` excludes mesh/bgp (`Cargo.toml:57-60`). CF-15 — install verifies sha256 + cosign sigstore (`install.sh:49-50`). CF-01, CF-04, CF-05, CF-10: **UNVERIFIED** (u128 alias still present at `storage/lib.rs:88`/`subnet.rs:9-43`; replay capacity recompute, mesh capacity paths, provenance binding not fully traced here).
>
> **2026-12-11 deep research (cycle 7, HEAD `02368628`):** CF-01 — v4 keys <2^32 (`subnet.rs:9-14`), v6 keys multiples of 2^64 (`subnet.rs:16-20`); sole cross-family collision is key 0 = v4 `0.0.0.0/24` ≡ v6 `::/64`. Impact bounded: enforcement/replay/mesh reject unspecified IPs (`enforce.rs:465`, `replay.rs:366`, `aworset.rs:80,94`); detection `subnet_counts_of` has no unspecified filter (`lib.rs:56-60`) but merges admissions/scan-counts only — false batch-block risk tiny, gated by totals. Existing test `families_never_collide` (`subnet.rs:70-74`) covers non-zero; zero-boundary test still owed → remains **UNVERIFIED**. CF-04 — PARTIAL GAP: `merge_delta` gates entries (`aworset.rs:396`) and combined tombstones (`:410`), `restore_snapshot` routes through merges (`:600,647`), local `record_ban` via `merge_delta` (`:297-301`); **but `merge_unblock_delta_inner` (`:751-795`) has no capacity gate** — unbounded tombstone growth via unblock flood; expiry `purge_expired` converts entries to watermarks, never deletes tombstones (`:690-695`). Semantics: same-counter payload conflict rejected (`:438-455`), replayed tombstone returns false — conflation persists. CF-05 — envelope authenticates sender (`transport.rs:1435-1448` trusted_keys+MAC+nonce replay_cache), WalBatch source bound to env (`:1460-1470`), WireMessage validated (`:1660-1770`). Block/Unblock dots are relayed origin identities — a peer can forge another peer's dot (counter/payload) since merge checks only structure (`aworset.rs:380,767`), not signer==origin. By-design gossip relay or spoofing hole needs owner semantics call → **UNVERIFIED**. CF-10 — defaults: global 1024 / per-key 256 (`server.rs:36,44`), TTL 65s (`server.rs:240`), skew 10s (`auth.rs:24`). Ceiling: 1024/65s ≈ 15.8 auth frames/s global, 256/65s ≈ 3.9/s per key; saturation REJECTS new nonces (`replay_store.rs:99-101`, never evicts) = fail-closed DoS ceiling, config-tunable (`ipc.rs:55-62`, validated `validate.rs:400-406`). No load test run → math evidenced, load **UNVERIFIED**. CF-08 — evidence strengthened: `load_and_attach` `boot.rs:232` precedes restore `:454`/replay `:578-598`; post-replay `reconcile_mesh_projection` (`mesh.rs:346`) + `restore_expirations/restore_cidr_blocks` (`boot.rs:665-690`) re-arm dataplane; attach-before-recovery window real but closed by reconcile; boot itself never calls `reconcile()` — relies on enforcement service. Disposition still **UNVERIFIED** pending owner semantics on attach ordering. F-02 socket proof: grep shows zero `TcpStream::connect`/UnixStream tests in `src/ipc/server/tests/` — predicate tests only, still OPEN. Interrupted-checkpoint: `write_snapshot` tmp+rename (`checkpoint.rs:57-89`); malformed test done cycle 2; crash-mid-write injection still OPEN. CF-08 evidence (cycle 6): XDP `load_and_attach()` at `boot.rs:232` precedes snapshot restore `:454` and WAL replay `:598` — dataplane attaches before authoritative recovery completes; reconcile-after-recovery closes the window, disposition **UNVERIFIED** pending owner semantics decision. CF-01 note: detection uses the same shared `subnet_key_u128` helper (`tests/mod.rs:668` etc.); alias question is v4 low-32 vs v6 high-64 key spaces colliding at zero — needs boundary test, remains **UNVERIFIED**.

> **2026-12-12 cycle 8 — current-review findings closed at source (`4f09773a` → `0975ed1b`):** RS-CUR-01..04 fixed with regression tests and CI-green on master; see the RS-CUR note at the top of this file. Additionally, three CF items moved from UNVERIFIED to IMPLEMENTED **at source**, each with a test: **CF-04** — `merge_unblock_delta_inner` now applies the same combined entry+tombstone capacity gate as `merge_delta` (`aworset.rs:769-780`), test `unblock_new_tombstone_refused_at_capacity`; **CF-01** — zero-boundary collision (v4 `0.0.0.0/24` ≡ v6 `::/64` ≡ key 0) pinned by `zero_boundary_keys_collide_by_construction` (`subnet.rs:77-87`) and detection now drops unspecified addresses before aggregation (`detection/src/lib.rs:60-63`); **CF-09** — `deny_unknown_fields` on `Config` and every section, so a mistyped security key fails load instead of defaulting. Engine gained `malformed_snapshot_is_rejected`. Verified: `cargo test -p ramshield-storage -p ramshield-mesh -p ramshield-config -p ramshield-detection --locked` → 0 failed; `cargo fmt --all --check` 0; `cargo clippy --workspace --locked --all-targets -- -D warnings` 0; `scripts/claim_guard.sh` PASS.
>
> **Still UNVERIFIED after cycle 8:** CF-05 (mesh dot origin vs authenticated sender — needs an owner semantics decision: gossip relay or spoofing hole), CF-08 (XDP attach precedes recovery; window closed by post-replay reconcile, but boot never calls `reconcile()` itself), CF-10 capacity under load (math only, no load test), CF-11 socket-close test *(closed in the CF-11 commit below)*, and the per-document invariant revalidation for the remaining rows below. Nothing here should be read as clearing those.

> **2026-12-12 cycle 8b — CF-11 CLOSED:** socket-close permit release is now proven end to end, not just by deadline predicates. `tests/ipc_wiring.rs:ipc_wiring_closed_socket_releases_the_connection_permit` sets `ipc.max_connections = 1`, connects and drops a client, then requires the next client to be served. Verified both directions: PASS normally, FAIL when the `n == 0` EOF return in `connection.rs` is disabled (mutation check), so the test detects the leak it claims to. Remaining CF-11 scope (per-frame assembly deadline) was already at source (`connection.rs:32-38,56`, predicate tests).

> **2026-12-21 CF-15 update (owner request, HEAD `839ec5a4`):** `scripts/install.sh` no longer verifies Sigstore signatures — cosign dependency removed at owner direction; installer integrity is now sha256 checksum only (`install.sh:44-46`). `scripts/install-user.sh` and `scripts/install_simple.sh` still require cosign. Sigstore `.sig`/`.pem` assets remain published by the release workflow; manual verification is documented in `docs/INSTALL.md`.

| ID | Area | Earlier observation | Current action |
|---|---|---|---|
| CF-01 | Storage / detection | Subnet identity represented as a raw `u128` can alias IPv4 and IPv6 boundary values; detection fallback also inferred family numerically. | Revalidate key type, all producers/consumers, and zero/boundary tests. |
| CF-02 | Enforcement / WAL / Store | Durable WAL append could precede a Store mutation that fails, leaving a committed decision unapplied until restart; CIDR Store insertion failure was logged and not consistently propagated. | Trace every mutation result from append through Store, actor state, XDP, and retry/replay. |
| CF-03 | XDP | Reconciliation did not fully rebuild resident counters; exact-capacity behavior and map lookup error handling needed correction. | Revalidate counters, map API error paths, and readiness gate. |
| CF-04 | Mesh | Tombstone/entry combined capacity was not enforced on every growth path; merge result semantics conflated duplicate and rejection. | Inspect every local/remote block, unblock, expiry, restore, and merge path. |
| CF-05 | Mesh provenance | Authenticated peer envelope was not consistently bound to CRDT dot origin identity. | Verify sender/origin binding or cryptographic origin provenance for relayed mutations. |
| CF-06 | BGP intent | FlowSpec intent target binding was optional and decision identity did not bind the full target/action. | Verify current constructors, mutability, route conversion, and runtime wiring. |
| CF-07 | Discovery | Future-window validation differed across ingestion APIs. | Check all public ingestion entrypoints for identical timestamp policy. |
| CF-08 | Boot | XDP attach and mesh transport setup occurred before WAL recovery in the reviewed boot pipeline. | Verify current startup phase ordering and dataplane readiness semantics. |
| CF-09 | Configuration | Unknown Serde fields could be silently ignored in configuration structs. | Verify `deny_unknown_fields` or explicit diagnostics throughout nested configuration. |
| CF-10 | IPC replay | Replay-store capacity could reject legitimate traffic under sustained authenticated frame rates. | Recompute capacity from supported per-key/global frame rate and retention; run load tests. |
| CF-11 | IPC framing | Absolute frame-assembly deadline appeared limited to the first frame. | Verify every frame has a total assembly deadline under slow-trickle input. |
| CF-12 | TPACKET_V3 | Additional packet/descriptor length relationships needed explicit checks and adversarial tests. | Verify snaplen/packet length, next-descriptor, block boundary, and checked arithmetic. |
| CF-13 | CGNAT | Zero-valued subnet key conflicts with zero-as-empty shared-memory sentinel. | Decide whether zero-prefix network is unsupported or redesign representation. |
| CF-14 | Runtime features | Optional mesh/BGP/discovery paths differed from the official `full` release feature set. | Compare feature graph, release build matrix, and actual daemon wiring on current master. |
| CF-15 | Release/install | Baseline configuration download was not independently pinned by a signature/checksum in the reviewed installer. | Revalidate installer integrity chain and release asset provenance. |

### Current-master change already identified

Current `master` includes commit `9969832673f633d451640f2b3c989dd7cb3026a4` (`fix(enforcement): B2-25 preflight exempts mesh mutations`). Its change exempts incoming, remote, and local mesh mutations from the coarse Store-capacity preflight so the CRDT dot can be journalled and Store projection can be retried. This is a relevant correction to the earlier mesh durability analysis, but it does not by itself prove the complete WAL → CRDT → Store → XDP lifecycle correct.

## 5. Required invariant evidence format

For each invariant, the final audit must record:

| Field | Required content |
|---|---|
| ID | Stable identifier, e.g. `ENF-WAL-004`. |
| Statement | One precise, falsifiable property. |
| Authority | The state that is canonical and the module that owns it. |
| Transitions | Every function/path that can mutate or project it. |
| Status | `IMPLEMENTED`, `VIOLATED`, `UNVERIFIED`, or `NOT_APPLICABLE`. |
| Source evidence | Exact path plus function and line range at the reviewed commit. |
| Test evidence | Test name, path, command, and result. |
| Failure semantics | What happens on capacity, I/O, timeout, malformed input, and partial failure. |
| Cross-module effects | Which consumers/projections must converge or remain safe. |

## 6. Verification status

This documentation synchronization does not run or claim to pass Rust tests, clippy, formatting, BPF builds, integration tests, installer tests, or release workflows. It changes documentation only.

The next audit pass must use the exact resulting documentation commit as the review reference, revalidate CF-01 through CF-15 against current master code, and then classify every invariant. A test/build result is valid only when tied to the exact source SHA and recorded command/workflow.

## 7. Completion criterion

The invariant system is complete only when:

1. All 22 invariant-bearing documents are linked from the canonical index.
2. Every invariant has a stable ID and a falsifiable statement.
3. Every invariant has an owning module and explicit cross-module transition map.
4. Every invariant is classified against the exact current source SHA.
5. Every `IMPLEMENTED` invariant has source and test evidence.
6. Every `VIOLATED` invariant has a finding and remediation reference.
7. Every `UNVERIFIED` invariant has a concrete verification task.
8. Build features and production runtime wiring are distinguished from workspace crate presence.
