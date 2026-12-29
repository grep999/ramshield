use super::*;

/// A snapshot is usable only when its embedded boundary equals the manifest
/// boundary. WAL replay starts after the manifest LSN, so a mismatch would
/// silently skip (or double-apply) the gap.
fn snapshot_lsn_matches(snap: &super::checkpoint::CheckpointSnapshot, manifest_lsn: u64) -> bool {
    snap.lsn == manifest_lsn
}

/// Oldest WAL LSN required for a complete history. With a snapshot the tail
/// starts after it; without one, replay needs the full history from LSN 1.
/// A-001-R1: only a failed rollback is fatal for snapshot restore; an
/// ordinary snapshot rejection is safe to fall back from (rollback restored
/// the Store to baseline).
fn fatal_snapshot_restore_error(e: &ramshield_types::RsError) -> Option<String> {
    match e {
        ramshield_types::RsError::SnapshotRollbackFailed { original, rollback } => Some(format!(
            "snapshot restore rollback failed (original={original}, rollback={rollback}) — refusing to start on a partially restored Store"
        )),
        _ => None,
    }
}

fn required_wal_oldest(snapshot_used: bool, snap_lsn: u64) -> u64 {
    if snapshot_used {
        snap_lsn.saturating_add(1)
    } else {
        1
    }
}

/// Capability preflight for the XDP path.
///
/// BPF map creation fails with EPERM (surfaced by aya as "failed to create
/// map") when the process lacks CAP_BPF/CAP_NET_ADMIN. File capabilities live
/// on the inode, so every `cargo build` silently drops them — the failure then
/// looks like a map bug. Read CapEff and hand back the exact setcap command.
#[cfg(feature = "xdp")]
fn xdp_capability_hint() -> String {
    const CAP_NET_ADMIN: u64 = 12;
    const CAP_PERFMON: u64 = 38;
    const CAP_BPF: u64 = 39;
    let needed = [
        ("cap_net_admin", CAP_NET_ADMIN),
        ("cap_perfmon", CAP_PERFMON),
        ("cap_bpf", CAP_BPF),
    ];
    let eff = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("CapEff:"))
                .and_then(|l| u64::from_str_radix(l.split_whitespace().nth(1)?, 16).ok())
        })
        .unwrap_or(0);
    let missing: Vec<&str> = needed
        .iter()
        .filter(|(_, bit)| eff & (1u64 << bit) == 0)
        .map(|(name, _)| *name)
        .collect();
    if missing.is_empty() {
        return "capabilities present; check kernel BPF limits".to_string();
    }
    format!(
        "missing {} — re-apply after every build: sudo setcap 'cap_net_admin,cap_perfmon,cap_bpf+eip' target/release/ramshield",
        missing.join(",")
    )
}

/// F-24 (chat gate 595deaf2): the replay error is a TYPED `RsError` boxed
/// inside the `io::Error` — recovery callers match `CorruptWal` via
/// `err.get_ref().downcast_ref::<RsError>()`. NEVER re-stringify this error
/// (`to_string()`/`format!` here re-flattens the boundary and the type is
/// lost). Load-bearing comment: the fix is half comment, half map_err.
#[cfg(feature = "mesh")]
fn restore_mesh_crdt_from_wal(
    mesh: &AworsetBlocklist,
    wal: &Wal,
    min_lsn: u64,
) -> std::io::Result<()> {
    use ramshield_mesh::aworset::{ClusterBlockDelta, ClusterDot, ClusterUnblockDelta};
    use ramshield_storage::wal::{MeshMutationAction, MeshMutationEvent, WalEntry};

    let replay = match min_lsn {
        0 => wal.replay(),
        n => wal.replay_from(n),
    };
    let entries = replay
        // F-24: keep the typed RsError inside io::Error (Error::other boxes the
        // source) so recovery callers can downcast_ref::<RsError>() and match
        // CorruptWal — stringifying here erased the type boundary.
        .map_err(std::io::Error::other)?;
    let mut restored = 0usize;
    for entry in entries {
        // AUD-013: expand both mesh record shapes to one event per dot. A local
        // unblock is journaled as MeshUnblockBatch (one atomic durability unit,
        // F-02); ignoring it left the CRDT block dot alive after restart while
        // the Store was already unblocked, so anti-entropy resurrected the block.
        let events: Vec<MeshMutationEvent> = match entry {
            WalEntry::MeshMutation {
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
            } => vec![MeshMutationEvent {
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
            }],
            WalEntry::MeshUnblockBatch {
                schema_version,
                ip,
                dots,
                ..
            } => dots
                .into_iter()
                .map(|dot| MeshMutationEvent {
                    schema_version,
                    origin_node_id: dot.node_id,
                    origin_incarnation: dot.incarnation,
                    origin_counter: dot.counter,
                    ip: ip.clone(),
                    action: MeshMutationAction::Unblock,
                    created_at_ms: 0,
                    expires_at_ms: None,
                    tier: 0,
                    removed_by: dot.removed_by,
                    signature: dot.attestation,
                })
                .collect(),
            _ => continue,
        };
        for event in events {
            let MeshMutationEvent {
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
            } = event;
            if schema_version != 1 || origin_node_id == 0 || origin_counter == 0 {
                return Err(std::io::Error::other(format!(
                    "unsupported mesh WAL event: schema={schema_version}, node={origin_node_id}, counter={origin_counter}"
                )));
            }
            let ip: std::net::IpAddr = ip.parse().map_err(|error| {
                std::io::Error::other(format!("invalid IP in mesh WAL event: {error}"))
            })?;
            if ip.is_unspecified() {
                return Err(std::io::Error::other("unspecified IP in mesh WAL event"));
            }
            let incarnation = uuid::Uuid::parse_str(&origin_incarnation).map_err(|error| {
                std::io::Error::other(format!(
                    "invalid origin incarnation in mesh WAL event: {error}"
                ))
            })?;
            if incarnation.is_nil() {
                return Err(std::io::Error::other(
                    "nil origin incarnation in mesh WAL event",
                ));
            }
            let dot = ClusterDot {
                node_id: origin_node_id,
                incarnation,
                counter: origin_counter,
            };
            // A-002: a durable record the CRDT rejects must NOT be silently
            // dropped (Store replay would keep it) nor silenced. Live
            // enforcement reserves capacity before journaling, so a rejection
            // here means a pre-fix/inconsistent WAL: fail startup visibly.
            // Already-present (duplicate replay) and no-change (superseded by
            // a newer dot/tombstone) are valid recovery states, not failures.
            let rejected = match action {
                MeshMutationAction::Block => mesh
                    .merge_delta(&ClusterBlockDelta {
                        ip,
                        dot,
                        created_at_ms,
                        expires_at_ms: expires_at_ms.unwrap_or(u64::MAX),
                        tier,
                        attestation: signature,
                    })
                    .is_rejected(),
                MeshMutationAction::Unblock => !mesh.merge_unblock_delta(&ClusterUnblockDelta {
                    ip,
                    dot,
                    removed_by,
                    attestation: signature,
                }),
            };
            if rejected {
                return Err(std::io::Error::other(format!(
                    "A-002: mesh WAL record for {ip} at counter {} was rejected by the CRDT \
                     (recovery capacity/conflict); refusing to start with durable/CRDT divergence",
                    dot.counter
                )));
            }
            restored += 1;
        }
    }
    tracing::info!(
        restored,
        "mesh CRDT state reconstructed from WAL origin dots"
    );
    Ok(())
}

pub(crate) async fn boot_pipeline(engine: Arc<Engine>) -> std::io::Result<()> {
    // FIX: use engine.config directly for live hot-reload — not a separate ArcSwap.
    // The old code did cfg_snapshot.clone().into_handle() which created a parallel
    // ArcSwap that never saw updates from api_set_config.
    let cfg_handle = engine.config.clone();

    // F-55/D-01 (infra audit 2026-12-14): detection must never block the
    // host's own addresses. Enumerate local interface addresses (exact
    // /32|/128 only — no subnets, so a protected entry can never mask an
    // attacker range) and merge them into the live handle before any
    // pipeline component reads it. Operator-configured entries are kept.
    // ponytail: a later hot-reload (api_set_config) replaces this list with
    // the operator's; the interface merge re-runs at next boot.
    // N2: enumerate once; rcu closure reuses the binding (rcu may re-run on
    // contention, hence the clone inside).
    let iface_ips = local_interface_ips();
    cfg_handle.rcu(|c| {
        let mut cfg = Config::clone(c);
        for ip in &iface_ips {
            if !cfg.engine.protected_ips.contains(ip) {
                cfg.engine.protected_ips.push(*ip);
            }
        }
        Arc::new(cfg)
    });
    // D-1 (round 4): pin the interface addresses as an immutable floor so a
    // later api_set_config hot-reload (which replaces engine.protected_ips
    // wholesale) cannot reopen the self-block hole. set_protected_floor
    // ignores an empty enumeration so a getifaddrs failure cannot seal an
    // empty floor (A1).
    ramshield_detection::set_protected_floor(iface_ips);

    // These are immutable once the pipeline starts; changing them requires restart.
    let cfg_arc = engine.config.load(); // Arc<Config>
    let cfg_snapshot = cfg_arc.as_ref().clone(); // owned Config clone

    #[cfg(feature = "mesh")]
    if cfg_snapshot.mesh.enabled && !cfg_snapshot.wal.enabled {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "mesh.enabled=true requires wal.enabled=true for durable replication acknowledgements",
        ));
    }

    // Use engine's shared store and metrics (shared with dashboard)
    let store = engine.store.clone();
    let metrics = engine.metrics.clone();

    // Take the enforcement receiver ONCE
    let enforcement_rx = engine
        .enforcement_rx
        .lock()
        .map_err(|_| std::io::Error::other("enforcement receiver lock poisoned"))?
        .take()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "enforcement service already started",
            )
        })?;
    // The service follows the engine shutdown flag through a dedicated watcher.
    let enforcement_shutdown = Arc::new(AtomicBool::new(false));
    // Dataplane: real aya XDP when [xdp].enabled, else in-band-only stub.
    // When attach fails and allow_inband_fallback is false the pipeline fails
    // hard (operators must fix XDP or set allow_inband_fallback=true).
    let hard_xdp = cfg_snapshot.xdp.enabled && !cfg_snapshot.xdp.allow_inband_fallback;
    let xdp_box: Box<dyn XdpApplier> = if cfg_snapshot.xdp.enabled {
        #[cfg(feature = "xdp")]
        {
            let mut applier = crate::enforcement::xdp::AyaXdpApplier::new(
                &cfg_snapshot.xdp.interface,
                &cfg_snapshot.xdp.mode,
            );
            match applier.load_and_attach() {
                Ok(()) => {
                    if cfg_snapshot.autonomous.enabled
                        && let Err(e) = crate::engine::rss::rebalance(
                            &cfg_snapshot.xdp.interface,
                            cfg_snapshot.xdp.require_rss_rebalance,
                        )
                    {
                        if hard_xdp {
                            return Err(std::io::Error::other(format!(
                                "RSS rebalance required but unavailable: {e}"
                            )));
                        }
                        tracing::warn!(error = %e, "RSS rebalance unavailable");
                    }
                    if let Err(e) =
                        applier.configure_trusted_overlay(&cfg_snapshot.xdp.trusted_overlay_cidrs)
                    {
                        tracing::error!(error = %e, "failed to configure trusted overlay source prefixes");
                        if hard_xdp {
                            return Err(std::io::Error::other(format!(
                                "trusted overlay configuration failed: {e}"
                            )));
                        }
                    }
                    // AUTONOMOUS_CONFIG is compiled into the shipped program
                    // (all-zero = disabled), so this write only runs when the
                    // guard is enabled. A missing map here is a build/version
                    // mismatch and should fail as configured.
                    if cfg_snapshot.autonomous.enabled
                        && let Err(e) = applier.configure_autonomous(
                            cfg_snapshot.autonomous.enabled,
                            cfg_snapshot.autonomous.syn_pps_per_cpu,
                            cfg_snapshot.autonomous.udp_pps_per_cpu,
                            cfg_snapshot.autonomous.packet_pps_per_cpu,
                            cfg_snapshot.autonomous.window_ms,
                        )
                    {
                        tracing::error!(error = %e, "failed to configure autonomous XDP guard");
                        // ponytail: collapse-safe — error logged whenever configure() fails;
                        // return only when hard_xdp=true (fail-open). #[allow(clippy::collapsible_if)]
                        if hard_xdp {
                            return Err(std::io::Error::other(format!(
                                "autonomous XDP configuration failed: {e}"
                            )));
                        }
                    }
                    tracing::info!(iface = %cfg_snapshot.xdp.interface, mode = %cfg_snapshot.xdp.mode, autonomous = cfg_snapshot.autonomous.enabled, "XDP dataplane active");
                    engine.xdp_active.store(true, Ordering::Release);
                    metrics.set_xdp_projection_active(true);
                    Box::new(applier)
                }
                Err(e) => {
                    // A rebuild replaces the binary inode and drops its file
                    // capabilities, which the kernel reports as an opaque map
                    // creation failure. Name the real cause instead.
                    tracing::error!(
                        iface = %cfg_snapshot.xdp.interface,
                        mode = %cfg_snapshot.xdp.mode,
                        error = %e,
                        remediation = %xdp_capability_hint(),
                        "XDP load/attach failed — falling back to in-band enforcement"
                    );
                    metrics.set_xdp_projection_active(false);
                    if hard_xdp {
                        return Err(std::io::Error::other(
                            "XDP configured and allow_inband_fallback=false — attach failed",
                        ));
                    }
                    Box::new(StubXdpApplier::<false>)
                }
            }
        }
        #[cfg(not(feature = "xdp"))]
        {
            tracing::error!("[xdp].enabled=true but binary built without 'xdp' feature");
            if hard_xdp {
                return Err(std::io::Error::other(
                    "XDP configured and allow_inband_fallback=false — binary has no xdp feature",
                ));
            }
            Box::new(StubXdpApplier::<false>)
        }
    } else {
        Box::new(StubXdpApplier::<false>)
    };
    #[cfg(feature = "mesh")]
    let mesh_blocklist = if cfg_snapshot.mesh.enabled {
        let list = AworsetBlocklist::new(cfg_snapshot.mesh.node_id);
        // F-023: author attestations are signed with the same Ed25519 identity
        // the transport uses (64 hex chars = 32-byte seed).
        let seed: [u8; 32] = hex::decode(cfg_snapshot.mesh.auth_key.trim())
            .ok()
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "mesh.auth_key must be 64 hex chars (Ed25519 seed) when mesh is enabled",
                )
            })?;
        list.set_signing_seed(seed);
        Some(Arc::new(list))
    } else {
        None
    };
    #[cfg(feature = "mesh")]
    let mesh_handle = if cfg_snapshot.mesh.enabled {
        let listen = cfg_snapshot.mesh.listen_addr.parse().map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid mesh.listen_addr: {e}"),
            )
        })?;
        let local_key = hex::decode(cfg_snapshot.mesh.auth_key.trim()).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "invalid mesh.auth_key: {e} (must be 64 hex chars: Ed25519 private signing key; legacy shared HMAC keys are no longer accepted)"
                ),
            )
        })?;
        let mut peers = Vec::with_capacity(cfg_snapshot.mesh.peers.len());
        for (index, peer_address) in cfg_snapshot.mesh.peers.iter().enumerate() {
            let address = peer_address.parse().map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid mesh peer {peer_address}: {e}"),
                )
            })?;
            let peer_node_id = *cfg_snapshot.mesh.peer_node_ids.get(index).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "mesh peer node ID missing",
                )
            })?;
            let peer_key_hex = cfg_snapshot.mesh.peer_auth_keys.get(index).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "mesh peer key missing")
            })?;
            let peer_key = hex::decode(peer_key_hex.trim()).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid mesh peer key at index {index}: {e}"),
                )
            })?;
            peers.push(ramshield_mesh::transport::MeshPeer::new(
                peer_node_id,
                address,
                peer_key,
            ));
        }
        let blocklist = mesh_blocklist
            .as_ref()
            .cloned()
            .ok_or_else(|| std::io::Error::other("mesh enabled without a blocklist"))?;
        Some(
            MeshHandle::bind_persistent(
                cfg_snapshot.mesh.node_id,
                blocklist,
                listen,
                peers,
                local_key,
                Some(std::path::PathBuf::from(&cfg_snapshot.wal.dir).join("mesh_seq_state.json")),
            )
            .await
            .map_err(|e| std::io::Error::other(format!("mesh bind failed: {e}")))?,
        )
    } else {
        None
    };
    #[cfg(not(feature = "mesh"))]
    if cfg_snapshot.mesh.enabled {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "mesh.enabled=true but this binary was built without the mesh feature",
        ));
    }

    let mut enforcement = EnforcementService::new(
        store.clone(),
        metrics.clone(),
        xdp_box,
        enforcement_shutdown.clone(),
    )
    .with_protected_ips(cfg_snapshot.engine.protected_ips.clone());
    #[cfg(feature = "mesh")]
    if let Some(mesh) = mesh_blocklist.clone() {
        enforcement = enforcement.with_mesh_blocklist(mesh);
    }
    #[cfg(feature = "mesh")]
    if let Some(handle) = mesh_handle {
        enforcement = enforcement.with_mesh_handle(handle);
    }
    // Checkpoint coordination: barrier + deadline mirror shared with the
    // periodic checkpoint loop (PATCH 7/8: build_snapshot consumes real state).
    let checkpoint_shared = Arc::new(CheckpointShared::new());
    enforcement = enforcement.with_checkpoint_shared(checkpoint_shared.clone());
    // B-7: enforcement tick period from config.
    enforcement = enforcement.with_tick_ms(cfg_snapshot.engine.enforcement_tick_ms);
    // Lift WAL handle into pipeline scope for checkpoint loop.
    let mut pipeline_wal: Option<Arc<Wal>> = None;
    // Snapshot-derived CIDR/expiration seeds (None = no snapshot used).
    let mut snapshot_seed: Option<SnapshotRestore> = None;
    #[cfg(feature = "mesh")]
    let mut mesh_snapshot_seed: Option<ramshield_mesh::aworset::AworsetSnapshot> = None;
    // Crash-durable block state: open WAL, load snapshot if exists, replay tail.
    if cfg_snapshot.wal.enabled {
        let hard_wal = !cfg_snapshot.wal.allow_volatile_fallback || cfg_snapshot.mesh.enabled;
        match Wal::open(
            &cfg_snapshot.wal.dir,
            cfg_snapshot.wal.compress,
            cfg_snapshot.wal.durability,
            cfg_snapshot.wal.seg_max_bytes,
            cfg_snapshot.wal.retention_max_bytes,
        ) {
            Ok(wal) => {
                let wal = Arc::new(wal);

                // Load checkpoint snapshot if available.
                // snapshot_lsn is the WAL boundary the snapshot captures
                // (all entries <= snapshot_lsn are reflected). ckpt_lsn is
                // the Checkpoint record's own LSN (used for retention).
                let snap_lsn = wal.snapshot_lsn();
                let _ckpt_lsn = wal.ckpt_lsn();
                let snapshot_used = if snap_lsn > 0 {
                    let snap_path = snapshot_path(&cfg_snapshot.wal.dir, snap_lsn);
                    match load_snapshot(&snap_path) {
                        Ok(Some(snap)) if !snapshot_lsn_matches(&snap, snap_lsn) => {
                            tracing::warn!(
                                "snapshot LSN {} does not match manifest snap_lsn={} — full WAL replay",
                                snap.lsn,
                                snap_lsn
                            );
                            false
                        }
                        Ok(Some(snap)) => {
                            info!(
                                "Checkpoint snapshot found (snap_lsn={}) — replaying tail only",
                                snap_lsn
                            );
                            match restore_from_snapshot(&store, &snap) {
                                Ok(restored) => {
                                    snapshot_seed = Some(restored);
                                    #[cfg(feature = "mesh")]
                                    if let Some(mesh_state) = snap.mesh_state.as_ref() {
                                        mesh_state.validate().map_err(|error| {
                                            std::io::Error::other(format!(
                                                "invalid mesh checkpoint state: {error}"
                                            ))
                                        })?;
                                        if let Some(mesh) = mesh_blocklist.as_ref() {
                                            mesh.restore_snapshot(mesh_state);
                                        }
                                        mesh_snapshot_seed = Some(mesh_state.clone());
                                    }
                                    true
                                }
                                Err(e) => {
                                    if let Some(message) = fatal_snapshot_restore_error(&e) {
                                        // A-001-R1: the failed restore could not
                                        // undo its own writes; the Store is NOT
                                        // at baseline. Never replay the WAL on
                                        // top of it.
                                        return Err(std::io::Error::other(message));
                                    }
                                    snapshot_seed = None;
                                    false
                                }
                            }
                        }
                        _ => {
                            tracing::warn!(
                                "MANIFEST snap_lsn={} but snapshot missing or unreadable — full WAL replay",
                                snap_lsn
                            );
                            false
                        }
                    }
                } else {
                    false
                };

                // Fail closed when the checkpoint image is unusable AND the WAL
                // history it replaced has been pruned. Falling back to a "full"
                // replay in that state silently drops every block that existed
                // before the checkpoint (they become unblocked after restart).
                // History is intact only when the oldest retained LSN is <= 1.
                if !snapshot_used && snap_lsn > 0 {
                    let oldest = wal.oldest_lsn();
                    let history_pruned = match oldest {
                        Some(lsn) => lsn > 1,
                        None => true,
                    };
                    if history_pruned {
                        if hard_wal {
                            return Err(std::io::Error::other(format!(
                                "checkpoint snapshot (snapshot_lsn={snap_lsn}) is unusable and WAL history is pruned (oldest_lsn={oldest:?}) — refusing to start with incomplete enforcement state"
                            )));
                        }
                        tracing::error!(
                            snapshot_lsn = snap_lsn,
                            oldest_lsn = ?oldest,
                            "checkpoint snapshot unusable and WAL history pruned; blocks that existed before the checkpoint are NOT restored (allow_volatile_fallback=true)"
                        );
                    }
                }

                // Older checkpoints lack mesh provenance. If retention has
                // removed history and no CRDT seed exists, fail closed rather
                // than start with an incomplete anti-entropy state.
                #[cfg(feature = "mesh")]
                if mesh_blocklist.is_some() && mesh_snapshot_seed.is_none() {
                    let oldest = wal.oldest_lsn();
                    let mesh_history_pruned = match oldest {
                        Some(lsn) => lsn > 1,
                        None => snap_lsn > 0,
                    };
                    if mesh_history_pruned && hard_wal {
                        return Err(std::io::Error::other(format!(
                            "mesh WAL history pruned (oldest_lsn={oldest:?}, snapshot_lsn={snap_lsn}) and checkpoint lacks CRDT provenance"
                        )));
                    }
                    if mesh_history_pruned {
                        tracing::warn!(
                            oldest_lsn = ?oldest,
                            "mesh WAL history was pruned without a CRDT checkpoint seed; recovery may be incomplete"
                        );
                    }
                }
                #[cfg(feature = "mesh")]
                if let Some(mesh) = mesh_blocklist.as_ref() {
                    let mesh_min_lsn = if mesh_snapshot_seed.is_some() {
                        snap_lsn
                    } else {
                        0
                    };
                    restore_mesh_crdt_from_wal(mesh, &wal, mesh_min_lsn)?;
                }

                // Hard-WAL invariant (PATCH 9): snapshot present but the WAL
                // history it relies on has been pruned → recovery would start
                // from a hole. Fail closed under allow_volatile_fallback=false.
                // Missing snapshot is worse: full replay needs history from 1.
                let required_oldest = required_wal_oldest(snapshot_used, snap_lsn);
                if hard_wal
                    && snap_lsn > 0
                    && let Some(oldest) = wal.oldest_lsn()
                    && oldest > required_oldest
                {
                    return Err(std::io::Error::other(format!(
                        "WAL history pruned past recovery boundary (snapshot_lsn={snap_lsn}, snapshot_used={snapshot_used}, oldest_lsn={oldest}, required_oldest={required_oldest}) — cannot reconstruct state (allow_volatile_fallback=false)"
                    )));
                }
                // Seed-fold (PATCH 9): the tail fold STARTS from snapshot
                // block state, so snapshot IPs untouched by the tail remain
                // blocked, and a tail UnblockIp correctly removes them.
                // Pre-cleanup of snapshot IPs is implicit: restore_from_snapshot
                // records are overwritten by the fold result below.
                let mut replay_seed: std::collections::HashMap<
                    std::net::IpAddr,
                    (String, u64, u64),
                > = std::collections::HashMap::new();
                if let Some(seed) = snapshot_seed.as_ref() {
                    // Seed from the exact snapshot record. Do not replace the
                    // historical reason/since timestamp, and do not reconstruct
                    // an absolute deadline from a rounded remaining TTL.
                    for (ip, reason, since_ns, expires_at_ns) in seed.ip_states.iter() {
                        replay_seed
                            .insert(*ip, (reason.clone(), *since_ns, expires_at_ns.unwrap_or(0)));
                    }
                }

                let min_lsn = if snapshot_used { snap_lsn } else { 0u64 };

                let replay_result = {
                    #[cfg(feature = "mesh")]
                    {
                        if cfg_snapshot.mesh.enabled || mesh_snapshot_seed.is_some() {
                            ramshield_enforcement::replay_wal_into_store_seeded_with_mesh_protected(
                                &store,
                                &wal,
                                min_lsn,
                                replay_seed,
                                mesh_snapshot_seed.as_ref(),
                                &cfg_snapshot.engine.protected_ips,
                            )
                        } else {
                            replay_wal_into_store_seeded_protected(
                                &store,
                                &wal,
                                min_lsn,
                                replay_seed,
                                &cfg_snapshot.engine.protected_ips,
                            )
                        }
                    }
                    #[cfg(not(feature = "mesh"))]
                    {
                        replay_wal_into_store_seeded_protected(
                            &store,
                            &wal,
                            min_lsn,
                            replay_seed,
                            &cfg_snapshot.engine.protected_ips,
                        )
                    }
                };
                let restored_ttls = match replay_result {
                    Ok(r) => {
                        info!(
                            "WAL replay: restored {} IP blocks (min_lsn={})",
                            r.len(),
                            min_lsn
                        );
                        r
                    }
                    Err(e) => {
                        tracing::error!("WAL replay: {}", e);
                        if hard_wal {
                            return Err(std::io::Error::other(format!(
                                "WAL replay failed (allow_volatile_fallback=false): {e}"
                            )));
                        }
                        vec![]
                    }
                };
                #[cfg(feature = "mesh")]
                enforcement.refresh_mesh_applied_ips();

                // CIDR recovery is seeded from the snapshot exactly like IP
                // recovery. This is required for the invariant:
                // full WAL replay == snapshot + WAL tail replay. In particular,
                // a tail UnblockCidr must remove a CIDR that existed in the
                // checkpoint image.
                let cidr_seed = snapshot_seed
                    .as_ref()
                    .map(|seed| {
                        seed.cidr_states
                            .iter()
                            .copied()
                            .collect::<std::collections::HashMap<_, _>>()
                    })
                    .unwrap_or_default();
                let (restored_cidrs, final_cidrs) = match replay_wal_cidrs_seeded(
                    &wal,
                    min_lsn,
                    cidr_seed,
                    &cfg_snapshot.engine.protected_ips,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!("WAL CIDR replay: {}", e);
                        if hard_wal {
                            return Err(std::io::Error::other(format!(
                                "WAL CIDR replay failed (allow_volatile_fallback=false): {e}"
                            )));
                        }
                        (vec![], std::collections::HashSet::new())
                    }
                };
                if snapshot_used {
                    let snapshot_cidrs = snapshot_seed
                        .as_ref()
                        .map(|s| {
                            s.cidr_states
                                .iter()
                                .map(|(n, _)| *n)
                                .collect::<std::collections::HashSet<_>>()
                        })
                        .unwrap_or_default();
                    for network in snapshot_cidrs.difference(&final_cidrs) {
                        enforcement.remove_restored_cidr(*network);
                    }
                }
                if !restored_cidrs.is_empty() {
                    info!("WAL replay: restored {} CIDR blocks", restored_cidrs.len());
                }
                enforcement = enforcement.with_wal(Arc::clone(&wal));
                // Re-arm TTL ring and CIDR index with restored state.
                // PATCH 5: independent domains — a snapshot with 0 temporary
                // IPs + 3 CIDRs must still restore CIDRs (no coupling via one
                // !restored_ttls.is_empty() condition).
                if let Some(seed) = snapshot_seed.take() {
                    // Snapshot path: re-arm from absolute deadlines captured in
                    // the snapshot. remaining_secs = ceil(deadline - now).
                    if !seed.ip_expirations.is_empty() {
                        let now_ns = crate::engine::checkpoint::now_unix_ns();
                        let pairs = seed.ip_expirations.iter().map(|(ip, deadline)| {
                            (*ip, deadline.saturating_sub(now_ns).div_ceil(1_000_000_000))
                        });
                        enforcement.restore_expirations(pairs);
                    }
                    if !seed.cidr_expirations.is_empty() {
                        let now_ns = crate::engine::checkpoint::now_unix_ns();
                        let pairs = seed
                            .cidr_expirations
                            .iter()
                            .filter(|(net, _)| final_cidrs.contains(net))
                            .map(|(net, deadline)| {
                                (
                                    *net,
                                    deadline.saturating_sub(now_ns).div_ceil(1_000_000_000),
                                )
                            });
                        enforcement.restore_cidr_blocks(pairs);
                    }
                }
                if !restored_ttls.is_empty() {
                    enforcement.restore_expirations(restored_ttls);
                }
                if !restored_cidrs.is_empty() {
                    enforcement.restore_cidr_blocks(restored_cidrs);
                }
                pipeline_wal = Some(wal);
            }
            Err(e) => {
                tracing::error!("WAL open failed ({}): {}", cfg_snapshot.wal.dir, e);
                if hard_wal {
                    return Err(std::io::Error::other(format!(
                        "WAL open failed ({}): {e}",
                        cfg_snapshot.wal.dir
                    )));
                }
            }
        }
    }
    let mut shutdown_rx = engine.shutdown_rx();
    // Spawn the enforcement actor and keep the JoinHandle. Do not await run()
    // here — that starved detection, native ingest, SYNPROXY, and IPC.
    // Crash is observed in the main select below (Gotcha C).
    let mut enforcement_handle = tokio::spawn(async move {
        if let Err(e) = enforcement.run(enforcement_rx).await {
            tracing::error!("enforcement actor: {e}");
        }
    });

    let detection = Arc::new(DetectionEngine::try_new(
        store.clone(),
        cfg_handle.clone(),
        engine.enforcement_tx.clone(),
        metrics.clone(),
        engine.shutdown.clone(),
    )?);

    // The forecaster. It was implemented and unit-tested but never
    // constructed by the daemon, so the whole forecasting subsystem -
    // the Holt-Winters forecast, the CUSUM drift detector, the Bayesian
    // hypothesis tracker and the entropy signal - never ran in
    // production (I-034).
    if cfg_snapshot.forecasting.enabled {
        let forecaster = Arc::new(ramshield_forecasting::Forecaster::new(
            store.clone(),
            // ARCH-01: live handle so dashboard config changes reach forecasting.
            cfg_handle.clone(),
            engine.enforcement_tx.clone(),
            metrics.clone(),
        ));
        let shutdown = engine.shutdown.clone();
        tokio::spawn(async move {
            forecaster.run(shutdown).await;
        });
    }
    let event_tx = detection.event_sender();
    if cfg_snapshot.native_ingest.enabled
        && let Err(e) = crate::engine::native::spawn(
            cfg_snapshot.native_ingest.interface.clone(),
            cfg_snapshot.native_ingest.max_events_per_sec,
            cfg_snapshot.xdp.trusted_overlay_cidrs.clone(),
            event_tx.clone(),
            engine.shutdown.clone(),
            metrics.clone(),
        )
    {
        return Err(std::io::Error::other(format!(
            "native ingest start failed: {e}"
        )));
    }
    if cfg_snapshot.synproxy.enabled {
        if let Err(e) =
            crate::engine::synproxy::install(&cfg_snapshot.synproxy, &cfg_snapshot.xdp.interface)
        {
            engine.shutdown.store(true, Ordering::Release);
            return Err(std::io::Error::other(format!("synproxy setup failed: {e}")));
        }
    } else if let Err(e) = crate::engine::synproxy::uninstall() {
        // F-024 + R-003: a table left behind by an ungraceful exit from an
        // earlier (enabled) run must not outlive a config that disables
        // SYNPROXY. An unprivileged daemon (or one without nft) cannot verify
        // the table at all — degrade loudly instead of refusing to boot, or
        // every non-root/dev run with SYNPROXY off dies here. A table that
        // exists but cannot be removed IS fatal.
        // ponytail: stringly-typed error match; give uninstall() a typed
        // error before a second caller needs this distinction.
        let cannot_verify = e.contains("Operation not permitted")
            || e.contains("must be root")
            || e.contains("nft unavailable");
        if cannot_verify {
            tracing::error!(
                error = %e,
                "cannot verify or remove the stale synproxy table; boot continues degraded"
            );
        } else {
            engine.shutdown.store(true, Ordering::Release);
            return Err(std::io::Error::other(format!(
                "synproxy disabled but stale-table cleanup failed: {e}; refusing ready state"
            )));
        }
    }
    let detection_started = detection
        .clone()
        .spawn_workers(cfg_snapshot.engine.worker_threads);
    if !detection_started {
        engine.pipeline_failed.store(true, Ordering::Release);
        engine.shutdown.store(true, Ordering::Release);
        if cfg_snapshot.synproxy.enabled {
            let _ = crate::engine::synproxy::uninstall();
        }
        return Err(std::io::Error::other(
            "detection workers failed to start; refusing ready state",
        ));
    }
    // F-36: use set_detection so the documented capacity-invariant guard
    // actually runs — the direct field assignment bypassed it, making the
    // fail-closed boot check dead code.
    engine.set_detection(detection.clone()).map_err(|e| {
        engine.shutdown.store(true, Ordering::Release);
        std::io::Error::other(format!("detection capacity invariant failed: {e}"))
    })?;

    // F-05: discovery subsystem. Off unless `[discovery].enabled = true` (the
    // default and the production baseline). Fail closed like native ingest:
    // an enabled subsystem that cannot start must abort boot, not vanish.
    match crate::engine::discovery::spawn(
        &cfg_snapshot.discovery,
        metrics.clone(),
        engine.shutdown_rx(),
    ) {
        Ok(Some(tap)) => engine.install_discovery_tap(tap),
        Ok(None) => {}
        Err(e) => {
            engine.shutdown.store(true, Ordering::Release);
            return Err(std::io::Error::other(format!(
                "discovery start failed: {e}"
            )));
        }
    }

    let upstream_cfg = Arc::new(cfg_snapshot.clone());
    let upstream_metrics = metrics.clone();
    let upstream_shutdown = engine.shutdown_rx();
    tokio::spawn(async move {
        crate::engine::upstream::run(upstream_cfg, upstream_metrics, upstream_shutdown).await;
    });

    // BGP RTBH egress speaker (feature `bgp`, config `[bgp]`). Detached; it
    // follows the engine shutdown watch. Off unless bgp.enabled=true.
    #[cfg(feature = "bgp")]
    if cfg_snapshot.bgp.enabled {
        let bgp_store = store.clone();
        let bgp_metrics = metrics.clone();
        let bgp_section = cfg_snapshot.bgp.clone();
        let bgp_shutdown = engine.shutdown_rx();
        // Dropping the JoinHandle detaches the task (it keeps running); the task
        // exits via the shutdown watch.
        drop(crate::engine::bgp::spawn(
            bgp_store,
            bgp_metrics,
            bgp_section,
            bgp_shutdown,
        ));
        tracing::info!(peer = %cfg_snapshot.bgp.peer_ip, "BGP RTBH speaker task started");
    }
    // ARCH-02: fail closed like mesh instead of silently ignoring bgp.enabled
    // when the binary was built without the bgp feature.
    #[cfg(not(feature = "bgp"))]
    if cfg_snapshot.bgp.enabled {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bgp.enabled=true but this binary was built without the bgp feature",
        ));
    }

    // Capture for checkpoint loop before store is moved into server.
    let store_arc = store.clone();
    let cfg_dir = cfg_snapshot.wal.dir;

    let server = match crate::ipc::server::IpcServer::bind(
        cfg_handle.clone(),
        engine.clone(),
        event_tx,
        store,
        engine.enforcement_tx.clone(),
    )
    .await
    {
        Ok(server) => server,
        Err(e) => {
            if cfg_snapshot.synproxy.enabled {
                let _ = crate::engine::synproxy::uninstall();
            }
            engine.shutdown.store(true, Ordering::Release);
            return Err(e);
        }
    };
    // Pipeline is genuinely serving: enforcement, detection, IPC all running.
    // boot_pipeline blocks in select! below until shutdown, so this is the
    // one place readiness can be observed while the daemon is live.
    // CF-08: the enforcement actor runs its initial store→XDP reconcile in its
    // own task (service/run.rs) and boot does not await it, so reporting ready
    // here could say Protected while blocked entries are not yet projected.
    // Wait (bounded) for that first reconcile to succeed; a failing reconcile
    // leaves the stale flag set, so health still surfaces it as Degraded/Failed
    // instead of hanging boot.
    // ponytail: 2s poll; swap for a oneshot from the actor if boot latency matters.
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while metrics.reconcile_last_success_unix.load(Ordering::Acquire) == 0
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    engine.pipeline_ready.store(true, Ordering::Release);
    // Signal startup readiness to main BEFORE blocking on shutdown select!.
    // boot_pipeline only returns when shutdown fires, so we send here.
    {
        let mut startup_tx_guard = engine.startup_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = startup_tx_guard.take() {
            tx.send(Ok(())).ok();
        }
    }

    // Periodic checkpoint loop: snapshot state every CHECKPOINT_INTERVAL.
    #[cfg(feature = "mesh")]
    let mesh_checkpoint_blocklist = mesh_blocklist.clone();
    if let Some(wal) = pipeline_wal {
        let engine = engine.clone();
        std::mem::drop(tokio::spawn(async move {
            let interval = std::time::Duration::from_secs(
                engine.config.load().wal.checkpoint_interval_secs.max(1),
            );
            let mut tick = tokio::time::interval(interval);
            tick.tick().await; // skip immediate first fire (empty snapshot)
            let mut sd = engine.shutdown_rx();
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = sd.changed() => {
                        info!("checkpoint loop: shutdown");
                        break;
                    }
                }
                // The boundary and the complete snapshot image must be
                // captured while holding the same barrier used by enforcement
                // for [WAL append + Store mutation]. Do not move build_snapshot
                // outside this guard: it reads the Store, so capturing only the
                // LSN under the guard is not sufficient.
                let (boundary, snap) = {
                    let _guard = checkpoint_shared.barrier.lock().await;

                    let boundary = wal.begin_checkpoint();
                    let mirror = checkpoint_shared.state();
                    // CIDR deadlines: mirror covers temporaries; permanent
                    // CIDRs (in store.active_cidrs but absent from the mirror)
                    // emit None.
                    let cidrs: Vec<CidrSnapshot> = store_arc
                        .active_cidrs
                        .iter()
                        .map(|e| *e.key())
                        .map(|network| CidrSnapshot {
                            network,
                            expires_at_ns: mirror.cidr_expirations.get(&network).copied(),
                        })
                        .collect();
                    let ckpt_state = CheckpointState {
                        ip_expirations: mirror.ip_expirations.clone(),
                        cidrs,
                    };
                    let snap = {
                        #[cfg(feature = "mesh")]
                        {
                            if let Some(mesh) = mesh_checkpoint_blocklist.as_ref() {
                                build_snapshot_with_mesh(
                                    &store_arc,
                                    &ckpt_state,
                                    boundary.lsn,
                                    mesh.export_snapshot(),
                                )
                            } else {
                                build_snapshot(&store_arc, &ckpt_state, boundary.lsn)
                            }
                        }
                        #[cfg(not(feature = "mesh"))]
                        {
                            build_snapshot(&store_arc, &ckpt_state, boundary.lsn)
                        }
                    };
                    (boundary, snap)
                };

                // Filesystem I/O deliberately happens after the barrier is
                // released. The barrier protects logical consistency, not disk I/O.
                let snap_path = match write_snapshot(&cfg_dir, &snap, boundary.lsn) {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::error!("snapshot write: {}", e);
                        continue;
                    }
                };
                match wal.finish_checkpoint(boundary.lsn) {
                    Ok(new_lsn) => {
                        info!(
                            "checkpoint (lsn={} snap_lsn={}): {}",
                            new_lsn, boundary.lsn, snap_path
                        );
                        // F-005: prune only AFTER the manifest is committed, so
                        // a crash never leaves the loader without its snapshot.
                        match crate::engine::checkpoint::prune_snapshots(&cfg_dir, boundary.lsn) {
                            Ok(n) if n > 0 => info!(removed = n, "pruned obsolete snapshots"),
                            Ok(_) => {}
                            Err(e) => tracing::warn!(error = %e, "snapshot prune failed"),
                        }
                    }
                    Err(e) => tracing::error!("WAL checkpoint: {}", e),
                }
            }
        }));
    }

    // Graceful shutdown: wait for signal, then join tasks.
    // Gotcha C: a detached actor fails silently — select against the
    // enforcement JoinHandle so a crash becomes FATAL, not a hang.
    tokio::select! {
        res = &mut enforcement_handle => {
            tracing::error!(result = ?res, "enforcement actor terminated unexpectedly");
            engine.pipeline_failed.store(true, Ordering::Release);
            return Err(std::io::Error::other("enforcement actor terminated; pipeline FATAL"));
        }
        _ = server.start() => {}
        _ = shutdown_rx.changed() => {
            tracing::info!("pipeline: shutdown signal received, draining...");
            enforcement_shutdown.store(true, Ordering::Release);
            // F-013: the watch branch wins the select and drops the server
            // future before its own drain path runs. Await the drain here so
            // in-flight IPC handlers finish instead of being cut off.
            server.drain_connections().await;
            // F-027: the actor drains its queue and exits; wait for it so
            // process exit cannot abandon accepted commands.
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                &mut enforcement_handle,
            )
            .await;
        }
    }
    // F-013: always drain, including the server.start() branch.
    server.drain_connections().await;
    if cfg_snapshot.synproxy.enabled
        && let Err(e) = crate::engine::synproxy::uninstall()
    {
        tracing::warn!(error = %e, "failed to remove RamShield SYNPROXY ruleset during shutdown");
    }
    Ok(())
}

#[cfg(test)]
mod recovery_boundary_tests {
    use super::{required_wal_oldest, snapshot_lsn_matches};
    use crate::engine::checkpoint::CheckpointSnapshot;

    fn snap(lsn: u64) -> CheckpointSnapshot {
        CheckpointSnapshot {
            lsn,
            ts_ns: 0,
            blocked_ips: Vec::new(),
            active_cidrs: Vec::new(),
            #[cfg(feature = "mesh")]
            mesh_state: None,
        }
    }

    #[test]
    fn snapshot_lsn_must_equal_manifest_boundary() {
        assert!(snapshot_lsn_matches(&snap(1000), 1000));
        assert!(!snapshot_lsn_matches(&snap(500), 1000));
    }

    #[test]
    fn missing_snapshot_requires_full_history() {
        assert_eq!(required_wal_oldest(false, 1000), 1);
        assert_eq!(required_wal_oldest(true, 1000), 1001);
    }

    /// AUD-013: MeshUnblockBatch must restore CRDT tombstone on replay;
    /// else old block dot resurrects after restart (anti-entropy).
    #[cfg(feature = "mesh")]
    #[test]
    fn mesh_unblock_batch_restores_crdt_tombstone() {
        use super::restore_mesh_crdt_from_wal;
        use ramshield_mesh::aworset::AworsetBlocklist;
        use ramshield_storage::wal::{MeshDot, MeshMutationAction, Wal, WalEntry};
        use std::net::IpAddr;
        use std::sync::Arc;

        let dir =
            std::env::temp_dir().join(format!("rs_boot_{}_mesh_unblock_batch", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let wal = Arc::new(
            Wal::open(
                dir.to_str().expect("dir"),
                false,
                ramshield_types::Durability::None,
                64 * 1024 * 1024,
                0,
            )
            .expect("wal"),
        );

        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let inc = "00000000-0000-0000-0000-000000000001".to_string();
        let inc2 = "00000000-0000-0000-0000-000000000002".to_string();

        wal.append(&WalEntry::MeshMutation {
            schema_version: 1,
            origin_node_id: 1,
            origin_incarnation: inc.clone(),
            origin_counter: 1,
            ip: ip.to_string(),
            action: MeshMutationAction::Block,
            created_at_ms: 1000,
            expires_at_ms: None,
            tier: 0,
            removed_by: 0,
            signature: None,
            ts_ns: 1000,
        })
        .expect("append block");
        // Same IP blocked by a second origin: the aworset keeps both dots, so
        // the unblock batch must carry and remove both or one survives.
        wal.append(&WalEntry::MeshMutation {
            schema_version: 1,
            origin_node_id: 2,
            origin_incarnation: inc2.clone(),
            origin_counter: 1,
            ip: ip.to_string(),
            action: MeshMutationAction::Block,
            created_at_ms: 1100,
            expires_at_ms: None,
            tier: 0,
            removed_by: 0,
            signature: None,
            ts_ns: 1100,
        })
        .expect("append block 2");

        // Two dots from different nodes in one batch: the expansion loop must
        // emit one Unblock event per dot, not just the first.
        wal.append(&WalEntry::MeshUnblockBatch {
            schema_version: 1,
            ip: ip.to_string(),
            dots: vec![
                MeshDot {
                    node_id: 1,
                    incarnation: inc,
                    counter: 1,
                    removed_by: 1,
                    attestation: Some("sig-dot-1".to_string()),
                },
                MeshDot {
                    node_id: 2,
                    incarnation: inc2,
                    counter: 1,
                    removed_by: 1,
                    attestation: Some("sig-dot-2".to_string()),
                },
            ],
            ts_ns: 2000,
        })
        .expect("append unblock batch");

        // `Durability::None` maps to Buffered: bytes stay in the userspace
        // buffer until flush, while `replay` reads the segments from disk.
        wal.flush().expect("flush buffered appends");

        let mesh = Arc::new(AworsetBlocklist::new(1));
        restore_mesh_crdt_from_wal(&mesh, &wal, 0).expect("restore");

        assert!(
            !mesh.is_blocked(&ip, 3000),
            "both dots' tombstones must win over block"
        );
        let snap = mesh.export_snapshot();
        let unblocks: Vec<_> = snap.unblocks.iter().filter(|d| d.ip == ip).collect();
        assert_eq!(
            unblocks.len(),
            2,
            "snapshot must keep one unblock delta per dot"
        );
        // F-023 review finding 1: provenance (remover + proof) must survive
        // the WAL batch round-trip and be re-exported per dot.
        for d in &unblocks {
            assert_eq!(d.removed_by, 1, "remover preserved through replay");
            let sig = d.attestation.as_deref().expect("proof preserved");
            assert!(
                sig.starts_with("sig-dot-"),
                "per-dot proof preserved: {sig}"
            );
        }
        assert!(
            !mesh.is_blocked(&ip, 4000),
            "replayed blocks must not resurrect"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Replaying an already-represented dot (duplicate WAL record) or a stale
    /// dot superseded by a newer state is a valid recovery no-op. Only an
    /// explicit CRDT `Rejected` outcome must fail startup.
    #[cfg(feature = "mesh")]
    #[test]
    fn mesh_restore_accepts_duplicate_and_superseded_block_mutations() {
        use super::restore_mesh_crdt_from_wal;
        use ramshield_mesh::aworset::AworsetBlocklist;
        use ramshield_storage::wal::{MeshMutationAction, Wal, WalEntry};
        use std::net::IpAddr;
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!(
            "rs_boot_{}_mesh_duplicate_replay",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let wal = Arc::new(
            Wal::open(
                dir.to_str().expect("dir"),
                false,
                ramshield_types::Durability::None,
                64 * 1024 * 1024,
                0,
            )
            .expect("wal"),
        );
        let ip: IpAddr = "10.0.0.9".parse().unwrap();
        let inc = "00000000-0000-0000-0000-000000000009".to_string();
        let entry = |counter: u64, ts_ns: u64| WalEntry::MeshMutation {
            schema_version: 1,
            origin_node_id: 1,
            origin_incarnation: inc.clone(),
            origin_counter: counter,
            ip: ip.to_string(),
            action: MeshMutationAction::Block,
            created_at_ms: 1000,
            expires_at_ms: None,
            tier: 0,
            removed_by: 0,
            signature: None,
            ts_ns,
        };
        wal.append(&entry(2, 2000)).expect("append newer block");
        wal.append(&entry(2, 3000)).expect("append duplicate block");
        wal.append(&entry(1, 1000)).expect("append stale block");
        wal.flush().expect("flush buffered appends");

        let mesh = Arc::new(AworsetBlocklist::new(1));
        restore_mesh_crdt_from_wal(&mesh, &wal, 0)
            .expect("duplicate and superseded replay must be accepted");
        assert!(mesh.is_blocked(&ip, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-002 restart lane: a durable mesh mutation the CRDT refuses must make
    /// boot recovery FAIL LOUDLY, never start with Store/CRDT divergence.
    #[cfg(feature = "mesh")]
    #[test]
    fn mesh_restore_fails_closed_when_crdt_refuses_a_durable_record() {
        use super::restore_mesh_crdt_from_wal;
        use ramshield_mesh::aworset::{AworsetBlocklist, ClusterBlockDelta, ClusterDot};
        use ramshield_storage::wal::{MeshMutationAction, Wal, WalEntry};
        use std::net::IpAddr;
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("rs_boot_{}_a002", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let wal = Arc::new(
            Wal::open(
                dir.to_str().expect("dir"),
                false,
                ramshield_types::Durability::None,
                64 * 1024 * 1024,
                0,
            )
            .expect("wal"),
        );
        let target: IpAddr = "10.201.0.1".parse().unwrap();
        wal.append(&WalEntry::MeshMutation {
            schema_version: 1,
            origin_node_id: 9,
            origin_incarnation: "00000000-0000-0000-0000-000000000009".into(),
            origin_counter: 1,
            ip: target.to_string(),
            action: MeshMutationAction::Block,
            created_at_ms: 0,
            expires_at_ms: None,
            tier: 2,
            removed_by: 0,
            signature: None,
            ts_ns: 1,
        })
        .expect("append");
        wal.flush().expect("flush");

        // Healthy state: recovery applies it.
        let ok = Arc::new(AworsetBlocklist::new(1));
        restore_mesh_crdt_from_wal(&ok, &wal, 0).expect("healthy restore");
        assert!(ok.is_blocked(&target, 0));

        // Capacity-refusing state: the durable record cannot be applied, so
        // restore must error instead of continuing with divergence.
        let full = Arc::new(AworsetBlocklist::new(1));
        for n in 0..65_536u32 {
            let ip: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(
                10,
                (n >> 16) as u8,
                (n >> 8) as u8,
                n as u8,
            ));
            full.merge_delta(&ClusterBlockDelta {
                ip,
                dot: ClusterDot {
                    node_id: 3,
                    incarnation: uuid::Uuid::from_u128(0xFEED),
                    counter: 1,
                },
                created_at_ms: 0,
                expires_at_ms: u64::MAX,
                tier: 2,
                attestation: None,
            });
        }
        let err = restore_mesh_crdt_from_wal(&full, &wal, 0)
            .expect_err("refused durable record must fail restore");
        assert!(err.to_string().contains("A-002"), "got {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F-24: the map_err at the replay boundary must PRESERVE the typed
    /// RsError inside io::Error — recovery callers match CorruptWal via
    /// downcast_ref. Stringifying here (the old code) erased the boundary.
    #[cfg(feature = "mesh")]
    #[test]
    fn corrupt_wal_preserves_typed_rserror() {
        use super::restore_mesh_crdt_from_wal;
        use ramshield_mesh::aworset::AworsetBlocklist;
        use ramshield_storage::wal::{MeshMutationAction, Wal, WalEntry};
        use ramshield_types::RsError;
        use std::io::{Seek, Write};
        use std::net::IpAddr;
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("rs_boot_{}_f24_corrupt", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let wal = Arc::new(
            Wal::open(
                dir.to_str().expect("dir"),
                false,
                ramshield_types::Durability::None,
                64 * 1024 * 1024,
                0,
            )
            .expect("wal"),
        );
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        wal.append(&WalEntry::MeshMutation {
            schema_version: 1,
            origin_node_id: 1,
            origin_incarnation: "00000000-0000-0000-0000-000000000001".into(),
            origin_counter: 1,
            ip: ip.to_string(),
            action: MeshMutationAction::Block,
            created_at_ms: 100,
            expires_at_ms: None,
            tier: 0,
            removed_by: 0,
            signature: None,
            ts_ns: 100,
        })
        .expect("append");
        wal.flush().expect("flush");

        // Corrupt a byte in the MIDDLE of the segment body so the CRC check
        // fails on replay deterministically: the last byte can land in the
        // truncated-tail/padding region the WAL skips on recovery, making the
        // expect_err flaky. Segment name per ramwal seg_path.
        let seg = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().starts_with("segment-"))
            .expect("segment file")
            .path();
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&seg)
            .expect("open seg");
        let len = f.metadata().expect("meta").len();
        f.seek(std::io::SeekFrom::Start(len / 2)).expect("seek");
        f.write_all(&[0xFF]).expect("corrupt");
        drop(f);

        let mesh = Arc::new(AworsetBlocklist::new(1));
        let err = restore_mesh_crdt_from_wal(&mesh, &wal, 0).expect_err("corrupt wal must fail");
        let typed = err
            .get_ref()
            .and_then(|e| e.downcast_ref::<RsError>())
            .unwrap_or_else(|| panic!("io::Error must carry the typed RsError, got {err}"));
        assert!(
            matches!(typed, RsError::CorruptWal { .. }),
            "expected CorruptWal, got {typed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// F-55/D-01 (infra audit 2026-12-14): every address currently assigned to
/// a host interface, as exact IPs (no prefixes — a protected entry must
/// never be able to mask an attacker range). Used to seed
/// `EngineConfig.protected_ips` so detection can never block the host's
/// own addresses. Best effort: getifaddrs failure yields an empty list and
/// the operator's configured `protected_ips` remain the only protection.
fn local_interface_ips() -> Vec<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv6Addr};
    let mut out: Vec<IpAddr> = Vec::new();
    // ponytail: raw libc getifaddrs instead of a netlink/if-addrs crate;
    // swap it out only if interface churn between boot and detection start
    // ever matters.
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 || ifap.is_null() {
            // INTENT-3: silent failure must be visible — an empty list
            // leaves only the operator's configured protected_ips active.
            tracing::warn!(
                "getifaddrs failed; interface-address protection disabled — \
                 set [engine] protected_ips manually"
            );
            return out;
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() {
                let sa = ifa.ifa_addr;
                match (*sa).sa_family as i32 {
                    libc::AF_INET => {
                        let sin = sa as *const libc::sockaddr_in;
                        out.push(IpAddr::V4(ipv4_from_be_u32((*sin).sin_addr.s_addr)));
                    }
                    libc::AF_INET6 => {
                        let sin6 = sa as *const libc::sockaddr_in6;
                        out.push(IpAddr::V6(Ipv6Addr::from((*sin6).sin6_addr.s6_addr)));
                    }
                    _ => {}
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    out
}

/// `sin_addr.s_addr` is stored in NETWORK byte order; interpret it as such
/// regardless of host endianness (review F-55R-1: `.to_be_bytes()` on the
/// raw u32 byte-swaps the octets on little-endian hosts).
fn ipv4_from_be_u32(raw: u32) -> std::net::Ipv4Addr {
    std::net::Ipv4Addr::from(u32::from_be(raw))
}

#[cfg(test)]
mod protected_ip_tests {
    use super::*;

    #[test]
    fn ipv4_from_be_u32_interprets_network_order() {
        // Contract: the input is the raw in-memory u32 of `sin_addr.s_addr`,
        // which is stored in NETWORK byte order on every host. Memory bytes
        // 0A C8 00 01 must therefore read as 10.200.0.1 on BOTH endiannesses
        // (review F-55R-1; the LE-only second assert from the first draft
        // was dropped — review R3-2).
        let raw = if cfg!(target_endian = "big") {
            0x0AC8_0001u32
        } else {
            0x0AC8_0001u32.swap_bytes()
        };
        assert_eq!(
            ipv4_from_be_u32(raw),
            "10.200.0.1".parse::<std::net::Ipv4Addr>().unwrap()
        );
    }
}

#[cfg(test)]
mod r1_snapshot_restore_tests {
    use super::fatal_snapshot_restore_error;
    use ramshield_types::RsError;

    /// A-001-R1: boot treats only a failed rollback as fatal; ordinary
    /// snapshot rejections keep the WAL-replay fallback.
    #[test]
    fn fatal_only_for_rollback_failure() {
        let fatal = RsError::SnapshotRollbackFailed {
            original: "CIDR admission failed".into(),
            rollback: "injected reinsert failure".into(),
        };
        let msg = fatal_snapshot_restore_error(&fatal).expect("rollback failure must be fatal");
        assert!(msg.contains("original=CIDR admission failed"));
        assert!(msg.contains("rollback=injected reinsert failure"));
        assert!(msg.contains("refusing to start"));
        let ordinary = RsError::InvalidState("snapshot exceeds MAX_ACTIVE_CIDRS".into());
        assert!(
            fatal_snapshot_restore_error(&ordinary).is_none(),
            "ordinary rejection must fall back, not abort boot"
        );
    }
}
