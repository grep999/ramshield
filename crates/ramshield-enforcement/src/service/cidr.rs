use crate::*;

impl EnforcementService {
    pub fn remove_restored_cidr(&mut self, network: IpNetwork) {
        self.store.remove_active_cidr(&network);
        self.cidr_expirations.remove(&network);
        if let Some(shared) = &self.checkpoint_shared {
            shared.remove_cidr_expiration(&network);
        }
        if let Err(e) = self.xdp.apply_cidr_unblock(network, Uuid::new_v4()) {
            warn!(cidr=?network, "WAL CIDR restore: userspace removed, XDP unblock failed: {}", e);
        }
    }

    pub fn restore_cidr_blocks(&mut self, pairs: impl IntoIterator<Item = (IpNetwork, u64)>) {
        for (network, remaining_secs) in pairs {
            // Chat-review hardening (hive 3d7bbce8): call-site discipline is not
            // a guard. The only caller (boot.rs) is currently trusted, but this
            // site publishes straight into active_cidrs + XDP — check locally so
            // a future caller cannot bypass the F-01 boundary.
            if ramshield_types::cidr_covers_protected(&network)
                || self
                    .protected_ips
                    .iter()
                    .any(|p| network.contains(ramshield_types::canonical_ip(*p)))
            {
                warn!(cidr=?network, "WAL CIDR restore skipped: covers protected address");
                continue;
            }
            // Authoritative state lives in userspace (active_cidrs) regardless
            // of the XDP projection result. XDP failure must not destroy the
            // durable security decision — reconciliation retries later.
            self.store.insert_active_cidr(network);
            let at = Instant::now() + Duration::from_secs(remaining_secs);
            if remaining_secs > 0 {
                self.cidr_expirations.insert(network, at);
                if let Some(shared) = &self.checkpoint_shared {
                    let now_unix_ns = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                    shared.set_cidr_expiration(network, unix_ns_from_instant(at, now_unix_ns));
                }
            } else if let Some(shared) = &self.checkpoint_shared {
                shared.remove_cidr_expiration(&network);
            }
            if let Err(e) = self
                .xdp
                .apply_cidr_block(network, Uuid::new_v4(), remaining_secs)
            {
                warn!(cidr=?network, "WAL CIDR restore: userspace active, XDP apply failed: {}", e);
            }
        }
    }
}
