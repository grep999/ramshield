# Issue verification — grounded code review (hive round 2ff8cada)

Date: 2026-12-13. Base: origin/master 36a2c8b3. Sources: crates/ramshield-mesh/src/{lib,transport,hlc,condition_sync,aworset}.rs (7,298 lines).
Lanes: reviewer + glm53flash landed; savant errored (partial round — per-lane evidence only).
All load-bearing claims re-verified against source before promotion. Verified = confirmed by direct grep; raw agent text marked otherwise.

## #99 — forgeable shared peer HMAC identity — VALID
- Symmetric HMAC only: `type HmacSha256 = Hmac<Sha256>`; `trusted_keys: Arc<HashMap<u32, Vec<u8>>>` (transport.rs:587, built :628) means every node holds every peer's key — A can sign frames as B. VERIFIED.
- MAC payload `serde_json::to_vec(&(ts_ms, nonce, self.node_id, &body))` (:1325): binds ts, nonce, sender, body — NO recipient, NO protocol version, NO message-kind domain tag. Cross-recipient replay of a captured A→B frame verifies at C (C holds A's key, own replay cache). VERIFIED.
- Relay/forgery ambiguity (agent finding N1, PLAUSIBLE-verified by code reading): `read_stream` rejects only `WalBatch { source_node_id != env.node_id }` (:1461); Block/Sync dots are checked only `!= 0` (:1681-1714). Envelope-level signing alone cannot satisfy #17-P1 "compromised peer cannot forge another origin" — operations must be signed per origin, or origin≠sender must be rejected at the wire.
- Remediation bar higher than issue text states: the work order must cover N1 (per-origin operation signing) and N2 (recipient binding in MAC input).

## #100 — independent adversarial review gate — VALID (BLOCKED)
No asymmetric implementation exists (only `HmacSha256`/`sign`/`verify`). Nothing to review until #99 produces code. Keep open, blocked-on-#99.

## #101 — recovery state + causal ACK restart-safety — VALID (PARTIAL) + NEW defect N3
- Implemented: durable-ack gate (`acknowledge_inner`: accepted && recovery_durable), proof struct with boundary_lsn, sender-side completion gating, test `recovery_completion_proof_requires_a_durable_ack_lsn`. VERIFIED present.
- Missing: `receiver_recovery` / `sync_states` are plain in-memory maps, never serialized — restart reconstruction absent. VERIFIED (no serde/restore paths).
- Design conflict: `canonical_snapshot_digest` excludes tombstone epochs + peer acks by F-037 rationale (wire projection only); issue's digest invariant conflicts with a deliberate decision. Protocol decision needed, not a bug fix.
- NEW defect N3 (verified): `receiver_recovery` has NO eviction/remove path (grep: only insert/replace/complete). Completed sessions keep counting against `MAX_RECOVERY_TOTAL_ENTRIES` (65,536) — repeated recoveries across senders permanently exhaust the global budget until restart. Fail-closed but permanent degradation.
- Minor N4 (verified): `next_nonce()` (:1979-1986) can repeat after sender restart within a receiver's replay window → fail-closed transient drop.

## #17 — mesh acceptance blockers — VALID
P1 = #99 gap (no asymmetric code, no forged-origin negative test). P2: `condition_sync.rs` header itself says convergence guarantees "remain a prototype until network-fault and concurrent-pagination acceptance tests pass". P3: mesh has no default-enable path (explicit `bind` only). P0 items are CI/workflow, not in crate sources.

## #35 — resource optimization — VALID, out of mesh-crate scope
Baseline-config claims ungroundable in mesh sources. Mesh-relevant: bounds exist (`MAX_INCOMING_QUEUE=2048`, `MAX_RECOVERY_ENTRIES=65_536`, `MAX_RECOVERY_SNAPSHOT_BYTES=64MiB`, `MAX_CONFIGURED_PEERS=256`) — but N3 shows `MAX_RECOVERY_TOTAL_ENTRIES` behaves as a permanent leak, which is a #35 "no unbounded growth" acceptance item.

## Disposition
- All 5 issues stay OPEN (none stale, none fixed).
- #99 scope widening (N1/N2) and #101's N3 should be commented on the issues — owner call (GitHub writes).
- Suggested fix order: #99 protocol decision (per-origin signing + recipient binding) → #100 gate → #101 N3 eviction (small, independent) → #35 measurement work unblocked.
