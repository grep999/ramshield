use crate::*;

impl Store {
    pub fn get(&self, key: &IpAddr) -> Option<Value> {
        let entry = self.inner.get(key)?;
        if entry.is_expired() {
            return None;
        }
        Some(entry.value.clone())
    }

    /// A-001: capture the live raw entry (value + absolute expiry) so a
    /// failed snapshot restore can put a replaced record back EXACTLY.
    /// Expired entries read as absent (get() semantics): replacing a dead
    /// entry is not a clobber.
    pub fn capture_live_entry(&self, key: &IpAddr) -> Option<(Value, Option<Instant>)> {
        let entry = self.inner.get(key)?;
        if entry.is_expired() {
            return None;
        }
        Some((entry.value.clone(), entry.expires_at))
    }

    /// Is this IP blocked by an active CIDR rule?
    ///
    /// The CIDR decision is the block; member hosts are views of it. A member
    /// of a blocked /24 has no `IpRecord.block_state` of its own, so a query
    /// that reads only per-IP state reports `blocked:false` for an address the
    /// dataplane is dropping. `active_cidrs` is written solely by the
    /// enforcement actor, so this is the same clock that gates the kernel.
    ///
    /// ponytail: linear scan over active CIDR blocks — the set is bounded by
    /// subnet decisions (tens, not thousands). Upgrade to an LPM trie if a
    /// deployment ever holds thousands of concurrent prefix blocks.
    pub fn is_blocked_by_cidr(&self, ip: &IpAddr) -> Option<IpNetwork> {
        // Canonicalize both sides the same way the XDP projection does, so a
        // v4 query matches a `::ffff:a.b.c.d/len` block that the kernel trie
        // holds in v4 form. Returns the ORIGINAL (v6-form) prefix for reporting.
        let ip = ramshield_types::canonical_ip(*ip);
        self.active_cidrs
            .iter()
            .map(|e| *e.key())
            .find(|net| net.canonical_v4_mapped().contains(ip))
    }

    /// Remove a record, keeping the blocked index and the size accounting
    /// in step with it.
    ///
    /// The removal takes the shard lock through the entry API, and the
    /// bookkeeping lands before the record leaves the map. `inner.remove`
    /// releases the lock when it returns the value, and a concurrent
    /// `block_ip` landing in that window would publish a blocked record
    /// for this key and index it - and this bookkeeping would then drop
    /// the index entry of a record that is blocked.
    pub fn remove(&self, key: &IpAddr) -> Option<Value> {
        match self.inner.entry(*key) {
            dashmap::Entry::Occupied(mut o) => {
                let (had_ttl, freed, was_blocked) = {
                    let e = o.get_mut();
                    (
                        e.expires_at.is_some(),
                        std::mem::size_of::<IpAddr>()
                            + std::mem::size_of::<Entry>()
                            + e.value.heap_bytes(),
                        e.value.is_blocked(),
                    )
                };
                if had_ttl {
                    crate::sub_saturating_u64(&self.ttl_entries, 1);
                }
                crate::sub_saturating_usize(&self.ram_bytes, freed);
                crate::sub_saturating_u64(&self.traffic.used_bytes, freed as u64);
                self.total_evictions.fetch_add(1, Ordering::Relaxed);
                if was_blocked {
                    crate::sub_saturating_u64(&self.blocked_count, 1);
                    self.blocked_set.remove(key);
                }
                // F-019: update the reverse index while the inner shard lock
                // is still held. A reinsertion for this IP must wait, so it
                // cannot be indexed before this removal's index cleanup.
                self.update_subnet_index(*key, subnet_key_u128(*key), true);
                let value = o.remove().value;
                self.entry_count.fetch_sub(1, Ordering::Relaxed); // PERF-02
                Some(value)
            }
            dashmap::Entry::Vacant(_) => None,
        }
    }

    pub fn len(&self) -> usize {
        self.entry_count.load(Ordering::Relaxed)
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn inner(&self) -> &IpEntryMap {
        &self.inner
    }

    pub fn subnet_table(&self) -> &SubnetTable {
        &self.subnet_table
    }

    /// Returns aggregate store statistics for dashboard / CLI.
    pub fn get_stats(&self) -> StoreStats {
        let ips_tracked = self.entry_count.load(Ordering::Relaxed);
        // ponytail: O(1) via atomic counter — no O(store) scan.
        let blocked = self.blocked_count.load(Ordering::Relaxed);
        let ram_bytes = self.ram_bytes.load(Ordering::Relaxed);
        let ram_limit_mb = self.traffic.ram_limit_mb.load(Ordering::Relaxed);
        let uptime_secs = self.traffic.uptime_secs.load(Ordering::Relaxed);
        let evictions = self.total_evictions.load(Ordering::Relaxed);
        StoreStats {
            ips_tracked,
            blocked,
            ram_bytes,
            ram_limit_mb,
            uptime_secs,
            evictions,
        }
    }

    /// Get all currently blocked IPs for XDP reconciliation.
    /// O(B) via the `blocked_set` index — maintained on every block/unblock
    /// transition in `insert`, `remove`, and `evict_batch`.
    /// B = number of blocked IPs, NOT total store size.
    pub fn get_all_blocked_ips(&self) -> Vec<IpAddr> {
        self.blocked_set.iter().map(|e| *e.key()).collect()
    }

    /// Get all currently blocked IPs with their remaining TTL in seconds.
    /// Returns a map of IP -> remaining TTL seconds (None = permanent).
    /// Used by XDP reconcile to preserve original TTLs on re-insert.
    pub fn get_blocked_with_ttl(&self) -> std::collections::HashMap<IpAddr, Option<u64>> {
        let now = Instant::now();
        // Lock order: every writer takes the `inner` shard lock FIRST and then
        // mutates `blocked_set`. Holding a `blocked_set` iterator guard while
        // reading `inner` would invert that order and can deadlock against a
        // concurrent block/unblock on the same key. Snapshot the keys (all
        // `blocked_set` guards are released), then consult `inner`.
        let keys: Vec<IpAddr> = self.blocked_set.iter().map(|e| *e.key()).collect();
        keys.into_iter()
            .filter_map(|key| {
                // blocked_set is kept in lockstep with inner under the shard
                // lock; a key that left `inner` since the snapshot (or a
                // bookkeeping gap) is skipped — the caller treats absence as
                // no TTL hint.
                let entry = self.inner.get(&key)?;
                let remaining_secs = entry.expires_at.map(|expires_at| {
                    expires_at.saturating_duration_since(now).as_secs().max(1) // At least 1 second if not yet expired
                });
                Some((key, remaining_secs))
            })
            .collect()
    }
}
