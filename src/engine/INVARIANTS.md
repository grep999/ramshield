> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 2, HEAD `02368628`):** Engine invariants re-opened at source — snapshot write refuse-before-touch on oversize (`src/engine/checkpoint.rs:57-89`), bounded load (`:131-164`, `MAX_SNAPSHOT_BYTES`), transactional restore with partial-cleanup (`:341-356`) and CIDR ceiling reject (`:371-396`); boot fail-closed on unusable snapshot + pruned history (`src/engine/boot.rs:486-509`). Local invariants 1-18: only 4-6 (recovery fatal/transactional/LSN) are **IMPLEMENTED (source-verified)** here; 1-3, 7-18 remain **UNVERIFIED** pending dedicated pass. Tests: checkpoint suite 9/9 PASS exit 0.

---

# src/engine — Invariants

**Meaning:** composes crates into the running pipeline; owns lifecycle, wiring, readiness, shutdown, snapshots and runtime health.

**Modules:** `mod.rs` Engine/channels/readiness/snapshot; `boot.rs` startup/recovery; `checkpoint.rs` snapshot/restore; `native.rs` AF_PACKET/TPACKET ingest; `adapters.rs` component adapters; `bgp.rs` speaker lifecycle; `upstream.rs` ExaBGP/FIFO/webhook; `synproxy.rs` nftables lifecycle; `rss.rs` resource placement; tests.

## Local invariants
1. Startup order: validate config -> WAL open/recovery -> snapshot restore -> Store reconstruction -> projections -> bounded channels -> workers -> listeners.
2. Ready only after mandatory components initialize and handshake.
3. Process alive != ready; failure never starts with empty reconstructed security state.
4. WAL recovery failure fatal unless explicit volatile fallback and visible durability loss.
5. Snapshot restore transactional; failed restore cannot leave partial state before replay.
6. Snapshot LSN durable; replay strictly after it; derived indexes/counters rebuilt.
7. Checkpoint barrier coordinates snapshot and mutation; no sync guard across await.
8. Enforcement actor runs independently; boot cannot inline-await and starve other services.
9. Worker handles owned, stopped/joined boundedly; final flush explicit.
10. Detection/Engine channel capacities agree at startup.
11. Native budgets reflect per-worker/global semantics and preserve width.
12. Native capture is observation, not enforcement; failure changes health per policy.
13. XDP active means attached/usable, not configured/constructed.
14. FIFO write, BGP send and peer route acceptance are separate states.
15. SYNPROXY enable/disable reconciles actual kernel rules including stale state after crash.
16. Dashboard snapshot is read-only.
17. Shutdown stops admission, drains/rejects queues, joins workers, persists required state and releases kernel resources.
18. Startup/shutdown are idempotent or explicitly one-shot.

## Transitions
main -> Engine -> recovery -> workers/listeners -> ready. IPC/native feed events; detection submits commands; enforcement owns Store/XDP; dashboard reads snapshots; optional mesh/BGP/upstream degrade independently.

## Proof obligations
Failure injection at every boot stage, partial restore, replay parity, actor starvation, channel mismatch, worker timeout, native budget, stale SYNPROXY, XDP attach failure, readiness and shutdown under load.

## Boot state machine
Constructed -> ConfigValidated -> WALRecovered -> SnapshotRestored -> StoreRebuilt -> ProjectionInitialized -> WorkersStarted -> ListenersStarted -> Ready. Failure of mandatory transition => Failed, never Ready.
