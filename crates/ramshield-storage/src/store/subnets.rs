use crate::*;

/// A-010: a reverse-index member is fresh only when its wall-clock sample is
/// not in the future and its age fits the window. `now.saturating_sub(last)`
/// maps a future timestamp (forward clock step then correction) to age 0 and
/// treated it as fresh forever; validate the ordering instead.
fn member_within_window(last_seen_ns: u64, now_ns: u64, window_ns: u64) -> bool {
    last_seen_ns <= now_ns && now_ns - last_seen_ns <= window_ns
}

impl Store {
    /// Merge subnet-scale counters from a batch flush (O(subnets in batch)).
    /// Windowed: entries older than `window_ns` reset before adding, so a /24
    /// can't accumulate across windows and false-positive the batch blocker.
    pub const MAX_SUBNET_TABLE_KEYS: usize = 100_000;

    pub fn merge_subnet_window(
        &self,
        key: SubnetKey,
        net: IpNetwork,
        events: u32,
        members: Option<&[std::net::IpAddr]>,
        now_ns: u64,
    ) {
        const WINDOW_NS: u64 = SUBNET_WINDOW_NS; // Patch B: one owner — see the const's doc for the 2s->4s rationale.
        // P0 fix: hold the shard lock for the full read-modify-write.
        // The old get().map(|e| e.value().clone()) → mutate → insert pattern
        // dropped the lock between read and write, so two concurrent
        // callers for the same subnet would both see the same baseline,
        // both compute stale deltas, and lose one update.
        //
        // F-021: a new key is admitted only if the hard table ceiling has
        // room. Reservation and entry creation happen under the same shard
        // lock, so concurrent workers cannot both reserve one new key.
        use dashmap::mapref::entry::Entry;
        let entry = self.subnet_table.entry(key);
        if matches!(&entry, Entry::Vacant(_))
            && self
                .subnet_table_len
                .try_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |n| (n < Self::MAX_SUBNET_TABLE_KEYS).then_some(n + 1),
                )
                .is_err()
        {
            return;
        }
        entry
            .and_modify(|rec| {
                // NTP step guard: the clock regressed (wall `now_ns()` is
                // non-monotonic). Never let a stepped-back timestamp set the
                // baseline — elapsed stays 0 (no early reset, no freeze),
                // events still accumulate, and the high-water baseline keeps
                // the window expiring on real forward time.
                let now_ns = now_ns.max(rec.last_updated_ns);
                // F-016: fixed window from window_start_ns, not inactivity.
                if rec.window_start_ns == 0
                    || now_ns.saturating_sub(rec.window_start_ns) >= WINDOW_NS
                {
                    rec.total_rps = 0;
                    rec.host_bitmap = [0; 4];
                    rec.window_start_ns = now_ns;
                }
                rec.total_rps = rec.total_rps.saturating_add(events as u64);
                if let Some(ms) = members {
                    for ip in ms {
                        rec.mark_host_v4(*ip);
                    }
                }
                rec.last_updated_ns = now_ns;
            })
            .or_insert_with(|| {
                let mut rec = SubnetRecord {
                    network: net,
                    total_rps: 0,
                    host_bitmap: [0; 4],
                    last_updated_ns: now_ns,
                    window_start_ns: now_ns,
                };
                rec.total_rps = rec.total_rps.saturating_add(events as u64);
                if let Some(ms) = members {
                    for ip in ms {
                        rec.mark_host_v4(*ip);
                    }
                }
                rec
            });
    }

    pub fn reset_subnet_window(&self, key: SubnetKey) {
        if let Some(mut e) = self.subnet_table.get_mut(&key) {
            e.total_rps = 0;
            e.host_bitmap = [0; 4];
            e.window_start_ns = 0;
        }
    }

    /// CIDR string for a subnet key ("198.51.100.0/24", "2001:db8::/64").
    /// Task 1: single display source for dashboard + batch-block logs.
    /// Empty string for unknown keys (log path only, never gates).
    pub fn subnet_cidr(&self, key: SubnetKey) -> String {
        self.subnet_table
            .get(&key)
            .map_or(String::new(), |e| e.network.to_string())
    }

    /// Exact distinct-host count for a subnet (IPv6 plan Task 2, G1/D1).
    /// Reads the reverse index (`subnet_index`), which every store insert
    /// and eviction already maintains for BOTH families — so v6 /64s, which
    /// no bitmap can cover, get exact cardinality for free.
    /// ponytail ceiling: index membership lives until store eviction, not
    /// the 2s gate window. Acceptable because the second gate leg
    /// (`total_rps`) IS windowed, so a stale swarm can't pass both. Upgrade
    /// path if v6 false positives appear: per-subnet last-seen window.
    pub fn subnet_member_count(&self, key: SubnetKey) -> u64 {
        self.subnet_index
            .get(&key)
            .map_or(0, |ips| ips.len() as u64)
    }

    /// Windowed variant used by the batch gate for v6: counts only members
    /// whose store record was seen within `window_ns` of `now_ns`. The raw
    /// index counts LIFETIME hosts (never pruned on unblock), so without
    /// this a cooled-off /64 with 60 historical members plus a tiny fresh
    /// burst (5 hosts, 100 events) passes the dual gate and batch-blocks
    /// ~55 innocent hosts. O(members) per call — acceptable: gates run on
    /// flush cadence, subnets are small.
    pub fn subnet_member_count_windowed(&self, key: SubnetKey, window_ns: u64, now_ns: u64) -> u64 {
        // B2-16: snapshot the member IPs and RELEASE the index guard before
        // touching `inner`. Holding the index read lock while taking an inner
        // shard lock inverts the remove/evict order (inner shard -> index
        // write) and can deadlock. The snapshot is a bounded copy per call.
        let members: Vec<IpAddr> = match self.subnet_index.get(&key) {
            Some(ips) => ips.iter().copied().collect(),
            None => return 0,
        };
        members
            .iter()
            .filter(|ip| {
                self.inner.get(*ip).is_some_and(|v| {
                    let ls = match &v.value().value {
                        Value::IpRecord(rec) => rec.last_seen_ns,
                        _ => 0,
                    };
                    member_within_window(ls, now_ns, window_ns)
                })
            })
            .count() as u64
    }

    /// A-009: add IP to the reverse index ONLY while its primary Store record
    /// is live, serialized against removal by holding the inner shard read
    /// guard across the index update. Removal/eviction holds the inner shard
    /// write guard and then updates the index (lock order inner -> index);
    /// this matches that order, so a delayed writer either indexes before the
    /// eviction removes the membership, or observes the record gone and skips.
    /// No ghost membership can survive an eviction.
    pub fn index_subnet_if_present(&self, ip_key: IpAddr, subnet_key: Option<SubnetKey>) {
        let Some(sk) = subnet_key else { return };
        let Some(record) = self.inner.get(&ip_key) else {
            return;
        };
        if record.is_expired() {
            return;
        }
        // Inner shard guard is still held: same shard as remove()/evict().
        self.update_subnet_index(ip_key, Some(sk), false);
    }

    /// Update the reverse index for subnet lookups. Call after inserting/updating an IP record.
    pub const MAX_SUBNET_INDEX_KEYS: usize = 131_072;

    pub fn update_subnet_index(
        &self,
        ip_key: IpAddr,
        subnet_key: Option<SubnetKey>,
        is_removal: bool,
    ) {
        let Some(sk) = subnet_key else { return };

        if is_removal {
            // P0 fix: the old path cloned the inner DashSet
            // (DashSet::clone is a DEEP clone, not an Arc handle), removed the
            // IP from the throwaway copy, and emptiness-tested the copy too.
            // The real index entry was NEVER modified — every evicted/unblocked
            // IP leaked into subnet_index forever, and subnet batch-block kept
            // returning dead hosts for subnet batch-block. Removal is now a
            // conditional remove_if on the live entry: removes the IP, drops
            // the subnet key only if the set went empty, and a concurrent
            // insert into the same set makes the predicate false so the key
            // stays. One shard lock per step, no TOCTOU.
            use dashmap::mapref::entry::Entry;
            if let Entry::Occupied(mut e) = self.subnet_index.entry(sk) {
                e.get_mut().remove(&ip_key);
                if e.get().is_empty() {
                    e.remove(); // consumes the entry; shard lock held throughout
                    // F-19: keep the ceiling counter in step with the map.
                    let _ = self.subnet_index_len.try_update(
                        std::sync::atomic::Ordering::SeqCst,
                        std::sync::atomic::Ordering::SeqCst,
                        |n| Some(n.saturating_sub(1)),
                    );
                }
            }
        } else {
            // Hard cardinality ceiling: IPv6 prefix hopping can manufacture an
            // unbounded number of /64 keys. Detection continues to operate, but
            // the reverse index refuses new keys once bounded capacity is reached.
            // F-18: reserve capacity and create the entry under ONE shard lock;
            // two workers that both saw `!contains_key` used to reserve twice
            // for a single map entry.
            use dashmap::mapref::entry::Entry;
            match self.subnet_index.entry(sk) {
                Entry::Occupied(mut e) => {
                    e.get_mut().insert(ip_key);
                }
                Entry::Vacant(v) => {
                    if self
                        .subnet_index_len
                        .try_update(
                            std::sync::atomic::Ordering::SeqCst,
                            std::sync::atomic::Ordering::SeqCst,
                            |n| (n < Self::MAX_SUBNET_INDEX_KEYS).then_some(n + 1),
                        )
                        .is_err()
                    {
                        // B2-10: surface the blind spot (full index refuses new
                        // subnets) instead of dropping the key silently.
                        self.subnet_index_ceiling_hits
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        return;
                    }
                    v.insert(std::collections::HashSet::with_hasher(
                        ahash::RandomState::new(),
                    ))
                    .insert(ip_key);
                }
            }
        }
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use std::net::IpAddr;

    /// F-016: the window is fixed, not reset by inactivity.
    #[test]
    fn continuous_traffic_still_expires_the_window() {
        let store = Store::new(4);
        let key = crate::subnet_key_u128("198.51.100.1".parse::<IpAddr>().unwrap()).unwrap();
        let net = IpNetwork::new("198.51.100.1".parse().unwrap(), 24).unwrap();
        let start = 1_000_000_000u64;
        store.merge_subnet_window(key, net, 10, None, start);
        store.merge_subnet_window(key, net, 10, None, start + 1_000_000_000);
        store.merge_subnet_window(key, net, 10, None, start + 2_000_000_000);
        store.merge_subnet_window(key, net, 10, None, start + 3_000_000_000);
        // 4 s window: the fifth update lands in a fresh window.
        store.merge_subnet_window(key, net, 10, None, start + 4_000_000_000);
        let rec = store.subnet_table().get(&key).unwrap();
        assert_eq!(rec.total_rps, 10, "previous window must have been reset");
    }

    /// F-021: fresh subnet keys are refused once the hard ceiling is reached.
    #[test]
    fn subnet_table_hard_caps_fresh_keys() {
        let store = Store::new(16);
        let ip = |i: usize| {
            IpAddr::V4(std::net::Ipv4Addr::new(
                (i & 0xff) as u8,
                ((i >> 8) & 0xff) as u8,
                ((i >> 16) & 0xff) as u8,
                1,
            ))
        };
        for i in 0..Store::MAX_SUBNET_TABLE_KEYS {
            let a = ip(i);
            store.merge_subnet_window(
                crate::subnet_key_u128(a).unwrap(),
                IpNetwork::new(a, 24).unwrap(),
                1,
                None,
                1_000_000_000,
            );
        }
        assert_eq!(store.subnet_table().len(), Store::MAX_SUBNET_TABLE_KEYS);
        let extra = ip(Store::MAX_SUBNET_TABLE_KEYS);
        store.merge_subnet_window(
            crate::subnet_key_u128(extra).unwrap(),
            IpNetwork::new(extra, 24).unwrap(),
            1,
            None,
            1_000_000_000,
        );
        assert_eq!(
            store.subnet_table().len(),
            Store::MAX_SUBNET_TABLE_KEYS,
            "admission must be refused at the ceiling"
        );
        assert_eq!(
            store
                .subnet_table_counter()
                .load(std::sync::atomic::Ordering::Relaxed),
            Store::MAX_SUBNET_TABLE_KEYS
        );
    }

    /// B2-10: reaching the subnet-index cardinality ceiling refuses new keys
    /// (fail-safe) but must surface the blind spot, not drop it silently.
    #[test]
    fn subnet_index_ceiling_is_surfaced_not_silent() {
        let store = Store::new(4);
        for i in 0..Store::MAX_SUBNET_INDEX_KEYS as u128 {
            store.update_subnet_index(
                std::net::IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0001u32)),
                Some(i + 1),
                false,
            );
        }
        assert_eq!(
            store
                .subnet_index_len
                .load(std::sync::atomic::Ordering::Relaxed),
            Store::MAX_SUBNET_INDEX_KEYS,
            "index must be full at the ceiling"
        );
        // One more distinct key is refused and counted.
        store.update_subnet_index(
            std::net::IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0002u32)),
            Some(Store::MAX_SUBNET_INDEX_KEYS as u128 + 1),
            false,
        );
        assert_eq!(
            store
                .subnet_index_ceiling_hits
                .load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the refused key must be counted, not dropped silently"
        );
    }

    /// A-010: freshness window boundaries — future timestamps are never fresh.
    #[test]
    fn member_freshness_rejects_future_timestamps() {
        use super::member_within_window;
        const W: u64 = 1_000;
        let now = 10_000u64;
        assert!(member_within_window(now, now, W), "age zero");
        assert!(member_within_window(now - 1, now, W), "just inside");
        assert!(member_within_window(now - W, now, W), "exactly at boundary");
        assert!(
            !member_within_window(now - W - 1, now, W),
            "older than window"
        );
        assert!(
            !member_within_window(now + 1, now, W),
            "slightly future is not fresh"
        );
        // Forward wall-clock step then backward correction: timestamps left
        // far in the future stay rejected until the clock catches up.
        let future = now + 3_600_000_000_000;
        assert!(!member_within_window(future, now, W));
        assert!(!member_within_window(u64::MAX / 2, now, W));
        assert!(member_within_window(future, future + 10, W));
    }

    /// A-009: a delayed reverse-index insertion after eviction must leave no
    /// ghost; a live record gets its membership.
    #[test]
    fn delayed_index_insert_after_eviction_leaves_no_ghost() {
        let store = Store::new(4);
        let ip: std::net::IpAddr = "198.51.100.9".parse().unwrap();
        let sk = crate::subnet_key_u128(ip).unwrap();
        // 1) Primary published, then evicted before the index write resumes.
        store
            .insert(ip, Value::Counter(1), None, 1024 * 1024)
            .unwrap();
        store.remove(&ip);
        store.index_subnet_if_present(ip, Some(sk));
        assert_eq!(store.subnet_member_count(sk), 0, "ghost membership");
        assert_eq!(
            store
                .subnet_index_len
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "ghost subnet key leaked into the index"
        );
        // 2) Live record: membership is added.
        store
            .insert(ip, Value::Counter(1), None, 1024 * 1024)
            .unwrap();
        store.index_subnet_if_present(ip, Some(sk));
        assert_eq!(store.subnet_member_count(sk), 1);
        // 3) Eviction of that live record clears the membership (no ghost).
        store.remove(&ip);
        assert_eq!(store.subnet_member_count(sk), 0);
        // 4) Expired primary reads as absent: no membership.
        store
            .insert(ip, Value::Counter(1), Some(0), 1024 * 1024)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.index_subnet_if_present(ip, Some(sk));
        assert_eq!(store.subnet_member_count(sk), 0);
    }

    /// A-003: the reverse index must keep 0.0.0.0/24 and ::/64 membership
    /// disjoint (hosts 0.0.0.1 and ::1 are both valid inputs).
    #[test]
    fn subnet_index_zero_prefix_families_are_disjoint() {
        let store = Store::new(4);
        let v4: std::net::IpAddr = "0.0.0.1".parse().unwrap();
        let v6: std::net::IpAddr = "::1".parse().unwrap();
        let k4 = crate::subnet_key_u128(v4).unwrap();
        let k6 = crate::subnet_key_u128(v6).unwrap();
        assert_ne!(k4, k6);
        store.update_subnet_index(v4, Some(k4), false);
        store.update_subnet_index(v6, Some(k6), false);
        assert_eq!(store.subnet_member_count(k4), 1, "v4 membership");
        assert_eq!(store.subnet_member_count(k6), 1, "v6 membership");
        assert_eq!(
            store
                .subnet_index_len
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
    }
}
