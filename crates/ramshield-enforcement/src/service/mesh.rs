use super::enforce::PendingMeshMutation;
use crate::*;
use ramshield_mesh::transport::{MeshMessage, MeshMutationKind, ReplicatedMeshMutation};

/// Local processing status for a batch drained from the mesh transport.
/// This is deliberately separate from the sender's socket-write report.
struct WalPeerInFlight {
    peer: std::net::SocketAddr,
    peers: std::sync::Arc<std::sync::Mutex<ahash::AHashSet<std::net::SocketAddr>>>,
}

impl Drop for WalPeerInFlight {
    fn drop(&mut self) {
        if let Ok(mut peers) = self.peers.lock() {
            peers.remove(&self.peer);
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeshApplyReport {
    pub received: usize,
    pub applied: usize,
    pub ignored: usize,
    pub failed: usize,
    pub state_changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MeshApplyOutcome {
    Applied,
    Ignored,
}

impl MeshApplyReport {
    fn record(
        &mut self,
        result: Result<MeshApplyOutcome, EnforcementError>,
        state_changed: bool,
        peer_node_id: u32,
        ip: std::net::IpAddr,
        action: &'static str,
    ) {
        self.received += 1;
        self.state_changed |= state_changed;
        match result {
            Ok(MeshApplyOutcome::Applied) => self.applied += 1,
            Ok(MeshApplyOutcome::Ignored) => self.ignored += 1,
            Err(error) => {
                self.failed += 1;
                tracing::warn!(
                    peer_node_id,
                    ip = %ip,
                    action,
                    error = %error,
                    "mesh message was received but local enforcement application failed; anti-entropy must retry"
                );
            }
        }
    }
}

/// Capture a recovery boundary and CRDT image that are mutually consistent.
///
/// The checkpoint barrier is acquired (awaited, never `try_lock`) BEFORE either
/// the durable LSN or the snapshot is read. Enforcement holds the same barrier
/// across [WAL append + CRDT merge], so under the guard
/// `snapshot == state after every mutation through boundary_lsn`.
/// The guard is never held across an await after acquisition.
async fn capture_mesh_recovery_snapshot(
    wal: &ramshield_storage::wal::Wal,
    shared: Option<&Arc<ramshield_storage::checkpoint_shared::CheckpointShared>>,
    blocklist: Option<&Arc<ramshield_mesh::aworset::AworsetBlocklist>>,
) -> Option<(u64, ramshield_mesh::aworset::AworsetSnapshot)> {
    let shared = shared?;
    let blocklist = blocklist?;
    let _guard = shared.barrier.lock().await;
    Some((wal.durable_lsn(), blocklist.export_snapshot()))
}

impl EnforcementService {
    /// Apply a tombstone that does not release the effective IP because
    /// another origin dot is still live. WAL append, fsync and CRDT merge are
    /// kept inside the checkpoint barrier; the aggregate Store projection stays
    /// blocked, so a concurrent checkpoint remains consistent.
    pub(crate) async fn persist_and_merge_unblock_only(
        &mut self,
        delta: &ramshield_mesh::aworset::ClusterUnblockDelta,
    ) -> Result<(), EnforcementError> {
        let checkpoint_arc = self.checkpoint_shared.clone();
        // The barrier is mandatory: WAL append + CRDT merge must be atomic
        // with respect to checkpoint and recovery-snapshot capture. There is
        // no await below this point, so the guard is never held across one.
        let _guard = match checkpoint_arc.as_ref() {
            Some(s) => Some(s.barrier.lock().await),
            None => None,
        };
        // F-01 recurring-admission fix: reserve the exact tombstone capacity
        // delta BEFORE the durable append, like every other mesh mutation.
        let slot = match self.mesh_blocklist.as_ref() {
            Some(mesh) => Some(crate::service::enforce::admit_mesh(
                mesh,
                (delta.ip, delta.dot.node_id, delta.dot.incarnation),
                ramshield_mesh::aworset::AdmissionKind::Unblock {
                    counter: delta.dot.counter,
                },
                &format!("unblock of {}", delta.ip),
            )?),
            None => None,
        };
        if let Some(wal) = self.wal.as_ref() {
            let ts_ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos() as u64)
                .unwrap_or(0);
            let mutation = PendingMeshMutation::Unblock {
                ip: delta.ip,
                node_id: delta.dot.node_id,
                incarnation: delta.dot.incarnation,
                counter: delta.dot.counter,
                removed_by: delta.removed_by,
                attestation: delta.attestation.clone(),
            };
            // RS-AUDIT-002: route both failures through the centralized
            // poisoned-WAL handler (attempt one reopen, alert) exactly like
            // the block/single/batch paths. A failed command still mutates no
            // CRDT or Store state.
            let lsn = wal
                .append(&mutation.to_wal_entry(ts_ns))
                .map_err(|error| self.wal_failure(wal, &error))?;
            wal.sync().map_err(|error| self.wal_failure(wal, &error))?;
            self.last_wal_lsn = Some(lsn);
        }
        if let Some(mesh) = &self.mesh_blocklist {
            // F-019: journal the removal's WAL position when we appended one.
            // CONC-001: a CRDT-rejected tombstone must not proceed to release
            // the aggregate Store projection; WAL is durable, surface failure.
            let merged = match slot.as_ref() {
                Some(reservation) => mesh.merge_unblock_delta_at_reserved(
                    delta,
                    self.last_wal_lsn.unwrap_or(0),
                    reservation,
                ),
                None => mesh.merge_unblock_delta_at(delta, self.last_wal_lsn.unwrap_or(0)),
            };
            if !merged {
                return Err(EnforcementError::Crdt(
                    "CRDT merge failed for unblock tombstone".into(),
                ));
            }
        }
        if let Some(slot) = slot {
            slot.commit();
        }
        Ok(())
    }

    /// Schedule bounded pages of this node's durable WAL to each peer.
    /// Network waits and WAL directory scans run off the enforcement actor's
    /// 250ms tick; each peer has at most one in-flight page.
    pub(crate) async fn replicate_mesh_wal(&mut self) {
        let (Some(wal), Some(handle)) = (self.wal.clone(), self.mesh_handle.clone()) else {
            return;
        };
        let cursors = self.mesh_wal_cursors.clone();
        let inflight = self.mesh_wal_inflight.clone();
        let peer_checkpoint_shared = self.checkpoint_shared.clone();
        let peer_blocklist = self.mesh_blocklist.clone();

        for peer in handle.peers() {
            if let Some((generation, boundary_lsn)) = handle.completed_recovery(peer).await {
                // The lock result is consumed before the await: holding the
                // `Result<MutexGuard, PoisonError>` temporary across an await
                // would make the whole future non-`Send`.
                let cursor_updated = match cursors.lock() {
                    Ok(mut values) => {
                        let current = values.get(&peer).copied().unwrap_or(0);
                        values.insert(peer, current.max(boundary_lsn));
                        true
                    }
                    Err(_) => false,
                };
                if cursor_updated {
                    handle
                        .acknowledge_recovery_cursor(peer, generation, boundary_lsn)
                        .await;
                }
            }
            if handle.recovery_completion_pending(peer).await {
                continue;
            }
            let inserted = inflight
                .lock()
                .map(|mut peers| peers.insert(peer))
                .unwrap_or(false);
            if !inserted {
                continue;
            }
            let cursor = cursors
                .lock()
                .ok()
                .and_then(|values| values.get(&peer).copied())
                .unwrap_or(0);
            let peer_wal = wal.clone();
            let peer_handle = handle.clone();
            let peer_cursors = cursors.clone();
            let peer_inflight = inflight.clone();
            let peer_checkpoint_shared = peer_checkpoint_shared.clone();
            let peer_blocklist = peer_blocklist.clone();
            tokio::spawn(async move {
                let _in_flight = WalPeerInFlight {
                    peer,
                    peers: peer_inflight,
                };
                let capture_recovery = async || {
                    capture_mesh_recovery_snapshot(
                        &peer_wal,
                        peer_checkpoint_shared.as_ref(),
                        peer_blocklist.as_ref(),
                    )
                    .await
                };
                let next_cursor = async {
                    let latest_lsn = peer_wal.durable_lsn();
                    if cursor >= latest_lsn {
                        return None;
                    }

                    let oldest_lsn = peer_wal.oldest_lsn();
                    let history_gap = match oldest_lsn {
                        Some(oldest) => cursor.saturating_add(1) < oldest,
                        None => cursor < latest_lsn,
                    };
                    if history_gap {
                        let Some((boundary_lsn, snapshot)) = capture_recovery().await else {
                            warn!(peer = %peer, "recovery snapshot capture unavailable; do not advance cursor");
                            return None;
                        };
                        peer_handle.request_full_sync(peer, boundary_lsn, snapshot).await;
                        warn!(peer = %peer, cursor_lsn = cursor, oldest_lsn = ?oldest_lsn, boundary_lsn,
                            "retention gap recovery requested; awaiting receiver proof");
                        return None;
                    }

                    let read_wal = peer_wal.clone();
                    let page = tokio::task::spawn_blocking(move || {
                        read_wal.replay_with_lsn_page(cursor, 16)
                    })
                    .await;
                    let (records, _has_more) = match page {
                        Ok(Ok(page)) => page,
                        Ok(Err(error)) => {
                            warn!(peer = %peer, error = %error, "mesh WAL page read failed");
                            return None;
                        }
                        Err(error) => {
                            warn!(peer = %peer, error = %error, "mesh WAL page worker failed");
                            return None;
                        }
                    };
                    if records.is_empty() {
                        let Some((boundary_lsn, snapshot)) = capture_recovery().await else {
                            warn!(peer = %peer, "recovery snapshot capture unavailable; do not advance cursor");
                            return None;
                        };
                        peer_handle.request_full_sync(peer, boundary_lsn, snapshot).await;
                        warn!(peer = %peer, cursor_lsn = cursor, boundary_lsn,
                            "empty WAL page with outstanding tail; awaiting receiver proof");
                        return None;
                    }
                    if records[0].0 > cursor.saturating_add(1) {
                        let Some((boundary_lsn, snapshot)) = capture_recovery().await else {
                            warn!(peer = %peer, "recovery snapshot capture unavailable; do not advance cursor");
                            return None;
                        };
                        peer_handle.request_full_sync(peer, boundary_lsn, snapshot).await;
                        warn!(peer = %peer, cursor_lsn = cursor, first_lsn = records[0].0, boundary_lsn,
                            "WAL page gap detected; awaiting receiver proof");
                        return None;
                    }
                    let start_lsn = records[0].0;
                    let end_lsn = records.last().map(|record| record.0).unwrap_or(cursor);
                    let mut mutations = Vec::new();
                    for (source_lsn, entry) in records {
                        if let WalEntry::MeshMutation {
                            schema_version,
                            origin_node_id,
                            origin_incarnation,
                            origin_counter,
                            ip,
                            action,
                            created_at_ms,
                            expires_at_ms,
                            tier,
                            removed_by,
                            signature,
                            ..
                        } = entry
                        {
                            if schema_version != 1
                                || origin_node_id == 0
                                || origin_counter == 0
                                || uuid::Uuid::parse_str(&origin_incarnation).is_err()
                            {
                                error!(
                                    peer = %peer,
                                    source_lsn,
                                    "invalid mesh WAL event blocks replication; peer cursor retained"
                                );
                                return None;
                            }
                            let Ok(ip) = ip.parse() else {
                                error!(
                                    peer = %peer,
                                    source_lsn,
                                    "invalid IP in mesh WAL event blocks replication; peer cursor retained"
                                );
                                return None;
                            };
                            mutations.push(ReplicatedMeshMutation {
                                source_lsn,
                                origin_node_id,
                                origin_incarnation,
                                origin_counter,
                                ip,
                                action: match action {
                                    ramshield_storage::wal::MeshMutationAction::Block => {
                                        MeshMutationKind::Block
                                    }
                                    ramshield_storage::wal::MeshMutationAction::Unblock => {
                                        MeshMutationKind::Unblock
                                    }
                                },
                                created_at_ms,
                                expires_at_ms,
                                tier,
                                removed_by,
                                attestation: signature,
                            });
                        }
                    }

                    let message = MeshMessage::WalBatch {
                        source_node_id: peer_handle.node_id(),
                        start_lsn,
                        end_lsn,
                        mutations,
                    };
                    match peer_handle.send_wal_batch(peer, message).await {
                        Ok(Some(ack_lsn)) if ack_lsn == end_lsn => Some(end_lsn),
                        Ok(ack_lsn) => {
                            warn!(
                                peer = %peer,
                                expected_lsn = end_lsn,
                                ack_lsn = ?ack_lsn,
                                "mesh WAL acknowledgement did not match page boundary; cursor retained"
                            );
                            None
                        }
                        Err(error) => {
                            warn!(
                                peer = %peer,
                                end_lsn,
                                error = %error,
                                "mesh WAL page was not acknowledged; cursor retained for retry"
                            );
                            None
                        }
                    }
                }
                .await;

                if let Some(next_lsn) = next_cursor
                    && let Ok(mut values) = peer_cursors.lock()
                {
                    values.insert(peer, next_lsn);
                }
            });
        }
    }

    /// Repair only IPs whose mesh WAL commit outlived a failed Store mutation.
    /// The queue is bounded per service tick; the CRDT is scanned once per
    /// non-empty batch rather than on every idle tick.
    pub(crate) async fn reconcile_mesh_projection(&mut self) {
        if self.mesh_projection_pending.is_empty() {
            return;
        }
        let Some(mesh) = self.mesh_blocklist.clone() else {
            self.mesh_projection_pending.clear();
            return;
        };
        const RECONCILE_BUDGET: usize = 64;
        let pending: Vec<_> = self
            .mesh_projection_pending
            .iter()
            .take(RECONCILE_BUDGET)
            .copied()
            .collect();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let active_ttls: std::collections::HashMap<_, _> =
            mesh.active_block_ttls(now_ms).into_iter().collect();

        for ip in pending {
            if self.mesh_operator_suppressions.contains(&ip) {
                self.mesh_projection_pending.remove(&ip);
                continue;
            }
            if let Some(ttl_seconds) = active_ttls.get(&ip).copied() {
                // F-021: no Store-state shortcut — a blocked Store record is
                // not evidence the kernel map holds the entry, so always
                // re-project and let the verified result clear pending.
                let cmd = EnforceCommand {
                    decision_id: Uuid::new_v4(),
                    policy_version: 1,
                    source: "mesh".into(),
                    actor: "mesh-projection-reconciler".into(),
                    timestamp_utc: (now_ms / 1000) as i64,
                    ttl_seconds,
                    reason: "mesh_final".into(),
                    ip,
                    cidr: None,
                    action: EnforceAction::Block,
                    evidence_source: ramshield_types::EvidenceSource::FleetSignals,
                };
                // Only treat the block as applied when XDP actually reached the kernel.
                // The store reports Blocked even when the projection failed, so
                // trusting store alone let a failed projection look done and
                // never retried — a fail-open until the (tick-broken) backstop.
                match self.enforce_durable_mesh_projection(cmd).await {
                    Ok(res) if res.xdp_applied => {
                        self.mesh_applied_ips.insert(ip);
                        self.mesh_projection_pending.remove(&ip);
                    }
                    Ok(_) => {
                        // Projection did not land in the kernel; keep `pending`
                        // so the next reconcile tick retries it.
                    }
                    Err(error) => {
                        warn!(ip = %ip, error = %error, "mesh-to-Store block reconciliation failed");
                    }
                }
                continue;
            }

            if !self.mesh_applied_ips.contains(&ip) {
                self.mesh_projection_pending.remove(&ip);
                continue;
            }
            let store_blocked = matches!(
                self.store.get(&ip),
                Some(Value::IpRecord(record)) if matches!(record.block_state, BlockState::Blocked { .. })
            );
            if !store_blocked {
                self.mesh_applied_ips.remove(&ip);
                self.mesh_projection_pending.remove(&ip);
                continue;
            }
            let cmd = EnforceCommand {
                decision_id: Uuid::new_v4(),
                policy_version: 1,
                source: "mesh".into(),
                actor: "mesh-projection-reconciler".into(),
                timestamp_utc: (now_ms / 1000) as i64,
                ttl_seconds: 0,
                reason: "mesh_purge".into(),
                ip,
                cidr: None,
                action: EnforceAction::Unblock,
                evidence_source: ramshield_types::EvidenceSource::FleetSignals,
            };
            if let Err(error) = self.enforce_durable_mesh_projection(cmd).await {
                warn!(ip = %ip, error = %error, "mesh-to-Store unblock reconciliation failed");
            }
            if !matches!(
                self.store.get(&ip),
                Some(Value::IpRecord(record)) if matches!(record.block_state, BlockState::Blocked { .. })
            ) {
                self.mesh_applied_ips.remove(&ip);
                self.mesh_projection_pending.remove(&ip);
            }
        }
    }

    pub(crate) async fn apply_mesh_messages(&mut self) -> MeshApplyReport {
        let mut report = MeshApplyReport::default();
        let Some(handle) = self.mesh_handle.clone() else {
            return report;
        };
        let messages = handle.drain_with_ack().await;
        if messages.is_empty() {
            return report;
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        for received in messages {
            let is_sync_frame = matches!(&received.message, MeshMessage::Sync { .. });
            let mut ack_accepted = true;
            let mut ack_lsn = None;
            match received.message.clone() {
                MeshMessage::Block(delta) => {
                    let peer_node_id = delta.dot.node_id;
                    let ip = delta.ip;
                    let (state_changed, result) = self.apply_mesh_block(delta, now_ms).await;
                    ack_accepted &= mesh_ackable(&result, self.wal.is_some());
                    report.record(result, state_changed, peer_node_id, ip, "block");
                }
                MeshMessage::Unblock(delta) => {
                    let peer_node_id = delta.dot.node_id;
                    let ip = delta.ip;
                    let (state_changed, result) = self.apply_mesh_unblock(delta, now_ms).await;
                    ack_accepted &= mesh_ackable(&result, self.wal.is_some());
                    report.record(result, state_changed, peer_node_id, ip, "unblock");
                }
                MeshMessage::Sync { blocks, unblocks } => {
                    for delta in blocks {
                        let peer_node_id = delta.dot.node_id;
                        let ip = delta.ip;
                        let (state_changed, result) = self.apply_mesh_block(delta, now_ms).await;
                        ack_accepted &= mesh_ackable(&result, self.wal.is_some());
                        report.record(result, state_changed, peer_node_id, ip, "sync_block");
                    }
                    for delta in unblocks {
                        let peer_node_id = delta.dot.node_id;
                        let ip = delta.ip;
                        let (state_changed, result) = self.apply_mesh_unblock(delta, now_ms).await;
                        ack_accepted &= mesh_ackable(&result, self.wal.is_some());
                        report.record(result, state_changed, peer_node_id, ip, "sync_unblock");
                    }
                }
                MeshMessage::WalBatch {
                    start_lsn: _,
                    end_lsn,
                    mutations,
                    ..
                } => {
                    for mutation in mutations {
                        let incarnation = match Uuid::parse_str(&mutation.origin_incarnation) {
                            Ok(incarnation) if !incarnation.is_nil() => incarnation,
                            _ => {
                                ack_accepted = false;
                                continue;
                            }
                        };
                        match mutation.action {
                            MeshMutationKind::Block => {
                                let delta = ramshield_mesh::aworset::ClusterBlockDelta {
                                    ip: mutation.ip,
                                    dot: ramshield_mesh::aworset::ClusterDot {
                                        node_id: mutation.origin_node_id,
                                        incarnation,
                                        counter: mutation.origin_counter,
                                    },
                                    created_at_ms: mutation.created_at_ms,
                                    expires_at_ms: mutation.expires_at_ms.unwrap_or(u64::MAX),
                                    tier: mutation.tier,
                                    attestation: mutation.attestation.clone(),
                                };
                                let peer_node_id = delta.dot.node_id;
                                let ip = delta.ip;
                                let (state_changed, result) =
                                    self.apply_mesh_block(delta, now_ms).await;
                                ack_accepted &= mesh_ackable(&result, self.wal.is_some());
                                report.record(result, state_changed, peer_node_id, ip, "wal_block");
                            }
                            MeshMutationKind::Unblock => {
                                let delta = ramshield_mesh::aworset::ClusterUnblockDelta {
                                    ip: mutation.ip,
                                    dot: ramshield_mesh::aworset::ClusterDot {
                                        node_id: mutation.origin_node_id,
                                        incarnation,
                                        counter: mutation.origin_counter,
                                    },
                                    removed_by: mutation.removed_by,
                                    attestation: mutation.attestation.clone(),
                                };
                                let peer_node_id = delta.dot.node_id;
                                let ip = delta.ip;
                                let (state_changed, result) =
                                    self.apply_mesh_unblock(delta, now_ms).await;
                                ack_accepted &= mesh_ackable(&result, self.wal.is_some());
                                report.record(
                                    result,
                                    state_changed,
                                    peer_node_id,
                                    ip,
                                    "wal_unblock",
                                );
                            }
                        }
                    }
                    if ack_accepted {
                        ack_lsn = Some(end_lsn);
                    }
                }
            }
            if is_sync_frame {
                // Sync/recovery frames are durable through the enforcement WAL
                // or the configured snapshot path, but do not expose a local
                // per-frame WAL cursor here. Do not reject recovery proof merely
                // because this path has no LSN to return.
                received.acknowledge_durable(ack_accepted);
            } else {
                received.acknowledge_with_lsn(ack_accepted, ack_lsn);
            }
        }
        // Notify only after processing a batch that changed the CRDT. A merge
        // still needs propagation if its later enforcement/XDP projection fails.
        if report.state_changed {
            handle.notify_remote_state_applied().await;
        }
        if report.failed > 0 {
            tracing::warn!(
                received = report.received,
                applied = report.applied,
                ignored = report.ignored,
                failed = report.failed,
                "mesh batch completed with enforcement failures"
            );
        }
        report
    }

    async fn apply_mesh_block(
        &mut self,
        delta: ramshield_mesh::aworset::ClusterBlockDelta,
        now_ms: u64,
    ) -> (bool, Result<MeshApplyOutcome, EnforcementError>) {
        if delta.expires_at_ms <= now_ms {
            return (false, Ok(MeshApplyOutcome::Ignored));
        }
        if self.mesh_operator_suppressions.contains(&delta.ip) {
            return (false, Ok(MeshApplyOutcome::Ignored));
        }
        // Do not mutate the CRDT yet. For a new dot, enforce_inner persists
        // and merges it while holding the checkpoint barrier, together with the
        // Store mutation. A retry of an already durable dot only repairs projection.
        let changed = {
            let Some(mesh) = self.mesh_blocklist.clone() else {
                return (false, Ok(MeshApplyOutcome::Ignored));
            };
            mesh.needs_merge_delta(&delta)
        };
        if should_skip_mesh_block(changed, self.mesh_applied_ips.contains(&delta.ip)) {
            return (changed, Ok(MeshApplyOutcome::Ignored));
        }
        // F-023: derive the deadline from the AGGREGATE CRDT state (max
        // active expiry, permanent wins). A shorter incoming dot must not
        // shorten a longer-lived or permanent origin's timer.
        let aggregate = self.mesh_blocklist.as_ref().and_then(|m| {
            m.active_block_ttls(now_ms)
                .into_iter()
                .find(|(ip, _)| *ip == delta.ip)
                .map(|(_, t)| t)
        });
        // active_block_ttls: 0 means at least one permanent origin dot.
        let expires_at_ms = match aggregate {
            Some(0) => u64::MAX,
            Some(t) => now_ms.saturating_add(t).max(delta.expires_at_ms),
            None => delta.expires_at_ms,
        };
        let remaining_ms = expires_at_ms.saturating_sub(now_ms);
        let ttl = if expires_at_ms == u64::MAX {
            0
        } else {
            remaining_ms.saturating_add(999) / 1000
        };
        if delta.expires_at_ms != u64::MAX && ttl == 0 {
            return (changed, Ok(MeshApplyOutcome::Ignored));
        }
        let cmd = EnforceCommand {
            decision_id: Uuid::new_v4(),
            policy_version: 1,
            source: "mesh".into(),
            actor: format!("mesh:{}", delta.dot.node_id),
            timestamp_utc: (now_ms / 1000) as i64,
            ttl_seconds: ttl,
            reason: "mesh_final".into(),
            ip: delta.ip,
            cidr: None,
            action: EnforceAction::Block,
            evidence_source: ramshield_types::EvidenceSource::FleetSignals,
        };
        self.mesh_projection_pending.insert(delta.ip);
        let enforce_result = if changed {
            self.enforce_mesh_mutation(
                cmd,
                PendingMeshMutation::Block {
                    ip: delta.ip,
                    node_id: delta.dot.node_id,
                    incarnation: delta.dot.incarnation,
                    counter: delta.dot.counter,
                    created_at_ms: delta.created_at_ms,
                    expires_at_ms: (delta.expires_at_ms != u64::MAX).then_some(delta.expires_at_ms),
                    tier: delta.tier,
                    attestation: delta.attestation.clone(),
                },
            )
            .await
        } else {
            self.enforce_durable_mesh_projection(cmd).await
        }
        .and_then(|result| require_xdp_projection(result, "block"));
        // F-021: Store state is not proof the XDP projection exists. Only a
        // successful projection (which require_xdp_projection verified) may
        // clear the pending marker; otherwise the retry is erased while the
        // kernel stays divergent.
        if enforce_result.is_ok()
            && matches!(
                self.store.get(&delta.ip),
                Some(Value::IpRecord(record)) if matches!(record.block_state, BlockState::Blocked { .. })
            )
        {
            self.mesh_applied_ips.insert(delta.ip);
            self.mesh_projection_pending.remove(&delta.ip);
        }
        let state_changed = changed
            && !matches!(
                &enforce_result,
                Err(EnforcementError::Wal(_) | EnforcementError::InvalidCommand(_))
            );
        (
            state_changed,
            enforce_result.map(|_| MeshApplyOutcome::Applied),
        )
    }

    async fn apply_mesh_unblock(
        &mut self,
        delta: ramshield_mesh::aworset::ClusterUnblockDelta,
        now_ms: u64,
    ) -> (bool, Result<MeshApplyOutcome, EnforcementError>) {
        let Some(mesh) = self.mesh_blocklist.clone() else {
            return (false, Ok(MeshApplyOutcome::Ignored));
        };
        // Predict the effective state without mutating it. The durable event and
        // tombstone merge must be atomic with the checkpoint barrier.
        let changed = mesh.needs_merge_unblock(&delta);
        let still_blocked = mesh.would_be_blocked_after_unblock(&delta, now_ms);
        let locally_applied = self.mesh_applied_ips.contains(&delta.ip);
        if changed && (still_blocked || !locally_applied) {
            return match self.persist_and_merge_unblock_only(&delta).await {
                Ok(()) => (true, Ok(MeshApplyOutcome::Ignored)),
                Err(error) => (false, Err(error)),
            };
        }
        if !changed && should_skip_mesh_unblock(still_blocked, locally_applied) {
            return (false, Ok(MeshApplyOutcome::Ignored));
        }
        let cmd = EnforceCommand {
            decision_id: Uuid::new_v4(),
            policy_version: 1,
            source: "mesh".into(),
            actor: format!("mesh:{}", delta.dot.node_id),
            timestamp_utc: (now_ms / 1000) as i64,
            ttl_seconds: 0,
            reason: "mesh_purge".into(),
            ip: delta.ip,
            cidr: None,
            action: EnforceAction::Unblock,
            evidence_source: ramshield_types::EvidenceSource::FleetSignals,
        };
        self.mesh_projection_pending.insert(delta.ip);
        let enforce_result = if changed {
            self.enforce_mesh_mutation(
                cmd,
                PendingMeshMutation::Unblock {
                    ip: delta.ip,
                    node_id: delta.dot.node_id,
                    incarnation: delta.dot.incarnation,
                    counter: delta.dot.counter,
                    removed_by: delta.removed_by,
                    attestation: delta.attestation.clone(),
                },
            )
            .await
        } else {
            self.enforce_durable_mesh_projection(cmd).await
        }
        .and_then(|result| require_xdp_projection(result, "unblock"));
        // F-021: same rule as the block path — only a verified projection
        // clears the pending marker.
        if enforce_result.is_ok()
            && !matches!(
                self.store.get(&delta.ip),
                Some(Value::IpRecord(record)) if matches!(record.block_state, BlockState::Blocked { .. })
            )
        {
            self.mesh_applied_ips.remove(&delta.ip);
            self.mesh_projection_pending.remove(&delta.ip);
        }
        let state_changed = changed
            && !matches!(
                &enforce_result,
                Err(EnforcementError::Wal(_) | EnforcementError::InvalidCommand(_))
            );
        (
            state_changed,
            enforce_result.map(|_| MeshApplyOutcome::Applied),
        )
    }
}

fn mesh_ackable(result: &Result<MeshApplyOutcome, EnforcementError>, has_wal: bool) -> bool {
    match result {
        Ok(MeshApplyOutcome::Ignored) => true,
        Ok(MeshApplyOutcome::Applied) => has_wal,
        // A-002: admission refusal happened BEFORE any durable write — no
        // mutation to acknowledge; the origin keeps it (it was refused there
        // too) and must not advance its cursor on this record.
        Err(EnforcementError::MeshAdmissionRejected(_))
        | Err(EnforcementError::Wal(_))
        | Err(EnforcementError::InvalidCommand(_))
        | Err(EnforcementError::Crdt(_)) => false,
        // Storage/XDP failures occur after the mesh event is durable and merged;
        // the local reconciler retries the projection independently.
        Err(_) => has_wal,
    }
}

fn require_xdp_projection(
    result: EnforceResult,
    action: &'static str,
) -> Result<EnforceResult, EnforcementError> {
    if result.xdp_applied {
        Ok(result)
    } else if !result.applied
        && result
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("CRDT merge"))
    {
        // CRDT merge rejection/no-change is not an XDP failure: the mutation
        // must not be acknowledged as applied even though its WAL record is
        // durable.
        let reason = result.error.unwrap_or_else(|| "CRDT merge failed".into());
        Err(EnforcementError::Crdt(reason))
    } else {
        Err(EnforcementError::Xdp(result.error.unwrap_or_else(|| {
            format!("mesh {action} committed but XDP projection was not applied")
        })))
    }
}

fn should_skip_mesh_block(crdt_changed: bool, locally_applied: bool) -> bool {
    !crdt_changed && locally_applied
}

fn should_skip_mesh_unblock(still_blocked: bool, locally_applied: bool) -> bool {
    still_blocked || !locally_applied
}

#[cfg(test)]
mod retry_tests {
    use super::{
        MeshApplyOutcome, MeshApplyReport, mesh_ackable, require_xdp_projection,
        should_skip_mesh_block, should_skip_mesh_unblock,
    };
    use crate::{EnforceResult, EnforcementError};
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn crdt_merge_failure_is_not_ackable_but_duplicate_is() {
        let result = EnforceResult {
            decision_id: uuid::Uuid::nil(),
            committed: true,
            applied: false,
            wal_lsn: Some(1),
            xdp_applied: false,
            error: Some("CRDT merge failed".into()),
        };
        let mapped = require_xdp_projection(result, "block");
        assert!(matches!(&mapped, Err(EnforcementError::Crdt(_))));
        assert!(
            !mesh_ackable(&mapped.map(|_| MeshApplyOutcome::Applied), true),
            "CRDT merge rejection must not be acknowledged as applied"
        );
        let no_change = EnforceResult {
            decision_id: uuid::Uuid::nil(),
            committed: true,
            applied: false,
            wal_lsn: Some(1),
            xdp_applied: false,
            error: Some("CRDT merge no change".into()),
        };
        let mapped = require_xdp_projection(no_change, "block");
        assert!(matches!(&mapped, Err(EnforcementError::Crdt(_))));
        assert!(
            !mesh_ackable(&mapped.map(|_| MeshApplyOutcome::Applied), true),
            "CRDT no-change must not be acknowledged as applied"
        );
        assert!(mesh_ackable(&Ok(MeshApplyOutcome::Applied), true));
        assert!(mesh_ackable(&Ok(MeshApplyOutcome::Ignored), false));
    }

    #[test]
    fn failed_xdp_projection_is_not_reported_as_applied() {
        let result = EnforceResult {
            decision_id: uuid::Uuid::nil(),
            committed: true,
            applied: true,
            wal_lsn: None,
            xdp_applied: false,
            error: None,
        };

        assert!(matches!(
            require_xdp_projection(result, "block"),
            Err(EnforcementError::Xdp(_))
        ));
    }

    #[test]
    fn application_report_distinguishes_applied_ignored_and_failed() {
        let mut report = MeshApplyReport::default();
        let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));

        report.record(Ok(MeshApplyOutcome::Applied), false, 7, ip, "block");
        report.record(Ok(MeshApplyOutcome::Ignored), false, 7, ip, "duplicate");
        report.record(
            Err(EnforcementError::Xdp("test projection failure".into())),
            true,
            7,
            ip,
            "block",
        );

        assert_eq!(report.received, 3);
        assert_eq!(
            report.applied, 1,
            "unexpected mesh apply report: {report:?}"
        );
        assert_eq!(report.ignored, 1);
        assert_eq!(report.failed, 1);
        assert!(
            report.state_changed,
            "a CRDT merge must trigger repair even if projection fails"
        );
    }

    #[test]
    fn unchanged_block_is_retried_until_local_projection_succeeds() {
        assert!(
            !should_skip_mesh_block(false, false),
            "failed prior apply must retry"
        );
        assert!(
            should_skip_mesh_block(false, true),
            "successful duplicate can be skipped"
        );
        assert!(
            !should_skip_mesh_block(true, true),
            "new CRDT state must be applied"
        );
    }

    #[test]
    fn merged_unblock_is_retried_until_local_projection_succeeds() {
        assert!(
            !should_skip_mesh_unblock(false, true),
            "failed prior unblock must retry"
        );
        assert!(
            should_skip_mesh_unblock(true, true),
            "another live ban still blocks the IP"
        );
        assert!(
            should_skip_mesh_unblock(false, false),
            "already-unapplied IP needs no duplicate unblock"
        );
    }
}

#[cfg(test)]
mod wal_batch_integration_tests {
    use super::*;
    use crate::StubXdpApplier;
    use ramshield_mesh::transport::{
        MeshHandle, MeshMessage, MeshMutationKind, MeshPeer, ReplicatedMeshMutation,
    };
    use ramshield_storage::wal::{MeshMutationAction, Wal, WalEntry};
    use ramshield_types::Durability;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tokio::net::TcpListener;

    /// Distinct per-node Ed25519 keys: each node signs only with its own
    /// private key; peers configure the matching public key.
    fn sender_keys() -> (Vec<u8>, Vec<u8>) {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[0x5Eu8; 32]);
        (
            signing.to_bytes().to_vec(),
            signing.verifying_key().as_bytes().to_vec(),
        )
    }
    fn receiver_keys() -> (Vec<u8>, Vec<u8>) {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[0x2Au8; 32]);
        (
            signing.to_bytes().to_vec(),
            signing.verifying_key().as_bytes().to_vec(),
        )
    }

    async fn free_addr() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    }

    #[tokio::test]
    async fn wal_batch_is_durable_before_ack_and_projection_retries() {
        let dir =
            std::env::temp_dir().join(format!("ramshield-mesh-batch-{}", uuid::Uuid::new_v4()));
        let dir_string = dir.to_string_lossy().into_owned();
        let wal =
            Arc::new(Wal::open(&dir_string, false, Durability::Fsync, 1 << 20, 1 << 24).unwrap());
        let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 111));
        let origin_incarnation = uuid::Uuid::new_v4();
        let receiver_addr = free_addr().await;
        let sender_addr = free_addr().await;
        let receiver_blocklist = Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(2));
        let receiver = MeshHandle::bind(
            2,
            receiver_blocklist.clone(),
            receiver_addr,
            vec![MeshPeer::new(1, sender_addr, sender_keys().1)],
            receiver_keys().0,
        )
        .await
        .unwrap();
        let listen_addr = receiver_addr;
        let sender = MeshHandle::bind(
            1,
            Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(1)),
            sender_addr,
            vec![MeshPeer::new(2, listen_addr, receiver_keys().1)],
            sender_keys().0,
        )
        .await
        .unwrap();
        let store = Arc::new(Store::new(16));
        store.traffic.ram_limit_mb.store(0, Ordering::Relaxed);
        let mut service = EnforcementService::new(
            store.clone(),
            Arc::new(Metrics::new()),
            Box::new(StubXdpApplier::<true>),
            Arc::new(AtomicBool::new(false)),
        )
        .with_wal(wal.clone())
        .with_mesh_blocklist(receiver_blocklist.clone())
        .with_mesh_handle(receiver.clone());

        let batch = MeshMessage::WalBatch {
            source_node_id: 1,
            start_lsn: 1,
            end_lsn: 1,
            mutations: vec![ReplicatedMeshMutation {
                source_lsn: 1,
                origin_node_id: 1,
                origin_incarnation: origin_incarnation.to_string(),
                origin_counter: 1,
                ip,
                action: MeshMutationKind::Block,
                created_at_ms: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64,
                expires_at_ms: None,
                tier: 2,
                removed_by: 0,
                attestation: None,
            }],
        };
        let sender_task = {
            let sender = sender.clone();
            tokio::spawn(async move { sender.send_wal_batch(listen_addr, batch).await })
        };

        let report = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let report = service.apply_mesh_messages().await;
                if report.received > 0 {
                    break report;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("service should process the WAL batch");
        assert_eq!(
            report.applied, 0,
            "Store projection should fail under a zero RAM budget: {report:?}"
        );
        assert_eq!(report.failed, 1, "report={report:?}");
        assert_eq!(sender_task.await.unwrap().unwrap(), Some(1));
        assert!(
            receiver_blocklist.is_blocked(
                &ip,
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64
            ),
            "the durable CRDT state must commit even when Store projection fails"
        );
        assert!(
            !matches!(
                store.get(&ip),
                Some(Value::IpRecord(record)) if matches!(record.block_state, BlockState::Blocked { .. })
            ),
            "the zero RAM budget should leave the Store projection pending"
        );
        assert!(service.mesh_projection_pending.contains(&ip));
        assert!(wal.replay().unwrap().iter().any(|entry| matches!(
            entry,
            WalEntry::MeshMutation {
                schema_version: 1,
                origin_node_id: 1,
                origin_counter: 1,
                action: MeshMutationAction::Block,
                ..
            }
        )));

        store.traffic.ram_limit_mb.store(16, Ordering::Relaxed);
        service.reconcile_mesh_projection().await;
        assert!(matches!(
            store.get(&ip),
            Some(Value::IpRecord(record)) if matches!(record.block_state, BlockState::Blocked { .. })
        ));
        assert!(!service.mesh_projection_pending.contains(&ip));

        sender.shutdown();
        receiver.shutdown();
        drop(service);
        drop(sender);
        drop(receiver);
        drop(wal);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn wal_cursor_retains_page_when_ack_lsn_does_not_match() {
        let dir =
            std::env::temp_dir().join(format!("ramshield-mesh-cursor-{}", uuid::Uuid::new_v4()));
        let lsn = {
            let wal = Wal::open(
                dir.to_string_lossy().as_ref(),
                false,
                Durability::Fsync,
                1 << 20,
                1 << 24,
            )
            .unwrap();
            let lsn = wal
                .append(
                    &PendingMeshMutation::Block {
                        ip: std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 112)),
                        node_id: 1,
                        incarnation: uuid::Uuid::new_v4(),
                        counter: 1,
                        created_at_ms: 1,
                        expires_at_ms: None,
                        tier: 2,
                        attestation: None,
                    }
                    .to_wal_entry(1),
                )
                .unwrap();
            wal.sync().unwrap();
            lsn
        };
        let wal = Arc::new(
            Wal::open(
                dir.to_string_lossy().as_ref(),
                false,
                Durability::Fsync,
                1 << 20,
                1 << 24,
            )
            .unwrap(),
        );

        let receiver_addr = free_addr().await;
        let sender_addr = free_addr().await;
        let receiver = MeshHandle::bind(
            2,
            Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(2)),
            receiver_addr,
            vec![MeshPeer::new(1, sender_addr, sender_keys().1)],
            receiver_keys().0,
        )
        .await
        .unwrap();
        let sender = MeshHandle::bind(
            1,
            Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(1)),
            sender_addr,
            vec![MeshPeer::new(2, receiver_addr, receiver_keys().1)],
            sender_keys().0,
        )
        .await
        .unwrap();

        let wrong_ack = Arc::new(AtomicBool::new(true));
        let frames_seen = Arc::new(AtomicUsize::new(0));
        let ack_task = tokio::spawn({
            let receiver = receiver.clone();
            let wrong_ack = wrong_ack.clone();
            let frames_seen = frames_seen.clone();
            async move {
                loop {
                    for frame in receiver.drain_with_ack().await {
                        let end_lsn = match &frame.message {
                            MeshMessage::WalBatch { end_lsn, .. } => Some(*end_lsn),
                            _ => None,
                        };
                        if end_lsn.is_some() {
                            frames_seen.fetch_add(1, Ordering::SeqCst);
                        }
                        if let Some(end_lsn) = end_lsn {
                            let reported = if wrong_ack.load(Ordering::SeqCst) {
                                end_lsn.saturating_add(1)
                            } else {
                                end_lsn
                            };
                            frame.acknowledge_with_lsn(true, Some(reported));
                        } else {
                            frame.acknowledge(true);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        });

        let mut service = EnforcementService::new(
            Arc::new(Store::new(16)),
            Arc::new(Metrics::new()),
            Box::new(StubXdpApplier::<false>),
            Arc::new(AtomicBool::new(false)),
        )
        .with_wal(wal.clone())
        .with_mesh_blocklist(Arc::new(ramshield_mesh::aworset::AworsetBlocklist::new(1)))
        .with_mesh_handle(sender.clone());

        service.replicate_mesh_wal().await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while frames_seen.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("first WAL page must reach the receiver");
        tokio::time::timeout(Duration::from_secs(3), async {
            while service
                .mesh_wal_inflight
                .lock()
                .unwrap()
                .contains(&receiver_addr)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("first replication attempt must settle");
        assert_eq!(
            service
                .mesh_wal_cursors
                .lock()
                .unwrap()
                .get(&receiver_addr)
                .copied(),
            None,
            "mismatched ACK must not advance the WAL cursor"
        );

        wrong_ack.store(false, Ordering::SeqCst);
        service.replicate_mesh_wal().await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while service
                .mesh_wal_cursors
                .lock()
                .unwrap()
                .get(&receiver_addr)
                .copied()
                != Some(lsn)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("matching ACK must advance the WAL cursor");

        ack_task.abort();
        sender.shutdown();
        receiver.shutdown();
        drop(service);
        drop(sender);
        drop(receiver);
        drop(wal);
        let _ = std::fs::remove_dir_all(dir);
    }
}
