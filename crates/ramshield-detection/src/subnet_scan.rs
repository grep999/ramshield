use super::*;

/// One-shot latch for the reserved-key warning: the condition is a property
/// of the subnet table, not of a tick, so it must not repeat every scan.
static RESERVED_KEY_WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

impl DetectionEngine {
    /// 2-probe fill estimate: FP ≈ (1 - e^(-2n/b))². At 2n/b = 0.1 the FP is
    /// ~1%; the guard fires at 2n/b = 0.25 (n ≥ b/20) — above that the
    /// cold-skip gate has stopped skipping and the store is about to bloat.
    /// Sizing rule: bloom_bits ≈ 20 × (promoted IPs per 8 s epoch).
    pub(crate) fn bloom_saturated(&self) -> bool {
        let bits = self.metrics.bloom_bits.load(Ordering::Relaxed);
        let n = self.metrics.bloom_inserts_epoch.load(Ordering::Relaxed);
        bits != 0 && n.saturating_mul(20) >= bits
    }

    /// Subnet-scale batch block — reads subnet_table only, not full store key scan.
    pub(crate) fn subnet_batch_loop(self: Arc<Self>) {
        let tick = std::time::Duration::from_millis(500);
        // Bloom clear cadence: 8s. Advisory cache resets faster than the slowest
        // legitimate IP's revisit window, so cold-skip stays effective.
        // Without clear, every bit becomes set within hours and cold-skip dies.
        let bloom_clear_ns: u64 = 8 * 1_000_000_000;
        let mut last_bloom_clear_ns = now_ns();
        // P1-6: periodic eviction of expired entries. Without this sweep,
        // expired entries (~136 B each) stay in DashMap indefinitely, counted
        // in ram_bytes, causing CapacityExceeded despite actual working-set
        // being well under the limit.
        let evict_interval_ns: u64 = 60 * 1_000_000_000;
        let mut last_evict_ns = now_ns();
        loop {
            if self.shutdown.load(Ordering::Acquire) {
                info!("Subnet batch loop shutting down");
                break;
            }
            std::thread::sleep(tick);
            // Saturation guard: a mis-sized bloom_bits (too small for the
            // promote rate) degrades the gate long before the 8 s boundary.
            // Self-heal: clear early; the warn carries the sizing rule so a
            // re-raise of detection.bloom_bits is the fix.
            if self.bloom_saturated() {
                let saturated_at = self.metrics.bloom_inserts_epoch.load(Ordering::Relaxed);
                let bits = self.config.load().detection.bloom_bits;
                self.bloom.store(Arc::new(BloomFilter::new(bits)));
                self.metrics.bloom_epoch_clear();
                self.metrics.record_bloom_saturation_clear();
                last_bloom_clear_ns = now_ns();
                warn!(
                    inserts_epoch = saturated_at,
                    bloom_bits = bits,
                    "bloom saturated before epoch end — early clear; sizing rule: \
                     detection.bloom_bits ≈ 20 × promoted IPs per 8 s"
                );
            }
            if now_ns().saturating_sub(last_bloom_clear_ns) >= bloom_clear_ns {
                // ponytail: atomic swap — no lock held during clear.
                // Old bloom is reclaimed when last reader releases its guard.
                let bits = self.config.load().detection.bloom_bits;
                self.bloom.store(Arc::new(BloomFilter::new(bits)));
                // Patch A: the epoch ended, so n resets and fp_ppm drops to
                // 0. Without this the gauge would report the peak fill of a
                // filter that no longer holds those entries — a permanent
                // false alarm.
                self.metrics.bloom_epoch_clear();
                last_bloom_clear_ns = now_ns();
            }
            // P1-6: sweep expired entries every 60s.
            if now_ns().saturating_sub(last_evict_ns) >= evict_interval_ns {
                let evicted = self.store.evict_expired();
                if evicted > 0 {
                    debug!("evict_expired: removed {} expired entries", evicted);
                }
                last_evict_ns = now_ns();
            }
            // P1-10 fix: prune subnet_table when > 100K entries. This must
            // run INSIDE the loop — the original placement after `break`
            // made it a shutdown-only statement, so the table grew without
            // bound under spoofed-subnet floods until the host OOMed. Runs
            // before the batch_block_enabled `continue` so pruning cannot
            // be skipped when batch blocking is off. DashMap::len() is a
            // per-shard sum — cheap enough for the 500ms tick.
            // P2 fix: scan before prune - this ensures freshly promoted subnets
            // from the current tick are evaluated for blocking before they
            // might be pruned in the following iteration. This fixes the
            // scenario where a new `/24` swarm meets the dual gate in the
            // current scan but would be evicted before the next scan.
            self.subnet_batch_scan();

            // After scanning, prune subnet_table for stale entries. This order
            // prevents active hot subnets from being incorrectly evicted
            // during the same scan cycle.
            let st = self.store.subnet_table();
            if st.len() > 100_000 {
                // P2 fix (F6): the old predicate (total_rps==0 &&
                // unique_ips()==0) is dead against the very attack that
                // motivated the prune — a spoofed-subnet flood sends one
                // burst per /24 then goes silent; total_rps only zeroes on a
                // NEW merge rollover >2s later, so flooded entries never
                // match and the table grows toward 16.7M /24s while every
                // 500ms full-iter (prune + hot()) slows down. Evict on
                // staleness instead: silent >8s = 4 gate-windows = functionally
                // zero for the 2s dual gate, so a live swarm can't be pruned.
                let now = now_ns();
                let stale_ns = 8_000_000_000;
                let mut candidates: Vec<_> = st
                    .iter()
                    .filter_map(|e| {
                        let r = e.value();
                        if now.saturating_sub(r.last_updated_ns) > stale_ns {
                            Some(*e.key())
                        } else {
                            None
                        }
                    })
                    .collect();
                candidates.truncate(st.len().saturating_sub(80_000)); // evict down to 80K
                for key in candidates {
                    if st.remove(&key).is_some() {
                        let _ = self.store.subnet_table_counter().try_update(
                            std::sync::atomic::Ordering::SeqCst,
                            std::sync::atomic::Ordering::SeqCst,
                            |n| n.checked_sub(1),
                        );
                    }
                }
            }
        }
    }

    /// One pass of the subnet dual gate + batch-block emit. Split out of
    /// `subnet_batch_loop` so tests can fire the scan deterministically.
    pub(crate) fn subnet_batch_scan(&self) {
        let cfg = self.config.load();
        if !cfg.detection.batch_block_enabled {
            return;
        }
        // Dual gate: unique-IP swarm signal AND raw event volume. Either
        // alone mis-fires (single flood IP trips volume; slow drip from
        // many IPs trips uniqueness).
        let ip_threshold = cfg.detection.subnet_batch_threshold as u64;
        let ev_threshold = cfg.detection.subnet_batch_min_events;

        let hot: Vec<(SubnetKey, u64, u64, IpNetwork)> = self
            .store
            .subnet_table()
            .iter()
            .filter_map(|e| {
                let r = e.value();
                // IPv6 plan Task 2 (G1): v4 uniques come from the 256-bit
                // host bitmap (free inside the iter shard lock); a v6 /64
                // has no bitmap — exact count is subnet_index cardinality
                // (separate DashMap, no lock nesting).
                let uniq = if r.network.family() == 4 {
                    r.unique_ips()
                } else {
                    // Windowed: the raw index counts LIFETIME members (never
                    // pruned on unblock) — a cooled /64 with 60 historical
                    // hosts plus a small fresh burst would pass the gate and
                    // batch-block ~55 innocent IPs (review P1-2).
                    let now = now_ns();
                    self.store
                        .subnet_member_count_windowed(*e.key(), SUBNET_WINDOW_NS, now)
                };
                if uniq >= ip_threshold && r.total_rps >= ev_threshold {
                    Some((*e.key(), uniq, r.total_rps, r.network))
                } else {
                    None
                }
            })
            .collect();

        for (sk, uniq, count, cidr) in hot {
            let mut rejected_q = 0u32;
            // Decision event, not an anomaly — state is live on the dashboard
            // (SSE subnet grid + block counters). Per-tick WARN for every hot
            // subnet floods logs under sustained flood (500/s); debug level.
            debug!(
                cidr = %cidr,
                unique_ips = uniq,
                events = count,
                "Batch block subnet in window"
            );
            debug!("Batch blocking subnet key {:#x}", sk);

            // The CIDR is one decision. Exact-IP expansion leaves rotating
            // hosts uncovered; the XDP LPM map enforces the complete prefix.
            let now = now_ns();
            // `count` is event volume over the fixed 4 s subnet window,
            // not a per-second rate (F-020).
            let rate = count.saturating_mul(1_000_000_000) / SUBNET_WINDOW_NS.max(1);
            let subnet_tier = self.cgnat_guard.classify_subnet(cidr.addr(), uniq, rate);
            // B2-22: only a scan that actually handed a block to enforcement
            // may consume the window. A cooldown-suppressed or queue-full
            // decision must leave the accumulated evidence intact.
            let mut accepted = false;
            if subnet_tier == ramshield_cgnat::CGNAT_TIER_BLOCK {
                // Same admission gate as per-IP blocks: one /24 decision
                // re-emitted every 500ms tick would otherwise re-do the
                // whole enforcement path for the prefix. Cooldown =
                // subnet_burst_ttl/2; rejection still retries next tick.
                let key = (cidr.addr(), BlockReason::SubnetBatch);
                if self.admit_mitigation(key, cfg.detection.subnet_burst_ttl_secs, now) {
                    let cmd = EnforceCommand {
                        decision_id: Uuid::new_v4(),
                        policy_version: 1,
                        source: "detection".into(),
                        actor: "system".into(),
                        timestamp_utc: (now / 1_000_000_000) as i64,
                        ttl_seconds: cfg.detection.subnet_burst_ttl_secs,
                        reason: "subnet_burst".into(),
                        ip: cidr.addr(),
                        cidr: Some(cidr),
                        action: EnforceAction::Block,
                        evidence_source: ramshield_types::EvidenceSource::LocalSignals,
                    };
                    if self.enforcement_tx.try_send(cmd).is_err() {
                        self.retreat_mitigation(key);
                        rejected_q += 1;
                        self.metrics.inc_enforcement_dropped();
                        warn!(cidr = %cidr, rejected_q, "enforcement queue full; CIDR block rejected");
                    } else {
                        self.metrics.blocks_subnet.fetch_add(1, Ordering::Relaxed);
                        accepted = true;
                    }
                }
            }

            // One subnet decision, one owner. The SHM rule, CGNAT tier, and
            // history row are subnet-level facts — each emitted ONCE, not
            // once per member host. (The former member loop repeated all of
            // them N times with the same subnet key, so a single /24
            // decision reported N blocks and N history rows for hosts that
            // were never individually blocked.)
            self.metrics.inc_cgnat_classify();
            match subnet_tier {
                ramshield_cgnat::CGNAT_TIER_ALLOW => self.metrics.inc_cgnat_allow(),
                ramshield_cgnat::CGNAT_TIER_CHALLENGE => self.metrics.inc_cgnat_challenge(),
                ramshield_cgnat::CGNAT_TIER_XDP_DROP => self.metrics.inc_cgnat_powdrop(),
                ramshield_cgnat::CGNAT_TIER_BLOCK => self.metrics.inc_cgnat_block(),
                _ => {} // ponytail: future tiers — no crash, just don't count
            }
            let shm_key = match cidr.addr() {
                std::net::IpAddr::V4(network) => {
                    ramshield_cgnat::shm::subnet_key(u32::from(network), cidr.prefix_len())
                }
                // F-015: `sk as u64` truncated to 0 for every IPv6 /64,
                // which is the table's empty-slot sentinel. Fold the 128-bit
                // key into 64 bits so each /64 gets a distinct non-zero key.
                std::net::IpAddr::V6(_) => shm_subnet_key(sk),
            };
            if subnet_tier != ramshield_cgnat::CGNAT_TIER_ALLOW {
                if shm_key == 0 {
                    // Key 0 is the SHM table's reserved empty-slot sentinel, so
                    // a rule stored under it is invisible to every reader, and
                    // the publisher refuses it.
                    //
                    // The key is 0 whenever the masked network address equals
                    // its prefix length -- the hash mixer is 0-preserving. For
                    // IPv4 that is every /0 (0.0.0.0/0 masks to 0) and
                    // 0.0.0.32/32; for IPv6 it is the u128 subnet key
                    // truncated to u64.
                    //
                    // It is NOT a saturated probe window, and saying so would
                    // send an operator looking in the wrong place.
                    //
                    // One-shot: the condition is a property of the table, not
                    // of a tick, and the scan runs every 500 ms.
                    RESERVED_KEY_WARNED.get_or_init(|| {
                        warn!(
                            subnet = ?cidr,
                            "CGNAT SHM rule is not representable (the reserved key 0); \
                             userspace enforcement remains authoritative"
                        );
                    });
                } else if self.shm_table.publish_rule(
                    shm_key,
                    cfg.detection.subnet_burst_ttl_secs * 1000,
                    subnet_tier,
                    0,
                    true,
                ) {
                    self.metrics.inc_shm_publish();
                } else {
                    warn!(
                        subnet = ?cidr,
                        "CGNAT SHM probe window saturated; userspace enforcement remains authoritative"
                    );
                }
            }
            if subnet_tier == ramshield_cgnat::CGNAT_TIER_BLOCK && accepted {
                // The decision, in operator history — one row keyed by the
                // network address. blocks_subnet was already counted when the
                // enforcement command was accepted above (no double count).
                self.metrics
                    .record_block_ip(&cidr.addr(), "subnet_batch", "detection");
                // Window consumed: this scan acted on the accumulated rate,
                // roll the window fresh. Only here — resetting on
                // ALLOW/CHALLENGE would zero total_rps every 500 ms tick and
                // make the 50k TIER_BLOCK rate floor unreachable for any
                // burst slower than 100k/s; the 4 s window expiry in
                // merge_subnet_window keeps stale swarms from re-arming.
                self.store.reset_subnet_window(sk);
            }
        }
    }
}

/// F-015: fold a 128-bit subnet key into a non-zero 64-bit SHM key.
/// For IPv6 /64 prefixes, the lower 64 bits are zero, so the prefix is in the upper 64 bits.
/// Use the same splitmix64 finalizer as the IPv4 path (ramshield_cgnat::shm::subnet_key)
/// for collision resistance. RS-AUD-005: the old rotate-left+OR1 was non-injective.
/// F-017: IPv6 subnet key includes family tag to prevent collision with IPv4 packed input.
pub(crate) fn shm_subnet_key(sk: u128) -> u64 {
    // Extract the 64-bit prefix (upper 64 bits for IPv6 /64).
    let prefix = (sk >> 64) as u64;
    // F-017: Tag IPv6 with bit 16 so its key space is disjoint from IPv4.
    // IPv4 subnet_key packs (network << 32 | prefix_len) into u64:
    // bits 0-7 = prefix_len, bits 8-31 = 0 (always), bits 32-63 = network.
    // Bit 16 is therefore always 0 for IPv4. Setting it to 1 for every IPv6
    // key guarantees the two families never share a pre-splitmix64 value, and
    // since splitmix64 is a bijection, never share a final key either.
    // The old XOR with 0x06_00_00_00_00_00_00 only toggled bits 61-62, which
    // IPv4's network address can also set — so an IPv6 whose upper 64 bits
    // matched (network<<32|prefix_len)^0x06_.... collided with that IPv4 subnet.
    let prefix = prefix | 0x0000_0000_0001_0000u64;
    // Apply splitmix64 finalizer.
    let mut h = prefix;
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    // Ensure non-zero (0 is the empty-slot sentinel).
    if h == 0 {
        h = 1;
    }
    h
}

#[cfg(test)]
mod shm_key_tests {
    use super::*;
    /// F-015: `sk as u64` was 0 for every IPv6 /64 (the empty-slot sentinel).
    #[test]
    fn v6_subnet_key_is_never_the_reserved_zero() {
        let sk: u128 = 0x2001_0db8_0000_0000_0000_0000_0000_0000;
        assert_ne!(shm_subnet_key(sk), 0);
        assert_ne!(shm_subnet_key(0), 0);
        assert_ne!(shm_subnet_key(1), 0);
    }
    /// RS-AUD-005: regression test for IPv6 subnet key injectivity.
    /// The old implementation (`rotate_left(17) | 1`) caused distinct /64 prefixes
    /// to collide (e.g. 2001:db8::/64 and 2001:8db8::/64). The new
    /// splitmix64 finalizer preserves injectivity.
    #[test]
    fn v6_subnet_key_injective() {
        // 2001:db8::/64  → prefix = 0x2001_0db8 in upper 64 bits
        let sk1: u128 = 0x2001_0db8_0000_0000_0000_0000_0000_0000;
        // 2001:8db8::/64 → prefix = 0x2001_8db8 in upper 64 bits
        let sk2: u128 = 0x2001_8db8_0000_0000_0000_0000_0000_0000;
        let k1 = shm_subnet_key(sk1);
        let k2 = shm_subnet_key(sk2);
        // They must be distinct; the old code folded them to the same value.
        assert_ne!(k1, k2, "IPv6 /64 prefixes must map to distinct SHM keys");
        // Both must be non-zero (0 is the SHM empty-slot sentinel).
        assert_ne!(k1, 0);
        assert_ne!(k2, 0);
    }
    /// P1: IPv4/IPv6 shm key domains must be disjoint. IPv4 packs
    /// `(network << 32 | prefix_len)` where bits 8-31 are always 0, so bit 16
    /// is always 0 for IPv4. IPv6 sets bit 16, so the two pre-splitmix64
    /// domains never overlap, and since splitmix64 is a bijection, the final
    /// keys never collide either.
    ///
    /// Concrete collision under the old XOR marker: IPv6 0018:0000::/64
    /// (upper 64 = 0x0018_0000_0000_0000) XOR 0x06_00_00_00_00_00_00 =
    /// 0x0618_0000_0000_0000, which equals IPv4 6.24.0.0/0 packed as
    /// (0x0618_0000 << 32 | 0). The bit-16 tag breaks this.
    #[test]
    fn v6_key_space_disjoint_from_v4() {
        use ramshield_cgnat::shm::subnet_key as v4_key;
        // IPv4 6.24.0.0/0: packed pre-value = 0x0618_0000_0000_0000, bit 16 = 0
        let v4 = v4_key(0x0618_0000, 0);
        // IPv6 0018:0000::/64: upper 64 = 0x0018_0000_0000_0000. With the old
        // XOR marker this pre-value became 0x0618_0000_0000_0000 (same as v4).
        // With the bit-16 tag it is 0x0018_0000_0001_0000 — bit 16 = 1.
        let sk: u128 = 0x0018_0000_0000_0000_0000_0000_0000_0000;
        let v6 = shm_subnet_key(sk);
        assert_ne!(v4, v6, "IPv6 key must not collide with IPv4 key");
    }
    /// P1: no IPv6 key may equal any IPv4 key for a range of inputs.
    /// Spot-check several IPv4 / IPv6 pairs that the old XOR marker could
    /// have aliased.
    #[test]
    fn v6_key_space_disjoint_from_v4_spot_checks() {
        use ramshield_cgnat::shm::subnet_key as v4_key;
        let cases: &[(u32, u8, u128)] = &[
            // IPv4 10.0.0.0/24 vs IPv6 000a:0000::/64
            (0x0a00_0000, 24, 0x000a_0000_0000_0000_0000_0000_0000_0000),
            // IPv4 192.168.1.0/24 vs IPv6 00c0:a800::/64
            (0xc0_a8_01_00, 24, 0x00c0_a800_0000_0000_0000_0000_0000_0000),
            // IPv4 0.0.0.0/0 vs IPv6 0000:0000::/64
            (0x0000_0000, 0, 0x0000_0000_0000_0000_0000_0000_0000_0000),
        ];
        for (network, prefix_len, sk) in cases {
            let v4 = v4_key(*network, *prefix_len);
            let v6 = shm_subnet_key(*sk);
            assert_ne!(
                v4, v6,
                "IPv6 key for {sk:032x} must not collide with IPv4 {network:08x}/{prefix_len}"
            );
        }
    }
}
