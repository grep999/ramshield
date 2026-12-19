use crate::*;

impl EnforcementService {
    /// F-55/R3 startup self-block purge: remove any block on loopback or a
    /// protected address (config + local interface addresses, merged at
    /// boot — see `with_protected_ips`) from the authoritative store and
    /// return the surviving projection list. The kernel/WAL projection of
    /// a removed entry must never re-arm (replay filters the same set).
    pub(crate) fn purge_protected_self_blocks(&self) -> Vec<IpAddr> {
        self.store
            .get_all_blocked_ips()
            .into_iter()
            .filter(|ip| {
                let c = ramshield_types::canonical_ip(*ip);
                let protected = c.is_loopback()
                    || self
                        .protected_ips
                        .iter()
                        .any(|p| ramshield_types::canonical_ip(*p) == c);
                if protected {
                    self.store.unblock_ip(ip);
                    false
                } else {
                    true
                }
            })
            .collect()
    }

    pub async fn run(mut self, mut command_rx: mpsc::Receiver<EnforceCommand>) -> Result<()> {
        info!("Enforcement service started");
        // F-55/D-02+R-3: purge pre-guard detection-era self-blocks from the
        // authoritative store BEFORE projection; the survivor list is what
        // gets reconciled into the kernel below.
        let expected = self.purge_protected_self_blocks();
        let expected_cidrs: Vec<IpNetwork> =
            self.store.active_cidrs.iter().map(|e| *e.key()).collect();
        // F-55 (design check 12d488f7 + 56c1ed17): a replayed CIDR covering
        // a protected / local address (config ∪ boot floor ∪ loopback)
        // would drop host traffic in the kernel LPM map. Drop the prefix
        // projection + store record (per-IP blocks still cover the swarm).
        // Post-boot operator IPC CIDRs are intent (INTENT-4) and not
        // re-filtered here.
        let expected_cidrs: Vec<IpNetwork> = expected_cidrs
            .into_iter()
            .filter(|net| {
                let covers = ramshield_types::cidr_covers_protected(net)
                    || self
                        .protected_ips
                        .iter()
                        .any(|p| net.contains(ramshield_types::canonical_ip(*p)));
                if covers {
                    self.store.remove_active_cidr(net);
                }
                !covers
            })
            .collect();
        let expected_ttl = self.expected_block_ttls();
        // Remaining CIDR TTLs so reconcile preserves them instead of PERMANENT.
        let cidr_ttl: std::collections::HashMap<IpNetwork, Option<u64>> = self
            .cidr_expirations
            .iter()
            .map(|(network, deadline)| {
                let remaining = deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs()
                    .max(1);
                (*network, Some(remaining))
            })
            .collect();
        match self
            .xdp
            .reconcile_with_ttl(&expected, &expected_cidrs, &expected_ttl, &cidr_ttl)
        {
            Ok(_) => {
                self.blocked_ips = expected.into_iter().collect();
                let now_unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                self.metrics.record_reconcile_success(now_unix);
                info!("XDP reconciled with {} blocked IPs", self.blocked_ips.len());
            }
            Err(e) => {
                let now_unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                self.metrics.record_reconcile_failure(
                    now_unix,
                    self.metrics
                        .reconcile_last_success_unix
                        .load(std::sync::atomic::Ordering::Relaxed),
                );
                error!("Initial XDP reconciliation failed: {}", e)
            }
        }

        let mut tick = tokio::time::interval(Duration::from_millis(self.tick_ms.max(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Continuous store→XDP reconcile: every 40 ticks ≈ 10s. Closes map-loss
        // drift after driver reload or external map wipe without waiting for restart.
        let mut reconcile_ticks: u32 = 0;
        let mut reconcile_backoff: u32 = 1;
        const RECONCILE_EVERY_TICKS: u32 = 40;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    #[cfg(feature = "mesh")]
                    {
                        let report = self.apply_mesh_messages().await;
                        self.reconcile_mesh_projection().await;
                        self.replicate_mesh_wal().await;
                        if report.received > 0 {
                            debug!(
                                received = report.received,
                                applied = report.applied,
                                ignored = report.ignored,
                                failed = report.failed,
                                "mesh application batch outcome"
                            );
                        }
                    }
                    self.retry_pending_block_projection();
                    self.expire_due().await;
                    let now_unix = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    self.metrics.tick_reconcile_age(now_unix);
                    reconcile_ticks = reconcile_ticks.wrapping_add(1);
                    // F-01: a failed apply marks the projection stale; reconcile
                    // immediately on the next tick (≤250 ms) instead of waiting out
                    // the 10 s period. Self-limiting: success clears the flag.
                    let stale = self
                        .metrics
                        .xdp_projection_stale
                        .load(std::sync::atomic::Ordering::Relaxed)
                        != 0;
                    // PERF-05: while backing off, skip attempts until the
                    // backoff window elapses.
                    if reconcile_backoff > 1 {
                        reconcile_backoff -= 1;
                    }
                    if stale
                        || (reconcile_ticks.is_multiple_of(RECONCILE_EVERY_TICKS)
                            && reconcile_backoff <= 1)
                    {
                        let expected = self.store.get_all_blocked_ips();
                        let expected_cidrs: Vec<IpNetwork> = self.store.active_cidrs.iter().map(|e| *e.key()).collect();
                        let expected_ttl = self.expected_block_ttls();
                        let cidr_ttl: std::collections::HashMap<IpNetwork, Option<u64>> = self
                            .cidr_expirations
                            .iter()
                            .map(|(network, deadline)| {
                                let remaining = deadline
                                    .saturating_duration_since(std::time::Instant::now())
                                    .as_secs()
                                    .max(1);
                                (*network, Some(remaining))
                            })
                            .collect();
                        match self.xdp.reconcile_with_ttl(&expected, &expected_cidrs, &expected_ttl, &cidr_ttl) {
                            Ok(state) => {
                                self.metrics.inc_xdp_evictions_n(state.evicted_count);
                                self.blocked_ips = expected.into_iter().collect();
                                // Reconcile can shrink the blocked set out-of-band
                                // (map wipe, external unblock): drop orphan
                                // attribution before it skews the zero-drop gauge.
                                self.drops_by_blocked
                                    .retain(|ip, _| self.blocked_ips.contains(ip));
                                let now_unix = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs();
                                self.metrics.record_reconcile_success(now_unix);
                                reconcile_backoff = 1;
                                debug!(
                                    n = self.blocked_ips.len(),
                                    "periodic XDP reconcile ok"
                                );
                            }
                            Err(e) => {
                                let now_unix = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs();
                                self.metrics.record_reconcile_failure(
                                    now_unix,
                                    self.metrics
                                        .reconcile_last_success_unix
                                        .load(std::sync::atomic::Ordering::Relaxed),
                                );
                                // PERF-05: exponential backoff on consecutive
                                // failures (2x per failure, capped) so a broken
                                // kernel map is not hammered at the 250ms tick.
                                reconcile_backoff =
                                    (reconcile_backoff * 2).clamp(1, 64);
                                error!(
                                    backoff_ticks = reconcile_backoff,
                                    "periodic XDP reconciliation failed: {e}"
                                );
                            }
                        }
                    }
                    // XDP kernel counters: drain ringbuf events, read counters
                    let drops = self.xdp.drain_drop_events();
                    self.attribute_drops(drops);
                    // MEM-01: sweep idle unblocked records every reconcile
                    // cadence so an append-only store cannot saturate RAM.
                    // ponytail: 10-minute idle window constant; make it config
                    // (store.idle_sweep_secs) when an operator needs to tune it.
                    if reconcile_ticks.is_multiple_of(RECONCILE_EVERY_TICKS) {
                        let now_ns = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos() as u64;
                        let swept = self.store.evict_idle(now_ns, 600 * 1_000_000_000);
                        if swept > 0 {
                            debug!(swept, "idle store records swept");
                        }
                    }
                    match self.xdp.counters() {
                        Ok(c) => {
                            self.metrics.set_xdp_counters(c[0], c[1], c[2], c[3]);
                            // 4 Hz audit: proves kernel counter deltas
                            // propagate to Metrics (SSE xdp.* series).
                            debug!(
                                v4_drops = c[0],
                                v6_drops = c[1],
                                wire_pass = c[2],
                                parse_fails = c[3],
                                "xdp counters read"
                            );
                        }
                        // Non-fatal (stub backend, missing COUNTERS map).
                        // trace: must not become a per-tick debug flood.
                        Err(e) => trace!(error = %e, "xdp counters unavailable"),
                    }
                    // ponytail: publish enforcement state to Metrics so the
                    // dashboard reads live values instead of dead zeros.
                    if let Some(lsn) = self.last_wal_lsn {
                        self.metrics.set_wal_lsn(lsn);
                    }
                    self.metrics.set_pending_expirations(self.expirations.len() as u64);
                    self.metrics.set_active_cidr_blocks(self.store.active_cidrs.len());
                    // Refresh the checkpoint mirror: absolute deadlines for
                    // pending TTLs. Cheap (pending expirations are small); the
                    // checkpoint builder reads this under the barrier instead
                    // of reaching into enforcement internals.
                    if let Some(shared) = &self.checkpoint_shared {
                        let now_ns = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_nanos() as u64)
                            .unwrap_or(0);
                        let mut ip_exp = HashMap::new();
                        for (&ip, &deadline) in &self.expirations {
                            // deadline stored as whole-second bucket — it is an
                            // Instant measured against self.epoch; convert via
                            // epoch + bucket secs.
                            let bucket = deadline.0;
                            let at = self.epoch + Duration::from_secs(bucket);
                            let ns = unix_ns_from_instant(at, now_ns);
                            ip_exp.insert(ip, ns);
                        }
                        let mut cidr_exp = HashMap::new();
                        for (&network, &deadline) in &self.cidr_expirations {
                            let ns = unix_ns_from_instant(deadline, now_ns);
                            cidr_exp.insert(network, ns);
                        }
                        shared.publish(SharedState {
                            ip_expirations: ip_exp.into_iter().collect(),
                            cidr_expirations: cidr_exp.into_iter().collect(),
                        });
                    }
                    // HLC activity: published from the CRDT that owns the clock.
                    // NOTE: mesh_blocklist_len is NOT written into
                    // mesh_record_ban_count — that atomic is a cumulative
                    // counter owned by detection (record_ban). Overwriting it
                    // with len() every tick made the counter meaningless.
                    #[cfg(feature = "mesh")]
                    if let Some(mesh) = &self.mesh_blocklist {
                        self.metrics.mesh_hlc_ticks.store(
                            mesh.hlc_ticks(),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    // mesh_purge_ticks is owned by the real purge site
                    // (coordinator maintenance sweep), not this tick loop.
                }
                cmd = command_rx.recv() => {
                    match cmd {
                        Some(cmd) => {
                            if let Err(e) = self.enforce(cmd).await { error!("Enforcement failed: {}", e); }
                        }
                        // All senders dropped — clean shutdown.
                        None => break,
                    }
                }
            }
            if self.shutdown.load(Ordering::Acquire) {
                // CONC-003: close the queue BEFORE draining. Without close, a
                // sender clone held by a producer can push a command into the
                // window between the last try_recv() returning Empty and the
                // break — the command is accepted upstream but never enforced.
                // After close(), no new send can succeed, so the drain below
                // sees a final, stable queue.
                command_rx.close();
                // F-027: drain commands already accepted before exiting.
                while let Ok(cmd) = command_rx.try_recv() {
                    if let Err(e) = self.enforce(cmd).await {
                        error!("Enforcement failed during shutdown drain: {}", e);
                    }
                }
                break;
            }
        }
        #[cfg(feature = "mesh")]
        if let Some(handle) = &self.mesh_handle {
            handle.shutdown();
        }
        info!("Enforcement service stopped");
        Ok(())
    }

    /// Attribute drained XDP drop events (called each 250 ms tick).
    ///
    /// Invariant: attribution is OBSERVABILITY ONLY — per-IP drop counts
    /// never enter detection or the forecaster. A drop is the consequence
    /// of our own block, not independent evidence of maliciousness; feeding
    /// it to a learner would self-confirm every block (false positives can
    /// never be exonerated). Counts keyed to userspace-blocked IPs bound
    /// the map by |blocked_ips|. Unattributed drops (IP not blocked) count
    /// as kernel/userspace drift indicators.
    pub(crate) fn attribute_drops(&mut self, drops: Vec<XdpDropEvent>) {
        let mut gaps = 0u64;
        for ev in drops {
            if self.blocked_ips.contains(&ev.ip) {
                let drops = self.drops_by_blocked.entry(ev.ip).or_insert(0);
                *drops = drops.saturating_add(1);
            } else {
                gaps += 1;
            }
        }
        if gaps > 0 {
            self.metrics
                .xdp_attribution_gaps
                .fetch_add(gaps, Ordering::Relaxed);
        }
        // Map holds only IPs with >=1 drop; the rest of the blocked set is
        // zero-drop. saturating_sub guards a transient reconcile skew.
        let zero = self
            .blocked_ips
            .len()
            .saturating_sub(self.drops_by_blocked.len());
        self.metrics
            .xdp_blocked_ips_zero_drops
            .store(zero as u64, Ordering::Relaxed);
    }
}
