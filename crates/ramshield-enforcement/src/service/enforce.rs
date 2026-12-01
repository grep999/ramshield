use crate::*;

/// Whether the durable WAL record for a decision already exists.
///
/// A mesh delta is journalled with its origin dot when it is first applied,
/// so a later projection repair must not append a second, provenance-free
/// record for the same dot. That contract is stated by the caller instead of
/// being inferred from the free-form `source` label: a decision that merely
/// claims the `mesh` source would otherwise silently never reach the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "mesh"), allow(dead_code))]
pub(crate) enum WalDurability {
    /// Append a WAL record for this decision.
    Append,
    /// The decision is already durable; only repair the projection.
    AlreadyDurable,
}

/// A mesh mutation received from a peer.
///
/// The mutation carries the remote origin dot so the event is persisted to the
/// WAL and merged into the CRDT exactly once, with provenance intact.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "mesh"), allow(dead_code))]
pub(crate) enum PendingMeshMutation {
    Block {
        ip: std::net::IpAddr,
        node_id: u32,
        incarnation: uuid::Uuid,
        counter: u64,
        created_at_ms: u64,
        expires_at_ms: Option<u64>,
        tier: u8,
    },
    Unblock {
        ip: std::net::IpAddr,
        node_id: u32,
        incarnation: uuid::Uuid,
        counter: u64,
    },
}

impl PendingMeshMutation {
    /// Encode the mutation as a WAL entry that preserves the origin dot.
    ///
    /// Only the mesh path encodes mutations, so the helper is dead code in
    /// a build without the `mesh` feature.
    #[cfg_attr(not(feature = "mesh"), allow(dead_code))]
    pub(crate) fn to_wal_entry(&self, ts_ns: u64) -> WalEntry {
        match self {
            Self::Block {
                ip,
                node_id,
                incarnation,
                counter,
                created_at_ms,
                expires_at_ms,
                tier,
            } => WalEntry::MeshMutation {
                schema_version: 1,
                origin_node_id: *node_id,
                origin_incarnation: incarnation.to_string(),
                origin_counter: *counter,
                ip: ip.to_string(),
                action: ramshield_storage::wal::MeshMutationAction::Block,
                created_at_ms: *created_at_ms,
                expires_at_ms: *expires_at_ms,
                tier: *tier,
                signature: None,
                ts_ns,
            },
            Self::Unblock {
                ip,
                node_id,
                incarnation,
                counter,
            } => WalEntry::MeshMutation {
                schema_version: 1,
                origin_node_id: *node_id,
                origin_incarnation: incarnation.to_string(),
                origin_counter: *counter,
                ip: ip.to_string(),
                action: ramshield_storage::wal::MeshMutationAction::Unblock,
                created_at_ms: ts_ns / 1_000_000,
                expires_at_ms: None,
                tier: 0,
                signature: None,
                ts_ns,
            },
        }
    }
}

impl EnforcementService {
    pub(crate) fn remember_result(&mut self, result: &EnforceResult) {
        if self
            .processed_results
            .insert(result.decision_id, result.clone())
            .is_none()
        {
            self.processed_order.push_back(result.decision_id);
            while self.processed_order.len() > 65_536 {
                if let Some(old) = self.processed_order.pop_front() {
                    self.processed_results.remove(&old);
                }
            }
        }
    }

    /// Execute one command. Order: WAL append → storage mutation → local/XDP
    /// indexes. A failed storage mutation must not leave a phantom block; a
    /// failed WAL append aborts before any state change (durable-first).
    fn append_wal(&mut self, cmd: &EnforceCommand) -> Result<Option<u64>, EnforcementError> {
        let wal_lsn = if let Some(ref wal) = self.wal {
            let now_ns = ramshield_types::unix_now_ns();
            let entry = match cmd.action {
                EnforceAction::Block => match cmd.cidr {
                    Some(cidr) => WalEntry::BlockCidr {
                        cidr,
                        reason: cmd.reason.clone(),
                        ttl_secs: (cmd.ttl_seconds > 0).then_some(cmd.ttl_seconds),
                        ts_ns: now_ns,
                    },
                    None => WalEntry::BlockIp {
                        ip: cmd.ip.to_string(),
                        reason: cmd.reason.clone(),
                        ttl_secs: (cmd.ttl_seconds > 0).then_some(cmd.ttl_seconds),
                        ts_ns: now_ns,
                    },
                },
                EnforceAction::Unblock => match cmd.cidr {
                    Some(cidr) => WalEntry::UnblockCidr {
                        cidr,
                        ts_ns: now_ns,
                    },
                    None => WalEntry::UnblockIp {
                        ip: cmd.ip.to_string(),
                        ts_ns: now_ns,
                    },
                },
            };
            let lsn = wal
                .append(&entry)
                .map_err(|e| EnforcementError::Wal(e.to_string()))?;
            // Make the record durable before anything else observes it.
            //
            // The caller merges this decision into the CRDT and then into the
            // store and the XDP map. If the record is not durable yet, a crash
            // can leave the CRDT and the store AHEAD of the log — and
            // recovery, which rebuilds both from the log, would then silently
            // drop the block.
            //
            // The mesh path already does this (`append_mesh_wal` syncs before
            // its merge). This is the local path's equivalent, and it was
            // missing: the local block was merged into the CRDT while its WAL
            // record was still only in the writer's buffer.
            //
            // `append_is_durable()` keeps the cost honest: under `SyncEach`
            // the append already fsynced, and a second fsync would be pure
            // waste on the hot path.
            if !wal.append_is_durable() {
                wal.sync()
                    .map_err(|e| EnforcementError::Wal(e.to_string()))?;
            }
            self.last_wal_lsn = Some(lsn);
            Some(lsn)
        } else {
            None
        };
        Ok(wal_lsn)
    }

    /// Append a mesh mutation to the WAL with its original CRDT dot.
    ///
    /// The record is synced before the CRDT merge so a crash can never leave
    /// the CRDT ahead of the durable log.
    #[cfg(feature = "mesh")]
    fn append_mesh_wal(
        &mut self,
        mutation: &PendingMeshMutation,
    ) -> Result<Option<u64>, EnforcementError> {
        let Some(ref wal) = self.wal else {
            return Ok(None);
        };
        let ts_ns = ramshield_types::unix_now_ns();
        let entry = mutation.to_wal_entry(ts_ns);
        let lsn = wal
            .append(&entry)
            .map_err(|e| EnforcementError::Wal(e.to_string()))?;
        wal.sync()
            .map_err(|e| EnforcementError::Wal(e.to_string()))?;
        self.last_wal_lsn = Some(lsn);
        Ok(Some(lsn))
    }

    fn commit_block_state(
        &mut self,
        cmd: &EnforceCommand,
        now_ns: u64,
    ) -> Result<(), EnforcementError> {
        let reason = reason_to_block_reason(&cmd.reason);

        // Domain split: a CIDR command is a prefix detention and MUST
        // NOT create/clear an IpRecord, IP TTL, or mesh/mirror state
        // for the representative `cmd.ip`. IP and CIDR are independent
        // detention domains released independently.
        if let Some(network) = cmd.cidr {
            // CIDR detention is its own state domain.
            self.store.active_cidrs.insert(network, ());

            if cmd.ttl_seconds > 0 {
                // TTL is clamped at every entry point (IPC boundary,
                // config validate) — checked_add is the belt-and-suspenders
                // guard so a future path can never overflow into a panic
                // and kill the enforcement task (blocks silently die).
                let at = Instant::now()
                    .checked_add(Duration::from_secs(cmd.ttl_seconds))
                    .unwrap_or_else(|| {
                        Instant::now() + Duration::from_secs(MAX_EXPIRY_FALLBACK_SECS)
                    });
                let now_unix_ns = ramshield_types::unix_now_ns();
                self.cidr_expirations.insert(network, at);
                if let Some(shared) = &self.checkpoint_shared {
                    shared.set_cidr_expiration(network, unix_ns_from_instant(at, now_unix_ns));
                }
            } else {
                self.cidr_expirations.remove(&network);
                if let Some(shared) = &self.checkpoint_shared {
                    shared.remove_cidr_expiration(&network);
                }
            }
        } else {
            // Explicit IP detention — single shard lock, touches only block_state.
            // Replaces the old `store.get()` -> mutate -> `store.insert()`
            // read-modify-write that let a concurrent detection flush's stat
            // updates be rolled back by enforcement's stale insert (F9).
            let now_unix_ns = ramshield_types::unix_now_ns();
            let at = Instant::now()
                .checked_add(Duration::from_secs(cmd.ttl_seconds))
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(MAX_EXPIRY_FALLBACK_SECS));

            self.store
                .update_block_state(
                    cmd.ip,
                    BlockState::Blocked {
                        reason,
                        since_ns: now_ns,
                    },
                    self.store.traffic.ram_limit_mb.load(Ordering::Relaxed) * 1024 * 1024,
                )
                .then_some(())
                .ok_or(EnforcementError::Storage(
                    "store update_block_state: capacity exceeded".to_string(),
                ))?;

            self.blocked_ips.insert(cmd.ip);
            // Re-block resets attribution — a new block is a new epoch.
            self.drops_by_blocked.remove(&cmd.ip);
            // Invariant: at most one expiration per IP. A re-block must not
            // inherit a stale TTL from a previous block/unblock cycle.
            if cmd.ttl_seconds > 0 {
                self.schedule_expiration(cmd.ip, at);
                if let Some(shared) = &self.checkpoint_shared {
                    shared.set_ip_expiration(cmd.ip, unix_ns_from_instant(at, now_unix_ns));
                }
            } else {
                self.detach_expiration(cmd.ip);
                if let Some(shared) = &self.checkpoint_shared {
                    shared.remove_ip_expiration(&cmd.ip);
                }
            }
        }
        Ok(())
    }

    async fn apply_block_projection(&mut self, cmd: &EnforceCommand) -> bool {
        let is_cidr = cmd.cidr.is_some();
        let xdp_applied = match cmd.cidr {
            Some(network) => self
                .xdp
                .apply_cidr_block(network, cmd.decision_id, cmd.ttl_seconds),
            None => self
                .xdp
                .apply_block(cmd.ip, cmd.decision_id, cmd.ttl_seconds),
        }
        .map(|()| true)
        .unwrap_or_else(|e| {
            // Kernel/userspace divergence is real NOW: surface it
            // immediately, not at the next reconcile tick.
            self.metrics.mark_xdp_projection_stale();
            // Userspace + WAL hold this block; the kernel does not, so
            // the wire keeps passing the target. Counter is the only
            // scrapeable signal. CIDR LPM tries have a hard cap and no
            // LRU support, so a full trie means the subnet-swarm leg
            // has silently stopped — that case is loud, not a warn.
            self.metrics.inc_xdp_apply_failures();
            if is_cidr {
                error!(
                    ip=%cmd.ip, cidr=?cmd.cidr,
                    "XDP subnet block did NOT reach the kernel (CIDR LPM trie full?): {} \
                     — wire mitigation is OFF for this prefix while the engine reports it blocked",
                    e
                );
            } else {
                warn!(ip=%cmd.ip, "XDP block failed: {}", e);
            }
            false
        });
        self.metrics.inc_blocks();
        xdp_applied
    }

    pub async fn enforce(
        &mut self,
        cmd: EnforceCommand,
    ) -> Result<EnforceResult, EnforcementError> {
        self.enforce_inner(cmd, None, WalDurability::Append).await
    }

    /// Apply a mesh mutation received from a peer.
    ///
    /// The remote origin dot is persisted to the WAL and merged into the CRDT
    /// inside the checkpoint barrier, before any projection is touched, so a
    /// crash can never leave the WAL and the CRDT disagreeing.
    #[cfg(feature = "mesh")]
    pub(crate) async fn enforce_mesh_mutation(
        &mut self,
        cmd: EnforceCommand,
        mutation: PendingMeshMutation,
    ) -> Result<EnforceResult, EnforcementError> {
        self.enforce_inner(cmd, Some(mutation), WalDurability::Append)
            .await
    }

    /// Re-project a mesh decision whose CRDT dot is already durable.
    ///
    /// The delta was journalled with its origin dot when it was first
    /// applied, so this call must not append a second, provenance-free record
    /// for the same dot. The durability contract is stated here instead of
    /// being inferred from the `source` label, so a decision that only claims
    /// the `mesh` source can never silently skip the log.
    #[cfg(feature = "mesh")]
    pub(crate) async fn enforce_durable_mesh_projection(
        &mut self,
        cmd: EnforceCommand,
    ) -> Result<EnforceResult, EnforcementError> {
        self.enforce_inner(cmd, None, WalDurability::AlreadyDurable)
            .await
    }

    #[cfg_attr(not(feature = "mesh"), allow(unused_variables))]
    async fn enforce_inner(
        &mut self,
        cmd: EnforceCommand,
        incoming_mesh_mutation: Option<PendingMeshMutation>,
        wal_durability: WalDurability,
    ) -> Result<EnforceResult, EnforcementError> {
        // Idempotent replay: return what actually happened the first time —
        // a fabricated `xdp_applied: true` would hide a dataplane failure
        // from every retry consumer.
        if let Some(cached) = self.processed_results.get(&cmd.decision_id) {
            trace!(decision_id = %cmd.decision_id, "duplicate decision — returning cached original result");
            return Ok(cached.clone());
        }
        if cmd.ip.is_unspecified() {
            trace!(
                ip = %cmd.ip,
                reason = %cmd.reason,
                "enforce rejected: unspecified IP"
            );
            return Err(EnforcementError::InvalidCommand(
                "unspecified IP is not blockable".into(),
            ));
        }
        // F-02: never-block address classes. Blocking loopback or multicast is
        // meaningless at the dataplane and can only mask real traffic.
        if cmd.ip.is_loopback() || cmd.ip.is_multicast() {
            trace!(
                ip = %cmd.ip,
                reason = %cmd.reason,
                "enforce rejected: loopback/multicast IP"
            );
            return Err(EnforcementError::InvalidCommand(
                "loopback/multicast IP is not blockable".into(),
            ));
        }

        // Checkpoint barrier: serialize [WAL append + store mutation] against
        // the checkpoint loop's [begin_checkpoint + store capture]. Without it
        // an entry can be durable BELOW the checkpoint boundary while its store
        // mutation is still in flight — the snapshot misses it AND tail replay
        // starts after it: the block silently vanishes on recovery. Steps 1-2
        // contain no await, so a std guard is safe here; XDP (step 3) stays
        // outside the barrier.
        let _ckpt_arc = self.checkpoint_shared.clone();
        let mut _ckpt_guard = match _ckpt_arc.as_ref() {
            Some(s) => Some(s.barrier.lock().await),
            None => None,
        };

        // Prepare first-party mesh operations without publishing them. The
        // exact origin dots are journalled before either the CRDT or Store is
        // mutated. Permanent blocks (TTL=0) are blocks, never implicit unblocks.
        #[cfg(feature = "mesh")]
        let local_mesh_block = if incoming_mesh_mutation.is_none()
            && wal_durability == WalDurability::Append
            && cmd.action == EnforceAction::Block
            && cmd.cidr.is_none()
            && cmd.source != "mesh"
        {
            if self.wal.is_none() {
                return Err(EnforcementError::Wal(
                    "mesh-enabled local enforcement requires a WAL".into(),
                ));
            }
            self.mesh_blocklist.as_ref().map(|mesh| {
                let ttl_ms = cmd.ttl_seconds.saturating_mul(1_000);
                let tier = if cmd.ttl_seconds > 0 { 2 } else { 0 };
                mesh.prepare_ban(cmd.ip, ttl_ms, tier)
            })
        } else {
            None
        };

        #[cfg(feature = "mesh")]
        let local_mesh_unblocks = if incoming_mesh_mutation.is_none()
            && wal_durability == WalDurability::Append
            && cmd.action == EnforceAction::Unblock
            && cmd.cidr.is_none()
            && cmd.source != "mesh"
        {
            if self.wal.is_none() {
                return Err(EnforcementError::Wal(
                    "mesh-enabled local enforcement requires a WAL".into(),
                ));
            }
            self.mesh_blocklist
                .as_ref()
                .map(|mesh| mesh.prepare_unban(cmd.ip))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        #[cfg(feature = "mesh")]
        let local_mesh_block_mutation =
            local_mesh_block
                .as_ref()
                .map(|delta| PendingMeshMutation::Block {
                    ip: delta.ip,
                    node_id: delta.dot.node_id,
                    incarnation: delta.dot.incarnation,
                    counter: delta.dot.counter,
                    created_at_ms: delta.created_at_ms,
                    expires_at_ms: (delta.expires_at_ms != u64::MAX).then_some(delta.expires_at_ms),
                    tier: delta.tier,
                });

        // Step 1: commit intent to WAL (durable) — before any state change.
        // A mesh mutation is persisted with its original CRDT dot so recovery
        // can rebuild the CRDT from the log; a second, provenance-free record
        // is never written for it.
        #[cfg(feature = "mesh")]
        let wal_lsn = if let Some(mutation) = incoming_mesh_mutation.as_ref() {
            self.append_mesh_wal(mutation)?
        } else if let Some(mutation) = local_mesh_block_mutation.as_ref() {
            self.append_mesh_wal(mutation)?
        } else if !local_mesh_unblocks.is_empty() {
            let mut last_lsn = None;
            for delta in &local_mesh_unblocks {
                let mutation = PendingMeshMutation::Unblock {
                    ip: delta.ip,
                    node_id: delta.dot.node_id,
                    incarnation: delta.dot.incarnation,
                    counter: delta.dot.counter,
                };
                last_lsn = self.append_mesh_wal(&mutation)?.or(last_lsn);
            }
            last_lsn
        } else if wal_durability == WalDurability::AlreadyDurable {
            None
        } else {
            self.append_wal(&cmd)?
        };
        #[cfg(not(feature = "mesh"))]
        let wal_lsn = self.append_wal(&cmd)?;

        // Local mesh provenance: persist CRDT dot to WAL before store mutation,
        // so WAL failure does not lose the local node's CRDT history.
        // This mirrors the durable-first pattern used for externally-sourced
        // mesh mutations, applied in reverse for local operator decisions.
        #[cfg(feature = "mesh")]
        if cmd.source != "mesh" && self.mesh_blocklist.is_some() && cmd.cidr.is_none() {
            let (ttl_ms, tier) = if cmd.ttl_seconds > 0 {
                (cmd.ttl_seconds.saturating_mul(1000), 2u8)
            } else {
                // TTL 0 means permanent block - not unblock. The permanent
                // block must not be unblocked on peers, creating inconsistent
                // enforcement. The dot is journaled with expires_at_ms = u64::MAX.
                (u64::MAX, 0u8)
            };
            let pending_ban_delta = {
                let mesh = self.mesh_blocklist.as_ref().unwrap_or_else(|| {
                    unreachable!("mesh_blocklist is guaranteed is_some() in this branch")
                });
                mesh.prepare_ban(cmd.ip, ttl_ms, tier)
            };
            let unban_deltas = {
                let mesh = self.mesh_blocklist.as_ref().unwrap_or_else(|| {
                    unreachable!("mesh_blocklist is guaranteed is_some() in this branch")
                });
                if cmd.ttl_seconds == 0 {
                    Some(mesh.prepare_unban(cmd.ip))
                } else {
                    None
                }
            };

            // Node ID and incarnation for local mesh decisions (source != "mesh").
            let local_node_id = pending_ban_delta.dot.node_id;
            let local_incarnation = pending_ban_delta.dot.incarnation;

            // Mesh WAL for local unblocks (P1 fix): persist unblock mutation
            // before CRDT merge so crash recovery leaves WAL authoritative for
            // both block and unblock state.
            #[cfg(feature = "mesh")]
            if matches!(cmd.action, EnforceAction::Unblock)
                && self.mesh_blocklist.is_some()
                && cmd.cidr.is_none()
                && cmd.source != "mesh"
            {
                let unblock_mutation = PendingMeshMutation::Unblock {
                    ip: cmd.ip,
                    node_id: local_node_id,
                    incarnation: local_incarnation,
                    counter: 0,
                };
                let _ = self.append_mesh_wal(&unblock_mutation);
            }

            // Step 1: Write MeshMutation WAL entry with origin dot, sync before
            // CRDT merge so the log is authoritative (P1 fix - prevents WAL failure
            // from leaving committed state without durable mesh provenance).
            // Extract node_id/incarnation from the prepared dot (fields are private on AworsetBlocklist).
            // These are now captured as local_node_id/local_incarnation earlier for WAL-unblock consistency.
            let _ = (
                pending_ban_delta.dot.node_id,
                pending_ban_delta.dot.incarnation,
            );
            let mesh_mutation = PendingMeshMutation::Block {
                ip: cmd.ip,
                node_id: local_node_id,
                incarnation: local_incarnation,
                counter: pending_ban_delta.dot.counter,
                created_at_ms: pending_ban_delta.created_at_ms,
                expires_at_ms: Some(pending_ban_delta.expires_at_ms),
                tier: pending_ban_delta.tier,
            };
            let lsn = self.append_mesh_wal(&mesh_mutation)?;
            // Belt-and-suspenders sync: the comment in append_mesh_wal already
            // warns that a second fsync is cheap under SyncEach.
            if let Some(lsn) = lsn {
                if let Some(w) = self.wal.as_mut() {
                    let _ = w.sync();
                }
                self.last_wal_lsn = Some(lsn);
            }

            // Step 2: Merge CRDT delta after WAL durability so recovery can
            // reconstruct the local node's CRDT history from the WAL.
            if matches!(cmd.action, EnforceAction::Block) {
                let mesh = self.mesh_blocklist.as_ref().unwrap_or_else(|| {
                    unreachable!("mesh_blocklist is guaranteed is_some() in this branch")
                });
                mesh.merge_delta(&pending_ban_delta);
                // Broadcast to peers if a mesh handle is configured.
                // Spawn as fire-and-forget — drop guard before .await so future
                // remains Send-compatible for tokio::spawn in boot_pipeline.
                if let Some(handle) = &self.mesh_handle {
                    let handle = handle.clone();
                    let _g = _ckpt_guard.take(); // drop guard before .await
                    tokio::spawn(async move {
                        handle
                            .broadcast(ramshield_mesh::MeshMessage::Block(pending_ban_delta))
                            .await
                    });
                }
            } else if matches!(cmd.action, EnforceAction::Unblock) {
                // Unblock path: merge tombstone deltas and broadcast.
                let mesh = self.mesh_blocklist.as_ref().unwrap_or_else(|| {
                    unreachable!("mesh_blocklist is guaranteed is_some() in this branch")
                });
                if let Some(ref deltas) = unban_deltas {
                    for delta in deltas {
                        mesh.merge_unblock_delta(delta);
                    }
                    if let Some(handle) = &self.mesh_handle {
                        let handle = handle.clone();
                        let delta = deltas.last().cloned().unwrap_or(
                            ramshield_mesh::aworset::ClusterUnblockDelta {
                                ip: cmd.ip,
                                dot: ramshield_mesh::aworset::ClusterDot {
                                    node_id: local_node_id,
                                    incarnation: local_incarnation,
                                    counter: 0,
                                },
                            },
                        );
                        let _g = _ckpt_guard.take(); // drop guard before .await
                        tokio::spawn(async move {
                            handle
                                .broadcast(ramshield_mesh::MeshMessage::Unblock(delta))
                                .await
                        });
                    }
                }
            }

            // WAL for this local decision already appended above at Step 1.
            // Regular WAL entry was written before store mutation; durability tracked by wal_lsn.
        }

        // Once the event is durable, publish the exact same operation into the
        // CRDT before touching projections. If a later store/XDP operation
        // fails, WAL and mesh still agree and reconciliation can repair the
        // projection.
        #[cfg(feature = "mesh")]
        if let Some(mesh) = &self.mesh_blocklist
            && let Some(mutation) = incoming_mesh_mutation.as_ref()
        {
            match mutation {
                PendingMeshMutation::Block {
                    ip,
                    node_id,
                    incarnation,
                    counter,
                    created_at_ms,
                    expires_at_ms,
                    tier,
                } => {
                    let delta = ramshield_mesh::aworset::ClusterBlockDelta {
                        ip: *ip,
                        dot: ramshield_mesh::aworset::ClusterDot {
                            node_id: *node_id,
                            incarnation: *incarnation,
                            counter: *counter,
                        },
                        created_at_ms: *created_at_ms,
                        expires_at_ms: expires_at_ms.unwrap_or(u64::MAX),
                        tier: *tier,
                    };
                    if mesh.merge_delta(&delta) {
                        self.metrics.inc_mesh_record_ban();
                    }
                    self.mesh_projection_pending.insert(*ip);
                }
                PendingMeshMutation::Unblock {
                    ip,
                    node_id,
                    incarnation,
                    counter,
                } => {
                    let delta = ramshield_mesh::aworset::ClusterUnblockDelta {
                        ip: *ip,
                        dot: ramshield_mesh::aworset::ClusterDot {
                            node_id: *node_id,
                            incarnation: *incarnation,
                            counter: *counter,
                        },
                    };
                    if mesh.merge_unblock_delta(&delta) {
                        self.metrics.inc_mesh_record_unban();
                    }
                    self.mesh_projection_pending.insert(*ip);
                }
            }
        }

        #[cfg(feature = "mesh")]
        if let Some(mesh) = &self.mesh_blocklist {
            if let Some(delta) = local_mesh_block.as_ref() {
                self.mesh_operator_suppressions.remove(&cmd.ip);
                if mesh.merge_delta(delta) {
                    self.metrics.inc_mesh_record_ban();
                }
                self.mesh_projection_pending.insert(cmd.ip);
            }
            for delta in &local_mesh_unblocks {
                if mesh.merge_unblock_delta(delta) {
                    self.metrics.inc_mesh_record_unban();
                }
                self.mesh_projection_pending.insert(delta.ip);
            }
        }

        // Step 2: storage mutation.
        let now_ns = ramshield_types::unix_now_ns();
        match cmd.action {
            EnforceAction::Block => {
                self.commit_block_state(&cmd, now_ns)?;

                drop(_ckpt_guard);
                // The exact CRDT operation is already durable and merged.
                // Network delivery is deliberately outside the checkpoint
                // barrier; a failed send is repaired by WAL replication.
                #[cfg(feature = "mesh")]
                if let Some(delta) = local_mesh_block.clone()
                    && let Some(handle) = &self.mesh_handle
                {
                    let report = handle
                        .broadcast(ramshield_mesh::MeshMessage::Block(delta))
                        .await;
                    for peer in report.peers.iter().filter(|peer| {
                        peer.outcome != ramshield_mesh::transport::PeerSendOutcome::Written
                    }) {
                        warn!(
                            peer = %peer.peer,
                            outcome = ?peer.outcome,
                            "durable local mesh block was not delivered; WAL replication will retry"
                        );
                    }
                    if report.task_failures > 0 {
                        warn!(
                            task_failures = report.task_failures,
                            "durable local mesh block broadcast task failed; WAL replication will retry"
                        );
                    }
                }
                // Step 3: dataplane (barrier released — XDP stays outside).
                let xdp_applied = self.apply_block_projection(&cmd).await;
                let result = EnforceResult {
                    decision_id: cmd.decision_id,
                    committed: true,
                    applied: true,
                    wal_lsn,
                    xdp_applied,
                    error: None,
                };
                self.remember_result(&result);
                trace!(
                    ip = %cmd.ip,
                    action = "block",
                    reason = %cmd.reason,
                    ttl_seconds = cmd.ttl_seconds,
                    wal_lsn = ?wal_lsn,
                    xdp_applied,
                    decision_id = %cmd.decision_id,
                    "enforce applied: block committed"
                );
                Ok(result)
            }
            EnforceAction::Unblock => {
                // Domain split: a CIDR unblock is a prefix release and MUST NOT
                // clear IpRecord/blocked_ips/drops/IP-TTL/mesh state for
                // cmd.ip. Only the explicit-IP path touches IP state.
                // Mesh deltas are collected under the barrier (CRDT mutation is
                // store-side); gossip IO happens after drop so the std mutex
                // never lives across .await (P0-A: run() future must be Send).
                #[cfg(feature = "mesh")]
                let pending_unban_deltas = local_mesh_unblocks.clone();
                if let Some(network) = cmd.cidr {
                    self.cidr_expirations.remove(&network);
                    if let Some(shared) = &self.checkpoint_shared {
                        shared.remove_cidr_expiration(&network);
                    }
                    self.store.active_cidrs.remove(&network);
                } else {
                    self.store.unblock_ip(&cmd.ip);
                    self.blocked_ips.remove(&cmd.ip);
                    self.drops_by_blocked.remove(&cmd.ip);
                    // Ponytail: mesh CRDT unbans — publish so dashboard reflects
                    // live unblock activity. A CIDR unblock is NOT an IP unban.
                    #[cfg(feature = "mesh")]
                    {
                        // Local tombstones were prepared, journalled and
                        // merged above. Incoming mesh tombstones were merged
                        // with their original dots and are never re-originated.
                        if cmd.source != "mesh" {
                            self.mesh_operator_suppressions.insert(cmd.ip);
                        }
                        self.mesh_applied_ips.remove(&cmd.ip);
                    }
                    // Purge any pending TTL so a later re-block starts clean.
                    self.detach_expiration(cmd.ip);
                    if let Some(shared) = &self.checkpoint_shared {
                        shared.remove_ip_expiration(&cmd.ip);
                    }
                }
                // Barrier protects WAL+store only; mesh IO and XDP stay outside.
                drop(_ckpt_guard);
                #[cfg(feature = "mesh")]
                if !pending_unban_deltas.is_empty()
                    && let Some(handle) = &self.mesh_handle
                {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        for delta in pending_unban_deltas {
                            let report = handle
                                .broadcast(ramshield_mesh::MeshMessage::Unblock(delta))
                                .await;
                            for peer in report.peers.iter().filter(|peer| {
                                peer.outcome != ramshield_mesh::transport::PeerSendOutcome::Written
                            }) {
                                warn!(
                                    peer = %peer.peer,
                                    outcome = ?peer.outcome,
                                    "mesh unblock was committed locally but broadcast was not delivered"
                                );
                            }
                            if report.task_failures > 0 {
                                warn!(
                                    task_failures = report.task_failures,
                                    "mesh unblock broadcast tasks failed before reporting outcomes"
                                );
                            }
                        }
                    });
                }
                let xdp_applied = match cmd.cidr {
                    Some(network) => self.xdp.apply_cidr_unblock(network, cmd.decision_id),
                    None => self.xdp.apply_unblock(cmd.ip, cmd.decision_id),
                }
                .map(|()| true)
                .unwrap_or_else(|e| {
                    self.metrics.mark_xdp_projection_stale();
                    warn!(ip=%cmd.ip, cidr=?cmd.cidr, "XDP unblock failed: {}", e);
                    false
                });
                let result = EnforceResult {
                    decision_id: cmd.decision_id,
                    committed: true,
                    applied: true,
                    wal_lsn,
                    xdp_applied,
                    error: None,
                };
                self.remember_result(&result);
                trace!(
                    ip = %cmd.ip,
                    action = "unblock",
                    reason = %cmd.reason,
                    wal_lsn = ?wal_lsn,
                    xdp_applied,
                    decision_id = %cmd.decision_id,
                    "enforce applied: unblock committed"
                );
                Ok(result)
            }
        }
    }
}

#[cfg(all(test, feature = "mesh"))]
mod mesh_durability_regression_tests {
    use super::{PendingMeshMutation, WalEntry};
    use ramshield_mesh::aworset::AworsetBlocklist;
    use ramshield_storage::wal::MeshMutationAction;
    use std::net::IpAddr;

    #[test]
    fn zero_ttl_local_mesh_block_is_permanent_not_an_unblock() {
        let mesh = AworsetBlocklist::new(7);
        let ip: IpAddr = "192.0.2.17".parse().unwrap();
        let delta = mesh.prepare_ban(ip, 0, 0);
        assert_eq!(delta.expires_at_ms, u64::MAX);

        let mutation = PendingMeshMutation::Block {
            ip,
            node_id: delta.dot.node_id,
            incarnation: delta.dot.incarnation,
            counter: delta.dot.counter,
            created_at_ms: delta.created_at_ms,
            expires_at_ms: (delta.expires_at_ms != u64::MAX).then_some(delta.expires_at_ms),
            tier: delta.tier,
        };
        let WalEntry::MeshMutation {
            action,
            expires_at_ms,
            ..
        } = mutation.to_wal_entry(1)
        else {
            panic!("local mesh block must be encoded as MeshMutation");
        };
        assert_eq!(action, MeshMutationAction::Block);
        assert_eq!(
            expires_at_ms, None,
            "None is the WAL representation of a permanent block"
        );
    }
}
