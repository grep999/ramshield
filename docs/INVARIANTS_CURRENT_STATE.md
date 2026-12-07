# Invariants — Current-State Register

**Repository:** `grep999/ramshield`  
**Current baseline:** `master` — `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`  
**Baseline date:** 2026-12-07  
**Documentation branch:** `audit/invariant-stabilization-2026-12-07`  
**Purpose:** carry the complete invariant map onto the current master baseline and preserve traceability.

## 1. What this commit changes

This is an invariant-system synchronization against the current master baseline:

- Carries forward the 22 existing module/system/runtime invariant documents and adds the root library facade contract (`src/INVARIANTS.md`), for 23 invariant-bearing documents.
- Adds this current-state register, the 329-ID catalogue and the 2026-12-07 stabilization evidence record.
- Replaces the old index with a complete navigable index.
- Marks the older `docs/INVARIANTS.md` as legacy context rather than a source of current implementation truth.
- Adds a current-baseline applicability notice to each carried-forward invariant document.
- Makes no Rust, BPF, configuration, or dataplane behavior changes; adds catalogue validation tooling/CI and corrects the review script's failure accumulator.

The invariant text was carried forward from the earlier audit branch at `89d6ed14bf3007c357ffd26ffb4277c9c4395755`. It has **not** been silently represented as fully re-audited against current master.

## 2. Coverage inventory

The stable ID inventory is maintained in [INVARIANTS_CATALOG.md](INVARIANTS_CATALOG.md): 329 unique IDs across 271 module-local statements, 31 operational statements, 12 system-wide groups and 15 cross-module transitions. See [the 2026-12-07 stabilization record](INVARIANT_STABILIZATION_2026-12-07.md) for exact-SHA revalidation findings.

| # | Domain | Canonical invariant document | Current-baseline status |
|---:|---|---|---|
| 1 | BGP intelligence | `crates/ramshield-bgp-intel/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 2 | BGP | `crates/ramshield-bgp/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 3 | CGNAT | `crates/ramshield-cgnat/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 4 | Configuration | `crates/ramshield-config/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 5 | Detection | `crates/ramshield-detection/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 6 | Discovery | `crates/ramshield-discovery/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 7 | Enforcement | `crates/ramshield-enforcement/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 8 | Forecasting | `crates/ramshield-forecasting/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 9 | Mesh | `crates/ramshield-mesh/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 10 | Metrics | `crates/ramshield-metrics/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 11 | Protocol | `crates/ramshield-protocol/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 12 | Storage | `crates/ramshield-storage/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 13 | Types | `crates/ramshield-types/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 14 | XDP | `crates/ramshield-xdp/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 15 | WAL | `crates/ramwal/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 16 | System | `docs/GENERAL_ABOVE_MODULE_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 17 | Index | `docs/INVARIANTS_INDEX.md` | UPDATED FOR CURRENT BASELINE |
| 18 | Dashboard | `src/dashboard/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 19 | Engine | `src/engine/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 20 | IPC | `src/ipc/INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 21 | CLI | `docs/runtime/CLI_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 22 | Doctor | `docs/runtime/DOCTOR_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 23 | Entrypoint | `docs/runtime/MAIN_INVARIANTS.md` | CARRIED FORWARD — REVALIDATION REQUIRED |
| 24 | Root library facade | `src/INVARIANTS.md` | SPECIFICATION ADDED — SOURCE CONFORMANCE UNVERIFIED |

The current canonical inventory includes 23 invariant-bearing documents: 15 crate documents, the system document, six daemon/runtime documents, and the root library facade. The register has 24 rows because the index is counted as a navigation artifact.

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

The following are observations from the earlier source review at `89d6ed14bf3007c357ffd26ffb4277c9c4395755`. They are historical carry-forward items, not current-master classifications. Current source evidence against `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d` is recorded separately in §8 and in `INVARIANT_STABILIZATION_2026-12-07.md`.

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

This stabilization branch structurally checks the 329-ID catalogue and canonical index links, and an isolated shell probe confirms the review-gate failure accumulator behaves correctly when the function is not piped. The Python validator passed synthetic positive and duplicate-ID negative fixtures, but has not yet been run against an actual checkout of this branch. The dedicated GitHub Actions workflow has no execution result yet; the complete review pipeline has not been run on this branch. Current-master CI evidence remains pinned to the exact source SHA in the stabilization record.

The next audit pass must use the exact current source SHA as the review reference, continue revalidating CF-01 through CF-15, and classify every invariant individually. A test/build result is valid only when tied to the exact source SHA and recorded command/workflow.

## 7. Completion criterion

The invariant system is complete only when:

1. All 23 invariant-bearing documents are linked from the canonical index.
2. Every invariant has a stable ID and a falsifiable statement.
3. Every invariant has an owning module and explicit cross-module transition map.
4. Every invariant is classified against the exact current source SHA.
5. Every `IMPLEMENTED` invariant has source and test evidence.
6. Every `VIOLATED` invariant has a finding and remediation reference.
7. Every `UNVERIFIED` invariant has a concrete verification task.
8. Build features and production runtime wiring are distinguished from workspace crate presence.


## 8. Current-master stabilization (2026-12-07)

The current baseline is `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. The 329-ID catalogue has been carried onto this baseline without renumbering. This is not a full conformance audit.

Current confirmed violations and their invariant mappings:

- **F-INV-010:** IPv6 bit-16 OR tagging aliases distinct prefixes; `DET-008`, `CGN-001`, `CGN-002`.
- **F-INV-011:** XDP lookup failures are treated as absence; `ENF-017`, `XDP-008`.
- **F-INV-012:** XDP counters are published non-atomically and reconciliation iterator handling fails compilation; `ENF-016`, `XDP-006`.
- **F-INV-013:** WAL-durable mesh mutation can be reported as uncommitted; `SYS-003`, `ENF-005`, `ENF-006`, `FLOW-008`; replay/ACK proof remains open for `MSH-010`.
- **F-INV-014:** review pipeline failure state was lost in a subshell on master; `OPS-027`. The stabilization branch removes that pipeline and adds the catalogue validator gate; full integration validation is pending.
- **F-INV-015:** quick-start installer installs an unverified release archive; `OPS-004`.

The former cross-family SHM collision is resolved at the pre-mixer namespace level by bit-16 tagging (`CGN-003`), but that change introduces the IPv6 intra-family alias above. The former XDP enumeration error-to-zero behavior was replaced with `?`, but current XDP correctness remains violated for the separate reasons recorded above.

Exact-SHA CI evidence and the full source references are in [INVARIANT_STABILIZATION_2026-12-07.md](INVARIANT_STABILIZATION_2026-12-07.md). All other IDs remain `UNVERIFIED` unless their current-baseline evidence is explicitly recorded in the catalogue. No Rust/BPF/dataplane behavior changed. Support scripts and the catalogue CI workflow were changed; their complete integrated execution remains pending.
