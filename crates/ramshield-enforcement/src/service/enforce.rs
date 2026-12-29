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
        /// F-023: origin author attestation, journaled so WAL replication
        /// can prove authorship downstream.
        attestation: Option<String>,
    },
    Unblock {
        ip: std::net::IpAddr,
        node_id: u32,
        incarnation: uuid::Uuid,
        counter: u64,
        /// F-023: the node that performed the removal.
        removed_by: u32,
        attestation: Option<String>,
    },
}

impl PendingMeshMutation {
    /// A-002: the CRDT key this mutation would create (or remove) — used to
    /// reserve recovery capacity before the durable append.
    #[cfg(feature = "mesh")]
    pub(crate) fn key(&self) -> (std::net::IpAddr, u32, uuid::Uuid) {
        match self {
            Self::Block {
                ip,
                node_id,
                incarnation,
                ..
            }
            | Self::Unblock {
                ip,
                node_id,
                incarnation,
                ..
            } => (*ip, *node_id, *incarnation),
        }
    }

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
                attestation,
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
                removed_by: 0,
                signature: attestation.clone(),
                ts_ns,
            },
            Self::Unblock {
                ip,
                node_id,
                incarnation,
                counter,
                removed_by,
                attestation,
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
                removed_by: *removed_by,
                signature: attestation.clone(),
                ts_ns,
            },
        }
    }
}
/// F-01/P1: single admission conversion for enforcement paths. Busy and
/// AtCapacity are distinct pre-WAL refusals; neither admits without a guard.
#[cfg(feature = "mesh")]
pub(crate) fn admit_mesh(
    mesh: &Arc<ramshield_mesh::aworset::AworsetBlocklist>,
    key: (std::net::IpAddr, u32, uuid::Uuid),
    kind: ramshield_mesh::aworset::AdmissionKind,
    what: &str,
) -> Result<ramshield_mesh::aworset::AdmissionReservation, EnforcementError> {
    use ramshield_mesh::aworset::ReserveOutcome;
    match mesh.reserve_entry(key, kind) {
        ReserveOutcome::Admitted(slot) => Ok(slot),
        ReserveOutcome::Busy => Err(EnforcementError::MeshAdmissionRejected(format!(
            "mesh admission busy: another operation holds the reservation for {what}; refusing before WAL"
        ))),
        ReserveOutcome::AtCapacity => Err(EnforcementError::MeshAdmissionRejected(format!(
            "mesh CRDT at recovery capacity: refusing {what} before WAL"
        ))),
    }
}

/// RSQ-01: a successful IP insert at/over the IP LRU map's capacity evicts a
/// live block silently, so the projection must be marked stale for reconcile to
/// repair it. The gate compares against the IP map ceiling (`blocklist_capacity`
/// — the same compile-time source the kernel map and reconcile use), NOT the
/// CIDR LPM trie size: those are different maps with different sizes, and a
/// CIDR block never lands in `blocked_ips`. CIDR inserts use a hard-capped trie
/// that errors on full (handled by the apply error arm) and never evict.
#[cfg(feature = "xdp")]
pub(crate) fn ip_projection_evicted(is_cidr: bool, live_ips: usize) -> bool {
    !is_cidr && live_ips >= crate::xdp::blocklist_capacity()
}

/// F-05: a CIDR slot reserved before journaling. If the WAL append fails the
/// slot is released so the ceiling can never admit more than the durable log
/// describes; `commit()` disarms the rollback once the record is durable.
struct CidrSlotGuard {
    store: std::sync::Arc<ramshield_storage::Store>,
    cidr: Option<IpNetwork>,
}
impl CidrSlotGuard {
    fn commit(&mut self) {
        self.cidr = None;
    }
}
impl Drop for CidrSlotGuard {
    fn drop(&mut self) {
        if let Some(cidr) = self.cidr.take() {
            self.store.remove_active_cidr(&cidr);
            // N5: make the rollback observable. Without this a WAL-failure slot
            // release is indistinguishable from a normal unblock in the logs.
            trace!(cidr = ?cidr, "F-05: rolled back uncommitted active-CIDR reservation");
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
    /// F-02/N3: WAL append that keeps the F-05 reservation on an ambiguous
    /// failure. A poisoned WAL's `Err` can follow a durable write (rotation
    /// fsync failure after `durable_lsn` advanced); rolling back then deletes
    /// store state that replay will resurrect on reopen. Keeping the slot is
    /// the safe arm: a poisoned WAL requires reopen anyway, and replay rebuilds
    /// the store from the durable log either way. A non-poisoned `Err` is a
    /// pre-write rejection (record too large, LSN exhausted) — nothing durable,
    /// so the guard's rollback is correct.
    fn append_wal_reserving(
        &mut self,
        cmd: &EnforceCommand,
        slot: &mut Option<CidrSlotGuard>,
    ) -> Result<Option<u64>, EnforcementError> {
        match self.append_wal(cmd) {
            Ok(lsn) => Ok(lsn),
            Err(e) => {
                if self.wal.as_ref().is_some_and(|w| w.is_poisoned())
                    && let Some(s) = slot.as_mut()
                {
                    s.commit();
                }
                Err(e)
            }
        }
    }

    /// F-INT WAL poison flow: RAMWAL poisons on write failure and the caller
    /// must reopen. Production previously never reopened — a single failed
    /// write left every later enforcement command failing until daemon restart.
    /// On a poisoned handle, attempt ONE reopen (recovery re-reads disk; the
    /// failed command still returns Err and mutates nothing) and emit the
    /// alert-level log. If reopen itself fails, log and stay failed.
    pub(crate) fn wal_failure(
        &self,
        wal: &ramshield_storage::wal::Wal,
        err: &dyn std::fmt::Display,
    ) -> EnforcementError {
        let msg = err.to_string();
        if wal.is_poisoned() {
            match wal.reopen() {
                Ok(()) => tracing::error!(
                    error = %msg,
                    "WAL write failure poisoned the writer; reopened from disk (this command failed, no state mutated)"
                ),
                Err(reopen_err) => tracing::error!(
                    error = %msg,
                    reopen_error = %reopen_err,
                    "WAL write failure poisoned the writer AND reopen failed; enforcement durability unavailable until restart"
                ),
            }
        }
        EnforcementError::Wal(msg)
    }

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
            let lsn = wal.append(&entry).map_err(|e| self.wal_failure(wal, &e))?;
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
                wal.sync().map_err(|e| self.wal_failure(wal, &e))?;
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
        let lsn = wal.append(&entry).map_err(|e| self.wal_failure(wal, &e))?;
        wal.sync().map_err(|e| self.wal_failure(wal, &e))?;
        self.last_wal_lsn = Some(lsn);
        Ok(Some(lsn))
    }

    /// Append a multi-dot unblock as ONE record, then sync: the whole
    /// unblock is one durability unit. Per-dot records made it N independent
    /// commits, so a mid-loop failure left a durable partial unblock the
    /// caller was told failed (F-02).
    #[cfg_attr(not(feature = "mesh"), allow(dead_code))]
    fn append_mesh_wal_batch(
        &mut self,
        mutations: &[PendingMeshMutation],
    ) -> Result<Option<u64>, EnforcementError> {
        let Some(ref wal) = self.wal else {
            return Ok(None);
        };
        let Some(first) = mutations.first() else {
            return Ok(None);
        };
        let PendingMeshMutation::Unblock { ip, .. } = first else {
            // Only the unblock path batches; anything else is a caller bug.
            return Err(EnforcementError::Wal(
                "batched mesh WAL requires unblock mutations".into(),
            ));
        };
        // F-12: a non-unblock member is a caller bug — surface it as an error
        // instead of `unreachable!` (panic = "abort" kills the daemon).
        let mut dots = Vec::with_capacity(mutations.len());
        for mutation in mutations {
            match mutation {
                PendingMeshMutation::Unblock {
                    node_id,
                    incarnation,
                    counter,
                    removed_by,
                    attestation,
                    ..
                } => dots.push(ramshield_storage::wal::MeshDot {
                    node_id: *node_id,
                    incarnation: incarnation.to_string(),
                    counter: *counter,
                    removed_by: *removed_by,
                    attestation: attestation.clone(),
                }),
                PendingMeshMutation::Block { .. } => {
                    return Err(EnforcementError::InvalidCommand(
                        "mesh unblock batch must be homogeneous (first mutation is Unblock)".into(),
                    ));
                }
            }
        }
        let entry = ramshield_storage::wal::WalEntry::MeshUnblockBatch {
            schema_version: 1,
            ip: ip.to_string(),
            dots,
            ts_ns: ramshield_types::unix_now_ns(),
        };
        let lsn = wal.append(&entry).map_err(|e| self.wal_failure(wal, &e))?;
        wal.sync().map_err(|e| self.wal_failure(wal, &e))?;
        self.last_wal_lsn = Some(lsn);
        Ok(Some(lsn))
    }

    /// F-013: commit_block_state errors possible ONLY after the WAL record is
    /// durable (capacity admission race). Those must surface as committed-but-
    /// not-applied, not as a failed command.
    fn post_durable_storage_error(e: &EnforcementError) -> bool {
        matches!(e, EnforcementError::Storage(_))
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
            // F-04 (review R2/R3): the LIVE CIDR path needs the same
            // protected boundary as the replay path — a BlockCidr covering
            // loopback, the boot floor or a configured protected host cuts
            // the control plane exactly like a replayed one would.
            if ramshield_types::cidr_covers_protected(&network)
                || self
                    .protected_ips
                    .iter()
                    .any(|p| network.contains(ramshield_types::canonical_ip(*p)))
            {
                return Err(EnforcementError::InvalidCommand(
                    "CIDR covers a protected address".into(),
                ));
            }
            // CIDR detention is its own state domain.
            // RS-AUD-007: the preflight rejects a full table before journaling;
            // a `false` here means a concurrent insert consumed the last slot
            // between preflight and commit. Surface it — the authoritative
            // state is missing while the WAL record is durable.
            if !self.store.insert_active_cidr(network) {
                return Err(EnforcementError::Storage(
                    "active CIDR table full at commit — authoritative state missing (concurrent admission)".to_string(),
                ));
            }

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
                    self.store
                        .traffic
                        .ram_limit_mb
                        .load(Ordering::Relaxed)
                        .saturating_mul(1024 * 1024),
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
        .map(|()| self.xdp.kernel_projection_available())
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
        // A-01: the BPF maps are LRU. At capacity an insert evicts the coldest
        // live block without any error, so `xdp_applied` is true while an
        // older block has silently stopped being enforced. Mark the projection
        // stale at that point so the next tick reconciles (≤250 ms) instead of
        // waiting out the 10 s periodic window.
        #[cfg(feature = "xdp")]
        if xdp_applied && ip_projection_evicted(is_cidr, self.blocked_ips.len()) {
            self.metrics.mark_xdp_projection_stale();
        }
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
        // B2-9: canonicalize the address ONCE at the authoritative boundary so
        // validation, WAL, the userspace store, the mesh dot and the XDP
        // projection all agree on the same identity. `::ffff:127.0.0.1` must
        // be the v4 loopback (rejected below), not a v6 address that passes
        // the v6 loopback check and is then projected as a v4 block.
        let cmd = EnforceCommand {
            ip: ramshield_types::canonical_ip(cmd.ip),
            ..cmd
        };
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
        // F-01: an authenticated (or compromised-but-signed) mesh peer must
        // not be able to block this node's own or configured protected
        // addresses on the LIVE path — the WAL replay guard (F-55/R3-1) had
        // this and the live gate did not. Without it a mesh Block for the
        // management IP arms the XDP map, kills mesh/SSH/IPC, and the Unblock
        // that would fix it is itself blocked (console-only recovery).
        // Unblock stays allowed: it is the recovery action.
        if matches!(cmd.action, EnforceAction::Block)
            && is_protected_block_target(cmd.ip, &self.protected_ips)
        {
            trace!(ip = %cmd.ip, reason = %cmd.reason, "enforce rejected: protected address");
            return Err(EnforcementError::InvalidCommand(
                "protected address is not blockable".into(),
            ));
        }

        // B2-25: preflight the RAM budget BEFORE journaling. A block that
        // cannot fit must not leave a durable WAL record with no store mutation
        // (the commit below would fail after the append). Coarse check — the
        // precise one still runs at commit; this closes the common case.
        // Mesh mutations are exempt: their CRDT dot MUST commit even when the
        // Store projection fails (projection is retried), so a capacity
        // failure must not short-circuit the durable CRDT write.
        let skip_capacity_preflight = {
            #[cfg(feature = "mesh")]
            let local_mesh =
                cmd.source != "mesh" && self.mesh_blocklist.is_some() && cmd.cidr.is_none();
            #[cfg(not(feature = "mesh"))]
            let local_mesh = false;
            incoming_mesh_mutation.is_some() || cmd.source == "mesh" || local_mesh
        };
        // RS-AUD-006: an occupied entry is updated in place (no new allocation)
        // so a RAM-exhausted store must still accept a refresh/re-block for an
        // already-tracked IP. Only NEW entries need capacity.
        if !skip_capacity_preflight
            && cmd.cidr.is_none()
            && self.store.get(&cmd.ip).is_none()
            && self.store.block_capacity_exceeded()
        {
            trace!(ip = %cmd.ip, "enforce rejected: store RAM budget exhausted");
            return Err(EnforcementError::Storage(
                "store RAM budget exhausted; block not journalled".into(),
            ));
        }
        // RS-AUD-007: a full active-CIDR table must fail BEFORE journaling, not
        // be ignored after the WAL append (which would leave a durable CIDR
        // record with no authoritative store state — reconcile/checkpoint then
        // diverge from the dataplane).

        // Checkpoint barrier: serialize [WAL append + store mutation] against
        // the checkpoint loop's [begin_checkpoint + store capture]. Without it
        // an entry can be durable BELOW the checkpoint boundary while its store
        // mutation is still in flight — the snapshot misses it AND tail replay
        // starts after it: the block silently vanishes on recovery. Steps 1-2
        // contain no await, so a std guard is safe here; XDP (step 3) stays
        // outside the barrier.
        let _ckpt_arc = self.checkpoint_shared.clone();
        let _ckpt_guard = match _ckpt_arc.as_ref() {
            Some(s) => Some(s.barrier.lock().await),
            None => None,
        };

        // F-05: reserve the CIDR slot with the atomic CAS BEFORE the WAL append,
        // so admission and journaling are one unit. Reserving after the append
        // (the old path) could leave a durable CIDR record with no store state:
        // a concurrent insert that consumed the last slot made the post-append
        // `insert_active_cidr` fail, and the old relaxed preflight could not stop
        // it. The exclusive checkpoint barrier (CheckpointShared::barrier,
        // TokioMutex<()>) serializes enforcers against each other and against
        // checkpoint capture; the store CAS additionally covers non-barrier
        // inserters (boot-time restore) so the ceiling holds without them.
        // Declaration order matters: `cidr_slot` drops BEFORE `_ckpt_guard` at
        // function exit, so a rollback always happens under the barrier and a
        // checkpoint never captures the phantom slot. This also closes the
        // re-admit race (N4): while the barrier is held, no other enforcer can
        // commit the same CIDR, so our Drop cannot delete a live re-admission.
        // N1: a CIDR command must never bypass the capacity preflight — the
        // bypass arms are mesh-only and mesh commands carry cidr: None. If that
        // ever changes, admission would skip reservation and re-open the F-05
        // divergence; catch it in debug builds instead of silently regressing.
        // ponytail: guard is kept (not inlined explicit rollback) because mesh
        // provenance path has multiple early returns between reserve and commit.
        debug_assert!(
            cmd.cidr.is_none() || !skip_capacity_preflight,
            "CIDR command bypassed capacity preflight (F-05 divergence risk)"
        );
        let mut cidr_slot: Option<CidrSlotGuard> = None;
        if !skip_capacity_preflight && let Some(cidr) = cmd.cidr {
            // F1: arm the rollback ONLY when this call created the entry.
            // `AlreadyActive` allocates nothing, so arming it would let a later
            // WAL failure delete another enforcer's committed block.
            match self.store.reserve_active_cidr(cidr) {
                CidrReservation::Full => {
                    trace!(cidr = ?cmd.cidr, "enforce rejected: active CIDR table full");
                    return Err(EnforcementError::Storage(
                        "active CIDR table full; block not journalled".into(),
                    ));
                }
                CidrReservation::Reserved => {
                    cidr_slot = Some(CidrSlotGuard {
                        store: self.store.clone(),
                        cidr: Some(cidr),
                    });
                }
                CidrReservation::AlreadyActive => {}
            }
        }

        // Step 1: commit intent to WAL (durable) — before any state change
        // except the F-05 CIDR slot reservation above (CidrSlotGuard::drop
        // rolls it back on WAL failure, so the store never keeps a slot the
        // log does not describe).
        // A mesh mutation is persisted with its original CRDT dot so recovery
        // can rebuild the CRDT from the log; a second, provenance-free record
        // is never written for it.
        // A local mesh IP operation is journaled as its CRDT mutation ONLY.
        // Writing a provenance-free BlockIp/UnblockIp record first would leave
        // a durable action behind when the mesh append then fails, and recovery
        // folds the two record kinds separately (the caller was told it failed).
        #[cfg(feature = "mesh")]
        let local_mesh_provenance =
            cmd.source != "mesh" && self.mesh_blocklist.is_some() && cmd.cidr.is_none();
        #[cfg(not(feature = "mesh"))]
        let local_mesh_provenance = false;

        #[cfg(feature = "mesh")]
        let mut inbound_slot = match incoming_mesh_mutation.as_ref() {
            // A-002: reserve BEFORE the durable append so a capacity refusal
            // at the receiving node is never journaled either.
            Some(mutation) => {
                let mesh = self.mesh_blocklist.clone().ok_or_else(|| {
                    EnforcementError::MeshAdmissionRejected(
                        "mesh mutation received without a local CRDT".into(),
                    )
                })?;
                let (ip, node_id, incarnation) = mutation.key();
                let kind = match mutation {
                    PendingMeshMutation::Block { .. } => {
                        ramshield_mesh::aworset::AdmissionKind::Block
                    }
                    PendingMeshMutation::Unblock { counter, .. } => {
                        ramshield_mesh::aworset::AdmissionKind::Unblock { counter: *counter }
                    }
                };
                Some(admit_mesh(
                    &mesh,
                    (ip, node_id, incarnation),
                    kind,
                    &format!("relayed mutation for {ip}"),
                )?)
            }
            None => None,
        };
        #[cfg(feature = "mesh")]
        let mut wal_lsn = match incoming_mesh_mutation.as_ref() {
            Some(mutation) => self.append_mesh_wal(mutation)?,
            // The caller states that this decision is already durable (a mesh
            // delta that was journalled with its origin dot when it was first
            // applied), so only the projection is repaired here.
            None if wal_durability == WalDurability::AlreadyDurable => None,
            None if local_mesh_provenance => None,
            None => self.append_wal_reserving(&cmd, &mut cidr_slot)?,
        };
        #[cfg(not(feature = "mesh"))]
        let wal_lsn = self.append_wal_reserving(&cmd, &mut cidr_slot)?;

        // F-001: an incoming mesh mutation must be durable before any CRDT
        // merge. append_mesh_wal returns Ok(None) when WAL is disabled —
        // fail closed instead of merging into the CRDT with no durable record.
        if incoming_mesh_mutation.is_some() && wal_lsn.is_none() {
            return Err(EnforcementError::Wal(
                "mesh mutation requires WAL enabled".into(),
            ));
        }

        // The record is durable from here on: keep the reserved slot on every arm
        // (including a later store error, where reconcile/replay owns repair).
        // Only a WAL failure above rolls it back.
        if let Some(slot) = cidr_slot.as_mut() {
            slot.commit();
        }

        // Local mesh provenance: persist the CRDT mutation to the WAL before
        // the store mutation, so a WAL failure does not lose the local node's
        // CRDT history. A Block originates exactly one new dot; an Unblock
        // originates NO new dot and journals the real tombstones of the dots
        // currently observed for the IP (positive origin counters only).
        // Every WAL failure is propagated: the barrier is held and no
        // projection has been touched yet.
        #[cfg(feature = "mesh")]
        let mut local_unblock_deltas: Vec<ramshield_mesh::aworset::ClusterUnblockDelta> =
            Vec::new();
        #[cfg(feature = "mesh")]
        if cmd.source != "mesh"
            && cmd.cidr.is_none()
            && let Some(mesh) = self.mesh_blocklist.clone()
        {
            match cmd.action {
                EnforceAction::Block => {
                    let (ttl_ms, tier) = if cmd.ttl_seconds > 0 {
                        (cmd.ttl_seconds.saturating_mul(1000), 2u8)
                    } else {
                        // TTL 0 means permanent block. The dot is journaled
                        // with expires_at_ms = u64::MAX.
                        (u64::MAX, 0u8)
                    };
                    let pending_ban_delta =
                        mesh.prepare_ban(cmd.ip, ttl_ms, tier).ok_or_else(|| {
                            EnforcementError::MeshAdmissionRejected(
                                "mesh dot counter exhausted at u64::MAX: refusing block before WAL"
                                    .into(),
                            )
                        })?;
                    let mesh_mutation = PendingMeshMutation::Block {
                        ip: cmd.ip,
                        node_id: pending_ban_delta.dot.node_id,
                        incarnation: pending_ban_delta.dot.incarnation,
                        counter: pending_ban_delta.dot.counter,
                        created_at_ms: pending_ban_delta.created_at_ms,
                        expires_at_ms: Some(pending_ban_delta.expires_at_ms),
                        tier: pending_ban_delta.tier,
                        attestation: pending_ban_delta.attestation.clone(),
                    };
                    // A-002: reserve the capacity slot BEFORE the WAL append.
                    // A live CRDT refusal must never be journaled, otherwise
                    // boot replay resurrects a block the live path rejected.
                    let slot = admit_mesh(
                        &mesh,
                        (
                            pending_ban_delta.ip,
                            pending_ban_delta.dot.node_id,
                            pending_ban_delta.dot.incarnation,
                        ),
                        ramshield_mesh::aworset::AdmissionKind::Block,
                        &format!("block of {}", pending_ban_delta.ip),
                    )?;
                    // append_mesh_wal appends AND syncs before returning.
                    // A WAL failure drops `slot`, releasing the reservation.
                    wal_lsn = self.append_mesh_wal(&mesh_mutation)?;

                    // Merge only after WAL durability so recovery can
                    // reconstruct the local node's CRDT history. The held
                    // reservation makes this merge capacity-safe.
                    let merge_outcome = mesh.merge_delta_reserved(&pending_ban_delta, &slot);
                    match merge_outcome {
                        ramshield_mesh::aworset::MergeOutcome::Applied
                        | ramshield_mesh::aworset::MergeOutcome::AlreadyPresent => {
                            slot.commit();
                        }
                        ramshield_mesh::aworset::MergeOutcome::NoChange => {
                            // Stale / tombstone-dominated block: the durable WAL
                            // record exists on this node, but the CRDT refused to
                            // change state. Do not project it as a new block;
                            // callers must reconcile from authoritative state.
                            return Ok(EnforceResult {
                                decision_id: cmd.decision_id,
                                committed: true,
                                applied: false,
                                wal_lsn,
                                xdp_applied: false,
                                error: Some("CRDT merge no change".into()),
                            });
                        }
                        ramshield_mesh::aworset::MergeOutcome::Rejected => {
                            // Merge failure is fatal to the durable application contract.
                            // We must not produce an accepted ACK or cursor advance on a
                            // CRDT-rejected state, but the WAL record IS durable (already
                            // synced by append_mesh_wal). Report committed=true and
                            // applied=false with an explicit error so callers know
                            // reconciliation is required rather than silently retrying.
                            return Ok(EnforceResult {
                                decision_id: cmd.decision_id,
                                committed: true,
                                applied: false,
                                wal_lsn,
                                xdp_applied: false,
                                error: Some("CRDT merge failed".into()),
                            });
                        }
                    }
                    // Broadcast is fire-and-forget; the spawned future does not
                    // capture the barrier guard, which stays held until the
                    // Store mutation below has completed.
                    if let Some(handle) = &self.mesh_handle {
                        let handle = handle.clone();
                        tokio::spawn(async move {
                            handle
                                .broadcast(ramshield_mesh::MeshMessage::Block(pending_ban_delta))
                                .await
                        });
                    }
                }
                EnforceAction::Unblock => {
                    // Tombstones come from the dots actually observed. Never
                    // allocate a new block dot for an unblock.
                    let deltas = mesh.prepare_unban(cmd.ip);
                    // One durability unit: append every dot, sync once (F-02).
                    let mutations: Vec<_> = deltas
                        .iter()
                        .map(|delta| PendingMeshMutation::Unblock {
                            ip: delta.ip,
                            node_id: delta.dot.node_id,
                            incarnation: delta.dot.incarnation,
                            counter: delta.dot.counter,
                            removed_by: delta.removed_by,
                            attestation: delta.attestation.clone(),
                        })
                        .collect();
                    // A-002: reserve every NEW tombstone slot before the batch
                    // append. An admission refusal is then a clean pre-WAL
                    // error (nothing durable, nothing merged).
                    let mut slots = Vec::with_capacity(deltas.len());
                    for delta in &deltas {
                        slots.push(admit_mesh(
                            &mesh,
                            (delta.ip, delta.dot.node_id, delta.dot.incarnation),
                            ramshield_mesh::aworset::AdmissionKind::Unblock {
                                counter: delta.dot.counter,
                            },
                            &format!("unblock of {}", delta.ip),
                        )?);
                    }
                    if mutations.is_empty() {
                        // No observed dot means no CRDT tombstone to journal.
                        // The command still has to be durable: without this the
                        // store was mutated with zero WAL records (F-03).
                        wal_lsn = self.append_wal(&cmd)?;
                    } else {
                        wal_lsn = self.append_mesh_wal_batch(&mutations)?;
                    }
                    let mut crdt_rejected = false;
                    for (delta, slot) in deltas.iter().zip(slots.iter()) {
                        // F-019: record the removal's WAL position.
                        // CONC-001: refuse to unblock if the CRDT rejected the
                        // tombstone (capacity/invalid dot). WAL is durable, so
                        // report committed-but-not-applied like the block path
                        // instead of diverging Store/XDP from the CRDT.
                        // P1: hand off the exact reservation token to the merge.
                        if !mesh.merge_unblock_delta_at_reserved(delta, wal_lsn.unwrap_or(0), slot)
                        {
                            crdt_rejected = true;
                        }
                    }
                    if crdt_rejected {
                        return Ok(EnforceResult {
                            decision_id: cmd.decision_id,
                            committed: true,
                            applied: false,
                            wal_lsn,
                            xdp_applied: false,
                            error: Some("CRDT merge failed".into()),
                        });
                    }
                    for slot in slots {
                        slot.commit();
                    }
                    // Broadcast happens after the Store mutation, in the
                    // Unblock arm below, for the complete tombstone set.
                    local_unblock_deltas = deltas;
                }
            }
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
                    attestation,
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
                        attestation: attestation.clone(),
                    };
                    let merge_outcome = match inbound_slot.as_ref() {
                        Some(slot) => mesh.merge_delta_reserved(&delta, slot),
                        None => mesh.merge_delta(&delta),
                    };
                    match merge_outcome {
                        ramshield_mesh::aworset::MergeOutcome::Applied
                        | ramshield_mesh::aworset::MergeOutcome::AlreadyPresent => {}
                        ramshield_mesh::aworset::MergeOutcome::NoChange => {
                            return Ok(EnforceResult {
                                decision_id: cmd.decision_id,
                                committed: true,
                                applied: false,
                                wal_lsn,
                                xdp_applied: false,
                                error: Some("CRDT merge no change".into()),
                            });
                        }
                        ramshield_mesh::aworset::MergeOutcome::Rejected => {
                            return Ok(EnforceResult {
                                decision_id: cmd.decision_id,
                                committed: true,
                                applied: false,
                                wal_lsn,
                                xdp_applied: false,
                                error: Some("CRDT merge failed".into()),
                            });
                        }
                    }
                }
                PendingMeshMutation::Unblock {
                    ip,
                    node_id,
                    incarnation,
                    counter,
                    removed_by,
                    attestation,
                } => {
                    let delta = ramshield_mesh::aworset::ClusterUnblockDelta {
                        ip: *ip,
                        dot: ramshield_mesh::aworset::ClusterDot {
                            node_id: *node_id,
                            incarnation: *incarnation,
                            counter: *counter,
                        },
                        removed_by: *removed_by,
                        attestation: attestation.clone(),
                    };
                    let merge_success = match inbound_slot.as_ref() {
                        Some(slot) => mesh.merge_unblock_delta_reserved(&delta, slot),
                        None => mesh.merge_unblock_delta(&delta),
                    };
                    if !merge_success {
                        return Ok(EnforceResult {
                            decision_id: cmd.decision_id,
                            committed: true,
                            applied: false,
                            wal_lsn,
                            xdp_applied: false,
                            error: Some("CRDT merge failed".into()),
                        });
                    }
                }
            }
            if let Some(slot) = inbound_slot.take() {
                slot.commit();
            }
        }

        // Step 2: storage mutation.
        let now_ns = ramshield_types::unix_now_ns();
        match cmd.action {
            EnforceAction::Block => {
                if let Err(e) = self.commit_block_state(&cmd, now_ns) {
                    // F-013: the WAL record is already durable; a Storage
                    // refusal here is the preflight-vs-commit race (a
                    // concurrent detection insert consumed the remaining
                    // budget between the coarse check and the commit). Report
                    // committed-but-not-applied like the CRDT arms above —
                    // reconcile/replay owns projection repair — instead of
                    // telling the caller the durable command had no effect.
                    if Self::post_durable_storage_error(&e) {
                        // F-013 (review): the repair path must be observable
                        // from the daemon log, not only from the IPC response.
                        tracing::warn!(
                            ip = %cmd.ip,
                            decision_id = %cmd.decision_id,
                            wal_lsn = ?wal_lsn,
                            error = %e,
                            "block committed to WAL but store projection failed; reconcile/replay will repair"
                        );
                        // F-013 (review): queue the command so the tick loop
                        // retries the Store projection instead of waiting for
                        // a restart replay. The ORIGINAL expiry is captured now
                        // so a late repair cannot extend the block's TTL.
                        const PENDING_PROJECTION_CAP: usize = 4096;
                        if self.pending_block_projection.len() < PENDING_PROJECTION_CAP {
                            let deadline = if cmd.ttl_seconds > 0 {
                                Some(Instant::now() + Duration::from_secs(cmd.ttl_seconds))
                            } else {
                                None
                            };
                            self.pending_block_projection.push(PendingBlockProjection {
                                cmd: cmd.clone(),
                                deadline,
                            });
                        } else {
                            // Observable overflow: the block is WAL-durable but
                            // has NO live repair until restart replay.
                            tracing::error!(
                                ip = %cmd.ip,
                                decision_id = %cmd.decision_id,
                                cap = PENDING_PROJECTION_CAP,
                                "pending block-projection queue FULL; this durable block has no live repair until WAL replay"
                            );
                        }
                        let result = EnforceResult {
                            decision_id: cmd.decision_id,
                            committed: true,
                            applied: false,
                            wal_lsn,
                            xdp_applied: false,
                            error: Some(format!(
                                "store projection failed after durable WAL append: {e}"
                            )),
                        };
                        self.remember_result(&result);
                        return Ok(result);
                    }
                    return Err(e);
                }

                drop(_ckpt_guard);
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
                // CONC-005: audit history for blocks applied through enforcement
                // (mesh recovery or local command), not just at the decision site.
                self.metrics
                    .record_block_ip(&cmd.ip, cmd.reason.as_str(), "enforcement");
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
                // F-013 (review): an explicit-IP operator unblock must not be
                // resurrected by a queued projection retry for the same IP.
                // A CIDR unblock is a DIFFERENT detention domain and must not
                // cancel an explicit-IP repair that merely shares cmd.ip.
                if cmd.cidr.is_none() {
                    self.pending_block_projection.retain(|p| p.cmd.ip != cmd.ip);
                }
                // Domain split: a CIDR unblock is a prefix release and MUST NOT
                // clear IpRecord/blocked_ips/drops/IP-TTL/mesh state for
                // cmd.ip. Only the explicit-IP path touches IP state.
                // Mesh deltas are collected under the barrier (CRDT mutation is
                // store-side); gossip IO happens after drop so the std mutex
                // never lives across .await (P0-A: run() future must be Send).
                #[cfg(feature = "mesh")]
                let mut pending_unban_deltas = Vec::new();
                if let Some(network) = cmd.cidr {
                    self.cidr_expirations.remove(&network);
                    if let Some(shared) = &self.checkpoint_shared {
                        shared.remove_cidr_expiration(&network);
                    }
                    self.store.remove_active_cidr(&network);
                } else {
                    self.store.unblock_ip(&cmd.ip);
                    self.blocked_ips.remove(&cmd.ip);
                    self.drops_by_blocked.remove(&cmd.ip);
                    // Ponytail: mesh CRDT unbans — publish so dashboard reflects
                    // live unblock activity. A CIDR unblock is NOT an IP unban.
                    #[cfg(feature = "mesh")]
                    {
                        if self.mesh_blocklist.is_some() {
                            // F-022: automatic TTL expiry is not an operator
                            // override; suppressing future mesh blocks for
                            // that IP for the process lifetime was wrong.
                            if cmd.source != "mesh" && cmd.source != "ttl" {
                                // A local/operator unblock originates its own
                                // tombstone and publishes it to the peers.
                                // (already journaled and merged under the barrier).
                                pending_unban_deltas = std::mem::take(&mut local_unblock_deltas);
                            }
                            // An incoming mesh tombstone was already merged with
                            // its origin dot and must not be re-originated here.
                            self.metrics.inc_mesh_record_unban();
                        }
                        // AUD-034: only a genuine operator override may create
                        // suppression. TTL expiry is an automatic lifecycle
                        // transition, not an operator unblock, and must not
                        // suppress future legitimate mesh blocks for this IP.
                        if cmd.source != "mesh" && cmd.source != "ttl" {
                            // MEM-04: bound the suppression set (FIFO eviction
                            // past the cap — see MAX_OPERATOR_SUPPRESSIONS).
                            if self.mesh_operator_suppressions.len()
                                >= crate::MAX_OPERATOR_SUPPRESSIONS
                                && !self.mesh_operator_suppressions.contains(&cmd.ip)
                            {
                                // HashSet has no order; evict one arbitrary entry.
                                // ponytail: arbitrary eviction is fine here — the
                                // set is a flood shield, not an ordered journal.
                                if let Some(victim) =
                                    self.mesh_operator_suppressions.iter().next().copied()
                                {
                                    self.mesh_operator_suppressions.remove(&victim);
                                }
                            }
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
                .map(|()| self.xdp.kernel_projection_available())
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

impl EnforcementService {
    /// F-013 (review): tick-loop retry of Store projection for blocks whose
    /// WAL record is already durable. On success the XDP projection is marked
    /// stale so the regular reconcile re-arms the kernel map from the Store.
    pub(crate) fn retry_pending_block_projection(&mut self) {
        if self.pending_block_projection.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_block_projection);
        let now_ns = ramshield_types::unix_now_ns();
        let now = Instant::now();
        for mut item in pending {
            // F-013 (review): preserve the ORIGINAL deadline. A repair never
            // extends a block's TTL, and an already-expired block is not
            // resurrected into the Store/XDP.
            if let Some(deadline) = item.deadline {
                if deadline <= now {
                    continue;
                }
                item.cmd.ttl_seconds = deadline.saturating_duration_since(now).as_secs().max(1);
            }
            match self.commit_block_state(&item.cmd, now_ns) {
                Ok(()) => {
                    tracing::warn!(
                        ip = %item.cmd.ip,
                        decision_id = %item.cmd.decision_id,
                        remaining_ttl_secs = item.cmd.ttl_seconds,
                        "queued block projection repaired; XDP reconcile will re-arm"
                    );
                    self.metrics.mark_xdp_projection_stale();
                }
                Err(_) => self.pending_block_projection.push(item),
            }
        }
    }
}

#[cfg(test)]
mod f013_durability_tests {
    use super::{EnforcementError, EnforcementService};

    /// F-013: post-durable storage errors (capacity admission race) are
    /// reported committed-not-applied; pre-durable validation errors still
    /// fail the command. Ungated so the DEFAULT build compiles and runs it.
    #[test]
    fn post_durable_storage_error_classifies_storage_only() {
        assert!(EnforcementService::post_durable_storage_error(
            &EnforcementError::Storage("capacity".into())
        ));
        assert!(!EnforcementService::post_durable_storage_error(
            &EnforcementError::InvalidCommand("bad".into())
        ));
    }
}

#[cfg(all(test, feature = "xdp"))]
mod rsq01_projection_tests {
    use super::ip_projection_evicted;

    /// RSQ-01 regression: the LRU-eviction staleness gate keys on the IP map's
    /// own ceiling and never fires for CIDR installs — not on the CIDR trie size,
    /// and not for a CIDR block that merely succeeded.
    #[test]
    fn ip_gate_uses_ip_capacity_and_skips_cidr() {
        let cap = crate::xdp::blocklist_capacity();
        assert!(cap > 0, "capacity must be a positive ceiling");
        assert!(
            ip_projection_evicted(false, cap),
            "IP at capacity: LRU evicts"
        );
        assert!(
            !ip_projection_evicted(false, cap.saturating_sub(1)),
            "IP below capacity: no eviction"
        );
        assert!(
            ip_projection_evicted(false, cap.saturating_add(1)),
            "IP above capacity: still evicts"
        );
        assert!(
            !ip_projection_evicted(true, cap),
            "CIDR never enters the IP mirror"
        );
        assert!(
            !ip_projection_evicted(true, cap + 1),
            "CIDR over IP cap is irrelevant"
        );
    }
}
