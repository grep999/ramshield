use crate::*;

impl Store {
    /// Size-only variant for callers that manage blocked index updates
    /// inside the DashMap shard lock (before drop).
    pub(crate) fn apply_growth_size_only(&self, old_size: usize, new_size: usize) {
        if new_size >= old_size {
            self.ram_bytes
                .fetch_add(new_size - old_size, Ordering::Relaxed);
            self.traffic
                .used_bytes
                .fetch_add((new_size - old_size) as u64, Ordering::Relaxed);
        } else {
            crate::sub_saturating_usize(&self.ram_bytes, old_size - new_size);
            crate::sub_saturating_u64(&self.traffic.used_bytes, (old_size - new_size) as u64);
        }
        self.total_inserts.fetch_add(1, Ordering::Relaxed);
    }

    /// Attempt to reserve RAM bytes atomically. Returns true if the
    /// reservation would keep usage within the configured limit.
    /// Call under the shard lock or before any heap allocation.
    /// Note: this is a *check-only* function — it evaluates whether a reservation
    /// would succeed without exceeding the limit, but does not atomically
    /// deduct or track the reservation. Use `apply_growth_size_only` for
    /// actual byte accounting, or enforce the check + account separately.
    pub fn try_reserve_ram_bytes(&self, additional: usize) -> bool {
        let limit = self
            .traffic
            .ram_limit_mb
            .load(Ordering::Relaxed)
            .saturating_mul(1_048_576);
        let current = self.ram_bytes.load(Ordering::Relaxed);
        current.saturating_add(additional) <= limit
    }

    pub fn evict_batch(&self, keys: &[IpAddr]) {
        // ponytail: `entry()` gives exclusive shard lock once per key
        for key in keys {
            if let dashmap::Entry::Occupied(e) = self.inner.entry(*key)
                && e.get().is_expired()
            {
                let was_blocked = e.get().value.is_blocked();
                let had_ttl = e.get().expires_at.is_some();
                let freed = std::mem::size_of::<IpAddr>()
                    + std::mem::size_of::<Entry>()
                    + e.get().value.heap_bytes();
                // The bookkeeping lands under the shard lock, before the
                // record leaves the map. `remove_entry` releases the lock
                // when it returns, and a concurrent `block_ip` landing in
                // that window would publish a blocked record for this key
                // and index it - and this bookkeeping would then drop the
                // index entry of a record that is blocked.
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
                // F-019: index cleanup under the inner shard lock so a
                // concurrent reinsertion cannot be erased by this removal.
                self.update_subnet_index(*key, subnet_key_u128(*key), true);
                e.remove_entry();
                self.entry_count.fetch_sub(1, Ordering::Relaxed); // PERF-02
            }
        }
    }

    /// Sweep idle (stale) records so an append-only store cannot saturate past
    /// its RAM limit with records nobody has touched. MEM-01.
    ///
    /// A record is idle when `last_seen_ns + idle_ns <= now_ns`. Blocked
    /// records are never swept — enforcement state must not be silently
    /// dropped to buy capacity. Returns the number of evicted records.
    pub fn evict_idle(&self, now_ns: u64, idle_ns: u64) -> usize {
        let before = self.inner.len();
        let stale: Vec<IpAddr> = self
            .inner
            .iter()
            .filter(|e| {
                !e.value().value.is_blocked()
                    && e.value().expires_at.is_none()
                    && match e.value().value {
                        Value::IpRecord(ref rec) => {
                            rec.last_seen_ns.saturating_add(idle_ns) <= now_ns
                        }
                        _ => false,
                    }
            })
            .map(|e| *e.key())
            .collect();
        for key in stale {
            if let dashmap::Entry::Occupied(e) = self.inner.entry(key) {
                let rec_ok = match e.get().value {
                    Value::IpRecord(ref rec) => {
                        !e.get().value.is_blocked()
                            && e.get().expires_at.is_none()
                            && rec.last_seen_ns.saturating_add(idle_ns) <= now_ns
                    }
                    _ => false,
                };
                if !rec_ok {
                    continue; // re-checked under the shard lock
                }
                let freed = std::mem::size_of::<IpAddr>()
                    + std::mem::size_of::<Entry>()
                    + e.get().value.heap_bytes();
                crate::sub_saturating_usize(&self.ram_bytes, freed);
                crate::sub_saturating_u64(&self.traffic.used_bytes, freed as u64);
                self.total_evictions.fetch_add(1, Ordering::Relaxed);
                self.update_subnet_index(key, subnet_key_u128(key), true);
                e.remove_entry();
                self.entry_count.fetch_sub(1, Ordering::Relaxed); // PERF-02
            }
        }
        before.saturating_sub(self.inner.len())
    }

    /// Sweep all entries and remove expired ones. Returns count of evicted entries.
    /// RAM-for-CPU item 14: O(1) early return when nothing carries a TTL —
    /// the production case (block TTLs live in the enforcement actor; store
    /// inserts pass None). Without the gate this was a full-store key
    /// collection + per-key rehash every 60s to evict exactly zero.
    pub fn evict_expired(&self) -> usize {
        if self.ttl_entries.load(Ordering::Relaxed) == 0 {
            return 0;
        }
        let before = self.inner.len();
        let keys: Vec<IpAddr> = self.inner.iter().map(|e| *e.key()).collect();
        self.evict_batch(&keys);
        before.saturating_sub(self.inner.len())
    }

    pub fn ram_bytes(&self) -> usize {
        self.ram_bytes.load(Ordering::Relaxed)
    }

    #[doc(hidden)]
    pub fn set_ram_limit_mb_for_testing(&self, mb: usize) {
        self.traffic.ram_limit_mb.store(mb, Ordering::Relaxed);
    }

    #[doc(hidden)]
    pub fn set_ram_bytes_for_testing(&self, bytes: usize) {
        self.ram_bytes.store(bytes, Ordering::Relaxed);
    }
}
