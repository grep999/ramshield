use super::*;

/// Hard ceiling for the shared per-IP pre-aggregation map. Keep this aligned
/// with the default so an accidental or hostile config cannot disable the
/// memory-pressure flush by setting an effectively unbounded size.
const MAX_PRE_AGGS_SIZE: usize = 1_000_000;
/// Forecaster ticks at 1 Hz; cap the seasonal vector to one day of samples.
const MAX_SEASONALITY_PERIOD: usize = 86_400;

impl Config {
    /// Validate configuration with sensible bounds and error messages.
    pub fn validate(&self) -> anyhow::Result<()> {
        self.validate_engine()?;
        self.validate_xdp_and_detection()?;
        self.validate_mesh()?;
        self.validate_protection_features()?;
        self.validate_ipc_forecasting_and_dashboard()?;
        Ok(())
    }
    fn validate_engine(&self) -> anyhow::Result<()> {
        // Engine config validation
        if self.engine.ram_limit_mb < 64 {
            anyhow::bail!("engine.ram_limit_mb must be at least 64 MB");
        }
        if self.engine.shard_count == 0 || !self.engine.shard_count.is_power_of_two() {
            anyhow::bail!("engine.shard_count must be a power of 2");
        }
        if self.engine.worker_threads > 256 {
            anyhow::bail!(
                "engine.worker_threads must be <= 256 (got {})",
                self.engine.worker_threads
            );
        }
        // B-7: enforcement tick bounds. 50 ms keeps the tick from starving the
        // enforcement thread; 10 s is the slowest useful reconcile cadence.
        if !(50..=10_000).contains(&self.engine.enforcement_tick_ms) {
            anyhow::bail!("engine.enforcement_tick_ms must be in 50..=10000");
        }
        // B-10: checkpoint interval bounds.
        if !(10..=86_400).contains(&self.wal.checkpoint_interval_secs) {
            anyhow::bail!("wal.checkpoint_interval_secs must be in 10..=86400");
        }

        Ok(())
    }

    fn validate_xdp_and_detection(&self) -> anyhow::Result<()> {
        // XDP mode validation
        match self.xdp.mode.as_str() {
            "skb" | "drv" | "native" => {}
            other => anyhow::bail!("xdp.mode must be 'skb', 'drv', or 'native' (got '{other}')"),
        }

        // Detection config validation
        if self.detection.rps_threshold == 0 {
            anyhow::bail!("detection.rps_threshold must be > 0");
        }
        if self.detection.promote_min_events == 0 {
            anyhow::bail!("detection.promote_min_events must be > 0");
        }
        // F-034: capacity 0 creates a rendezvous channel; producers use
        // try_send(), so nearly every event would be dropped.
        if self.detection.batch_channel_capacity == 0
            || self.detection.batch_channel_capacity > 1_000_000
        {
            anyhow::bail!("detection.batch_channel_capacity must be between 1 and 1,000,000");
        }
        if !self.detection.relative_factor.is_finite() || self.detection.relative_factor < 1.0 {
            anyhow::bail!("detection.relative_factor must be finite and >= 1.0");
        }
        if !self.detection.relative_floor_rps.is_finite()
            || self.detection.relative_floor_rps <= 0.0
        {
            anyhow::bail!("detection.relative_floor_rps must be finite and > 0");
        }
        if !(1..=u8::MAX as u32).contains(&self.detection.relative_min_samples) {
            anyhow::bail!("detection.relative_min_samples must be in 1..=255");
        }
        if self.detection.relative_min_breaches == 0 {
            anyhow::bail!("detection.relative_min_breaches must be > 0");
        }
        if self.detection.bloom_bits < 100_000 {
            anyhow::bail!(
                "detection.bloom_bits should be at least 100,000 for low false positive rate"
            );
        }
        if self.detection.batch_max_events == 0 || self.detection.batch_max_events > 65536 {
            anyhow::bail!("detection.batch_max_events must be between 1 and 65536");
        }
        if self.detection.batch_window_ms == 0 || self.detection.batch_window_ms > 500 {
            anyhow::bail!("detection.batch_window_ms must be between 1 and 500 ms");
        }
        if self.detection.subnet_window_threshold < 10 {
            anyhow::bail!("detection.subnet_window_threshold should be at least 10");
        }
        if self.detection.subnet_batch_threshold > 254 {
            anyhow::bail!(
                "detection.subnet_batch_threshold must be <= 254 for IPv4 /24 (max unique IPs)"
            );
        }
        if self.detection.subnet_batch_min_events > 10_000 {
            anyhow::bail!("detection.subnet_batch_min_events must be <= 10,000");
        }
        if self.detection.emergency_burst_threshold > 10_000 {
            anyhow::bail!("detection.emergency_burst_threshold must be <= 10,000");
        }
        if self.detection.pre_aggs_flush_interval_ms == 0
            || self.detection.pre_aggs_flush_interval_ms > 60_000
        {
            anyhow::bail!("detection.pre_aggs_flush_interval_ms must be between 1 and 60,000 ms");
        }
        if self.detection.pre_aggs_max_size == 0
            || self.detection.pre_aggs_max_size > MAX_PRE_AGGS_SIZE
        {
            anyhow::bail!("detection.pre_aggs_max_size must be between 1 and {MAX_PRE_AGGS_SIZE}");
        }

        // RS-AUD-008: a zero window/threshold silently disables the mechanism
        // instead of failing config load (zero pulse threshold can never trip
        // the rising-edge condition; a zero pulse window resets every sample).
        if self.detection.rate_window_secs == 0 {
            anyhow::bail!("detection.rate_window_secs must be > 0");
        }
        if self.detection.pulse_window_secs == 0 {
            anyhow::bail!("detection.pulse_window_secs must be > 0");
        }
        if self.detection.pulse_threshold_samples == 0 {
            anyhow::bail!("detection.pulse_threshold_samples must be > 0");
        }

        // L7 detector validation
        if self.detection.l7_rps_threshold == 0 {
            anyhow::bail!("detection.l7_rps_threshold must be > 0");
        }
        if self.detection.l7_http2_min_streams == 0 {
            anyhow::bail!("detection.l7_http2_min_streams must be > 0");
        }
        if self.detection.l7_http2_reset_ratio_pct > 100 {
            anyhow::bail!("detection.l7_http2_reset_ratio_pct must be <= 100");
        }
        if self.detection.l7_block_ttl_secs == 0 {
            anyhow::bail!("detection.l7_block_ttl_secs must be > 0");
        }
        if self.detection.l7_rules.len() > 64 {
            anyhow::bail!("detection.l7_rules must contain at most 64 rules");
        }
        if self.detection.l7_rules.iter().any(|r| r.route_hash == 0) {
            anyhow::bail!("detection.l7_rules.route_hash must be non-zero");
        }
        if self.detection.l7_rules.iter().any(|r| r.max_rps == Some(0)) {
            anyhow::bail!("detection.l7_rules.max_rps must be > 0");
        }
        if self
            .detection
            .l7_rules
            .iter()
            .any(|r| r.max_http2_reset_ratio_pct.is_some_and(|v| v > 100))
        {
            anyhow::bail!("detection.l7_rules.max_http2_reset_ratio_pct must be <= 100");
        }
        if self
            .detection
            .l7_rules
            .iter()
            .any(|r| r.max_latency_us == Some(0))
        {
            anyhow::bail!("detection.l7_rules.max_latency_us must be > 0");
        }
        if self
            .detection
            .l7_rules
            .iter()
            .any(|r| !r.cost_weight.is_finite() || r.cost_weight <= 0.0)
        {
            anyhow::bail!("detection.l7_rules.cost_weight must be finite and > 0");
        }
        if self
            .detection
            .l7_rules
            .iter()
            .any(|r| r.baseline_latency_us == 0)
        {
            anyhow::bail!("detection.l7_rules.baseline_latency_us must be > 0");
        }
        if self
            .detection
            .l7_rules
            .iter()
            .any(|r| r.max_effective_rps == Some(0))
        {
            anyhow::bail!("detection.l7_rules.max_effective_rps must be > 0");
        }

        Ok(())
    }

    fn validate_mesh(&self) -> anyhow::Result<()> {
        if self.mesh.enabled {
            if self.mesh.node_id == 0 {
                anyhow::bail!("mesh.node_id must be non-zero when mesh is enabled");
            }
            if self.mesh.peers.len() > 256 {
                anyhow::bail!("mesh.peers must contain at most 256 peers");
            }
            if self.mesh.peers.iter().any(|p| p.trim().is_empty()) {
                anyhow::bail!("mesh.peers must not contain empty addresses");
            }
            if self.mesh.auth_key.trim().is_empty() {
                anyhow::bail!("mesh.auth_key must be non-empty when mesh is enabled");
            }
            // RS-AUD-001: mesh mutations require durable WAL before CRDT merge.
            // Without WAL, append_mesh_wal returns None and recovery cannot
            // reconstruct the local node's CRDT history (F-INV-013).
            if !self.wal.enabled {
                anyhow::bail!(
                    "wal.enabled must be true when mesh is enabled — mesh mutations require durable WAL before CRDT merge"
                );
            }
            let key = hex::decode(self.mesh.auth_key.trim())
                .map_err(|_| anyhow::anyhow!("mesh.auth_key must be hex"))?;
            let key: [u8; 32] = key.as_slice().try_into().map_err(|_| {
                anyhow::anyhow!(
                    "mesh.auth_key must decode to exactly 32 bytes (Ed25519 signing seed; legacy shared HMAC keys are no longer accepted)"
                )
            })?;
            let local_signing_key = ed25519_dalek::SigningKey::from_bytes(&key);
            if self.mesh.peer_node_ids.len() != self.mesh.peers.len() {
                anyhow::bail!("mesh.peer_node_ids must have one entry per mesh.peers address");
            }
            if self.mesh.peer_auth_keys.len() != self.mesh.peers.len() {
                anyhow::bail!("mesh.peer_auth_keys must have one key per mesh.peers address");
            }
            let mut peer_ids = std::collections::HashSet::new();
            // Identity reuse is checked on the Ed25519 VERIFYING key: a peer
            // must not present the local node's public key (derived from the
            // private seed) or another peer's public key.
            let mut auth_keys = std::collections::HashSet::new();
            auth_keys.insert(local_signing_key.verifying_key().to_bytes().to_vec());
            for (index, peer_id) in self.mesh.peer_node_ids.iter().enumerate() {
                if *peer_id == 0 || *peer_id == self.mesh.node_id {
                    anyhow::bail!(
                        "mesh.peer_node_ids[{index}] must be non-zero and not equal mesh.node_id"
                    );
                }
                if !peer_ids.insert(*peer_id) {
                    anyhow::bail!("mesh.peer_node_ids must be unique");
                }
                let peer_key = hex::decode(self.mesh.peer_auth_keys[index].trim())
                    .map_err(|_| anyhow::anyhow!("mesh.peer_auth_keys[{index}] must be hex"))?;
                let peer_key: [u8; 32] = peer_key.as_slice().try_into().map_err(|_| {
                    anyhow::anyhow!(
                        "mesh.peer_auth_keys[{index}] must decode to exactly 32 bytes (Ed25519 public verification key)"
                    )
                })?;
                ed25519_dalek::VerifyingKey::from_bytes(&peer_key).map_err(|_| {
                    anyhow::anyhow!(
                        "mesh.peer_auth_keys[{index}] is not a valid Ed25519 public verification key"
                    )
                })?;
                if !auth_keys.insert(peer_key.to_vec()) {
                    anyhow::bail!("mesh local and peer authentication keys must all be unique");
                }
            }
        }

        Ok(())
    }

    fn validate_protection_features(&self) -> anyhow::Result<()> {
        if self.xdp.trusted_overlay_cidrs.len() > 256 {
            anyhow::bail!("xdp.trusted_overlay_cidrs must contain at most 256 prefixes");
        }
        if self.autonomous.enabled {
            if !self.xdp.enabled {
                anyhow::bail!("autonomous protection requires xdp.enabled=true");
            }
            if self.xdp.require_native_for_autonomous
                && self.xdp.mode != "drv"
                && self.xdp.mode != "native"
            {
                anyhow::bail!(
                    "autonomous protection requires native/driver XDP (mode=drv or mode=native)"
                );
            }
            if self.autonomous.window_ms == 0 || self.autonomous.window_ms > 1000 {
                anyhow::bail!("autonomous.window_ms must be between 1 and 1000");
            }
            // The kernel budget is an integer packet count per window. A
            // configured pps whose window product is < 1 packet would be
            // silently rounded up to 1 (a 1000x rate inflation at 1ms).
            for (name, pps) in [
                ("syn_pps_per_cpu", self.autonomous.syn_pps_per_cpu),
                ("udp_pps_per_cpu", self.autonomous.udp_pps_per_cpu),
                ("packet_pps_per_cpu", self.autonomous.packet_pps_per_cpu),
            ] {
                if pps != 0 && u128::from(pps) * u128::from(self.autonomous.window_ms) < 1000 {
                    anyhow::bail!(
                        "autonomous.{name}={pps} is not representable with window_ms={} (needs >= {} pps)",
                        self.autonomous.window_ms,
                        (1000u64).div_ceil(self.autonomous.window_ms)
                    );
                }
            }
            if self.autonomous.syn_pps_per_cpu == 0
                && self.autonomous.udp_pps_per_cpu == 0
                && self.autonomous.packet_pps_per_cpu == 0
            {
                anyhow::bail!("autonomous protection requires at least one non-zero packet budget");
            }
        }
        if self.native_ingest.enabled {
            if self.native_ingest.interface.trim().is_empty() {
                anyhow::bail!("native_ingest.interface must not be empty");
            }
            if self.native_ingest.max_events_per_sec == 0 {
                anyhow::bail!("native_ingest.max_events_per_sec must be > 0");
            }
            // RS-AUD-004: the packed per-worker counter reserves 32 bits for
            // the count, so a larger value can never be enforced (it would
            // saturate at u32::MAX). Reject it instead of silently capping.
            if self.native_ingest.max_events_per_sec > u32::MAX as u64 {
                anyhow::bail!(
                    "native_ingest.max_events_per_sec must be <= u32::MAX (the packed counter's 32-bit count)"
                );
            }
        }
        if self.discovery.enabled {
            if self.discovery.data_path.trim().is_empty() {
                anyhow::bail!("discovery.data_path must not be empty");
            }
            if !(1..=365).contains(&self.discovery.observation_days) {
                anyhow::bail!("discovery.observation_days must be within 1..=365");
            }
            if self.discovery.max_ports_per_hour == 0 || self.discovery.max_ports_per_hour > 256 {
                anyhow::bail!("discovery.max_ports_per_hour must be within 1..=256");
            }
            if self.discovery.max_metric_memory_bytes == 0 {
                anyhow::bail!("discovery.max_metric_memory_bytes must be > 0");
            }
        }

        if self.synproxy.enabled {
            if self.synproxy.ports.is_empty() || self.synproxy.ports.len() > 32 {
                anyhow::bail!("synproxy.ports must contain 1..=32 ports");
            }
            if self.synproxy.ports.contains(&0) {
                anyhow::bail!("synproxy.ports must not contain port 0");
            }
            if self.synproxy.mss < 536 {
                anyhow::bail!("synproxy.mss must be >= 536");
            }
            if self.synproxy.wscale > 14 {
                anyhow::bail!("synproxy.wscale must be <= 14");
            }
            if self.synproxy.max_connections_per_source == 0 {
                anyhow::bail!("synproxy.max_connections_per_source must be > 0");
            }
            if self.synproxy.max_connections_total < self.synproxy.max_connections_per_source {
                anyhow::bail!(
                    "synproxy.max_connections_total must be >= max_connections_per_source"
                );
            }
            // B-5: src/engine/synproxy.rs renders the conn_limit sets with a
            // fixed `size 65536`. A larger total would silently under-enforce.
            if self.synproxy.max_connections_total > 65_536 {
                anyhow::bail!(
                    "synproxy.max_connections_total must be <= 65536 (nft conn_limit set size)"
                );
            }
            if self.synproxy.new_connections_per_second == 0
                || self.synproxy.new_connection_burst == 0
                || self.synproxy.new_connections_total_per_second == 0
                || self.synproxy.new_connection_total_burst == 0
            {
                anyhow::bail!("synproxy new-connection rates and bursts must be > 0");
            }
        }
        if self.upstream.enabled {
            if self.upstream.link_capacity_mbps == 0 {
                anyhow::bail!("upstream.link_capacity_mbps must be > 0 when enabled");
            }
            if self.upstream.saturation_pct < 50 || self.upstream.saturation_pct > 99 {
                anyhow::bail!("upstream.saturation_pct must be between 50 and 99");
            }
            if self.upstream.poll_ms < 250 {
                anyhow::bail!("upstream.poll_ms must be >= 250");
            }
            if !matches!(
                self.upstream.bgp_mode.as_str(),
                "none" | "flowspec" | "rtbh"
            ) {
                anyhow::bail!("upstream.bgp_mode must be none, flowspec, or rtbh");
            }
            if self.upstream.bgp_mode != "none"
                && self.upstream.bgp_fifo.as_deref().unwrap_or("").is_empty()
            {
                anyhow::bail!("upstream.bgp_fifo is required when BGP mode is enabled");
            }
            if self.upstream.bgp_mode != "none" {
                let prefix = self.upstream.protected_prefix.as_deref().unwrap_or("").parse::<ramshield_types::IpNetwork>().map_err(|_| anyhow::anyhow!("upstream.protected_prefix must be a valid CIDR when BGP mode is enabled"))?;
                if prefix.prefix_len() == 0 {
                    anyhow::bail!("upstream.protected_prefix must not be /0");
                }
            }
            if self.upstream.bgp_mode == "rtbh" {
                let c = self.upstream.bgp_community.as_deref().unwrap_or("");
                let mut it = c.split(':');
                if it.next().and_then(|v| v.parse::<u32>().ok()).is_none()
                    || it.next().and_then(|v| v.parse::<u32>().ok()).is_none()
                    || it.next().is_some()
                {
                    anyhow::bail!("upstream.bgp_community must be ASN:VALUE");
                }
            }
        }

        Ok(())
    }

    fn validate_ipc_forecasting_and_dashboard(&self) -> anyhow::Result<()> {
        // IPC config validation
        if self.ipc.max_connections == 0 {
            anyhow::bail!("ipc.max_connections must be > 0");
        }
        if self.ipc.max_connections > 1_024 {
            anyhow::bail!("ipc.max_connections should not exceed 1,024");
        }
        // N-2/N-4: the global replay cap must be a real ceiling. 0 would mean
        // "reject everything" and an unbounded value is a memory risk, so both
        // are refused here instead of silently clamped at the call site.
        if let Some(cap) = self.ipc.replay_global_cap
            && (cap == 0 || cap > 1 << 20)
        {
            anyhow::bail!("ipc.replay_global_cap must be in 1..=1048576");
        }
        // B-12: batch cap bounds (a batch is applied in one pass).
        if self.ipc.batch_max == 0 || self.ipc.batch_max > 65_536 {
            anyhow::bail!("ipc.batch_max must be in 1..=65536");
        }
        // B-8: lockout table ceiling bounds.
        if self.dashboard.max_tracked_failures == 0 {
            anyhow::bail!("dashboard.max_tracked_failures must be > 0");
        }
        if let Some(mll) = self.ipc.max_line_length
            && mll < 256
        {
            anyhow::bail!("ipc.max_line_length must be >= 256 bytes or None (default 32MB)");
        }

        // Forecasting config validation
        if self.forecasting.enabled {
            if !self.forecasting.ewma_alpha.is_finite()
                || !(0.0..=1.0).contains(&self.forecasting.ewma_alpha)
            {
                anyhow::bail!("forecasting.ewma_alpha must be finite and in range [0.0, 1.0]");
            }
            if !self.forecasting.hw_beta.is_finite()
                || !(0.0..=1.0).contains(&self.forecasting.hw_beta)
            {
                anyhow::bail!("forecasting.hw_beta must be finite and in range [0.0, 1.0]");
            }
            if !self.forecasting.hw_gamma.is_finite()
                || !(0.0..=1.0).contains(&self.forecasting.hw_gamma)
            {
                anyhow::bail!("forecasting.hw_gamma must be finite and in range [0.0, 1.0]");
            }
            if self.forecasting.seasonality_period == 0
                || self.forecasting.seasonality_period > MAX_SEASONALITY_PERIOD
            {
                anyhow::bail!(
                    "forecasting.seasonality_period must be between 1 and {MAX_SEASONALITY_PERIOD}"
                );
            }
            if !self.forecasting.anomaly_zscore.is_finite() || self.forecasting.anomaly_zscore < 1.0
            {
                anyhow::bail!("forecasting.anomaly_zscore must be finite and at least 1.0");
            }
            if !self.forecasting.min_entropy.is_finite() || self.forecasting.min_entropy < 0.0 {
                anyhow::bail!("forecasting.min_entropy must be finite and >= 0");
            }
        }

        // Dashboard config validation
        if self.dashboard.http_addr.is_empty() {
            anyhow::bail!("dashboard.http_addr must not be empty");
        }
        if self.dashboard.max_password_length < 1024 {
            anyhow::bail!("dashboard.max_password_length should be >= 1024 bytes");
        }
        if self.dashboard.max_login_attempts == 0 {
            anyhow::bail!("dashboard.max_login_attempts must be > 0");
        }

        // Fail-closed: a public bind without credentials is an open admin surface.
        // Loopback (127.0.0.1 / ::1) stays open for local dev.
        if is_public_bind(&self.dashboard.http_addr) && self.dashboard.admin_password_hash.is_none()
        {
            anyhow::bail!(
                "dashboard.http_addr binds a public interface ({}) but admin_password_hash is unset — set the hash or bind 127.0.0.1",
                self.dashboard.http_addr
            );
        }
        // F-033: a malformed PHC string would leave authentication enabled
        // but make every verification fail closed — no operator can log in.
        if let Some(hash) = &self.dashboard.admin_password_hash
            && let Err(error) = argon2::password_hash::PasswordHash::new(hash)
        {
            anyhow::bail!(
                "dashboard.admin_password_hash is not a valid Argon2 PHC string: {error}"
            );
        }
        if is_public_bind(&self.dashboard.http_addr) && !self.dashboard.tls_enabled {
            anyhow::bail!(
                "dashboard.http_addr binds a public interface ({}) without dashboard.tls_enabled=true — bind 127.0.0.1 or place a TLS-terminating proxy in front and set the assertion",
                self.dashboard.http_addr
            );
        }
        if is_public_bind(&self.ipc.tcp_addr) && self.ipc.auth_keys.is_empty() {
            anyhow::bail!(
                "ipc.tcp_addr binds a public interface ({}) but auth_keys is empty — set HMAC keys or bind 127.0.0.1",
                self.ipc.tcp_addr
            );
        }
        // HMAC authenticates; it does not encrypt. A public bind is only
        // allowed when the operator asserts a TLS proxy in front.
        if is_public_bind(&self.ipc.tcp_addr) && !self.ipc.behind_tls_proxy {
            anyhow::bail!(
                "ipc.tcp_addr binds a public interface ({}) without ipc.behind_tls_proxy — bind 127.0.0.1 or set behind_tls_proxy=true after placing a TLS/mTLS proxy in front",
                self.ipc.tcp_addr
            );
        }
        if self.ipc.require_auth && self.ipc.auth_keys.is_empty() {
            anyhow::bail!(
                "ipc.require_auth=true but auth_keys is empty — set HMAC keys or disable require_auth"
            );
        }

        // P1e: validate auth_keys shape (key_id:hex) + PHC hash format,
        // before any IPC server binds with them. No new deps — std hex check.
        let mut auth_key_ids = std::collections::HashSet::new();
        // Well-known default admin key shipped in the baseline config; the
        // installers replace it. Rejected only on a public IPC bind.
        const DEV_KEY_HEX: &str =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for entry in &self.ipc.auth_keys {
            let (id, hex_str) = match entry.split_once(':') {
                Some((k, v)) => (k, v),
                None => ("", entry.as_str()),
            };
            // An entry with no key_id (":hex" or a bare hex blob) passes the hex
            // checks below but parse_ipc_keys rejects it at bind time, which used
            // to leave the listener up with ZERO active keys (silent downgrade to
            // unauthenticated). Fail at validate() instead. Never echo `entry` —
            // for a colon-less entry the whole string IS the secret.
            if id.is_empty() {
                anyhow::bail!(
                    "ipc.auth_keys entries must be `key_id:hex_key` — empty or missing key_id"
                );
            }
            if !auth_key_ids.insert(id.to_string()) {
                anyhow::bail!("ipc.auth_keys contains duplicate key_id '{id}'");
            }
            if hex_str.is_empty() {
                anyhow::bail!("ipc.auth_keys entries must be `key_id:hex_key`");
            }
            if hex_str.len() % 2 != 0 {
                anyhow::bail!("ipc.auth_keys[{id}] has odd-length hex key");
            }
            if hex_str.bytes().any(|b| !b.is_ascii_hexdigit()) {
                anyhow::bail!("ipc.auth_keys[{id}] contains non-hex characters");
            }
            if hex_str.len() < 32 {
                anyhow::bail!("ipc.auth_keys[{id}] hex key must be >= 32 chars (16 bytes)");
            }
            // Reject the well-known default admin key regardless of bind.
            // The shipped baseline config carries this key; the installer replaces it.
            // Running --validate on the raw baseline is not supported — use the installer.
            if hex_str.eq_ignore_ascii_case(DEV_KEY_HEX) {
                anyhow::bail!(
                    "ipc.auth_keys contains the well-known default admin key; generate a new key via the installer"
                );
            }
        }

        // RS-AUD-009: the connection handler is fail-closed — a key with no
        // [[ipc.key_roles]] entry closes every connection before the first
        // request. Validate the full mapping here so the listener cannot bind
        // with keys that are guaranteed to be rejected.
        for role in &self.ipc.key_roles {
            if !auth_key_ids.contains(&role.key_id) {
                anyhow::bail!(
                    "ipc.key_roles references unknown key_id '{}' — not present in ipc.auth_keys",
                    role.key_id
                );
            }
        }
        for id in &auth_key_ids {
            if !self.ipc.key_roles.iter().any(|r| &r.key_id == id) {
                anyhow::bail!(
                    "ipc.auth key {id} has no [[ipc.key_roles]] entry; every key needs an explicit role"
                );
            }
        }

        // F-68: max_line_length already validated above in this fn; the
        // duplicate block here was removed.

        // F-59/A-006: one-day sanity ceiling on upstream.cooldown_secs. The
        // old boot-time `Instant::now() - cooldown` subtraction (which
        // aborted on hosts with uptime < cooldown) is gone — last_signal is
        // Option<Instant> now — so this is a pure config bound.
        if self.upstream.cooldown_secs > 86_400 {
            anyhow::bail!(
                "upstream.cooldown_secs must be <= 86400 (Instant arithmetic would abort at boot)"
            );
        }
        Ok(())
    }

    /// Go-live exposure notes (P1-7): the stack has NO TLS. A public bind
    /// sends admin credentials plaintext and Secure cookies are never set.
    /// validate() still permits it (operator may front a TLS reverse proxy);
    /// these warnings make the exposure visible at startup.
    pub fn exposure_warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        if is_public_bind(&self.dashboard.http_addr) {
            w.push(format!(
                "dashboard.http_addr={} is a public bind and RamShield has no TLS — admin \
                 credentials traverse plaintext and Secure cookies are never set. Bind \
                 127.0.0.1 or front with a TLS reverse proxy.",
                self.dashboard.http_addr
            ));
        }
        if !self.dashboard.tls_enabled && !is_loopback_bind(&self.dashboard.http_addr) {
            w.push(format!(
                "dashboard.http_addr={} binds a non-loopback address over plain HTTP \
                 without TLS. Browsers will silently drop the Secure session cookie \
                 on HTTP for non-loopback origins (RFC 6265bis §5.3), causing \
                 infinite login loops with zero server-side errors. \
                 Set dashboard.tls_enabled=true or front with a TLS reverse proxy.",
                self.dashboard.http_addr
            ));
        }
        if is_public_bind(&self.ipc.tcp_addr) {
            w.push(format!(
                "ipc.tcp_addr={} is a public bind — IPC traffic (incl. HMAC frames) is \
                 plaintext. Bind 127.0.0.1 or front with a TLS reverse proxy.",
                self.ipc.tcp_addr
            ));
        }
        w
    }
}

#[cfg(test)]
mod mesh_peer_identity_tests {
    use super::*;

    fn peer_pubkey_hex(seed: u8) -> String {
        hex::encode(
            ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
                .verifying_key()
                .to_bytes(),
        )
    }

    fn local_pubkey_hex() -> String {
        peer_pubkey_hex(0x11)
    }

    fn configured_mesh() -> Config {
        let mut config = Config::default();
        config.mesh.enabled = true;
        config.mesh.node_id = 1;
        config.mesh.listen_addr = "127.0.0.1:7900".into();
        config.mesh.peers = vec!["127.0.0.1:7901".into()];
        config.mesh.peer_node_ids = vec![2];
        config.mesh.peer_auth_keys = vec![peer_pubkey_hex(0x22)];
        config.mesh.auth_key = "11".repeat(32);
        // Mesh requires durable WAL (validated); enable to reach mesh checks.
        config.wal.enabled = true;
        config
    }

    #[test]
    fn mesh_rejects_short_ed25519_keys() {
        let mut config = configured_mesh();
        config.mesh.auth_key = "11".repeat(16);
        assert!(
            config
                .validate()
                .expect_err("legacy 16-byte HMAC key must be rejected")
                .to_string()
                .contains("exactly 32 bytes")
        );

        let mut config = configured_mesh();
        config.mesh.peer_auth_keys[0] = "22".repeat(16);
        assert!(
            config
                .validate()
                .expect_err("short peer key must be rejected")
                .to_string()
                .contains("exactly 32 bytes")
        );
    }

    #[test]
    fn mesh_rejects_invalid_peer_verifying_key() {
        let invalid = (0u8..=255)
            .map(|b| [b; 32])
            .find(|k| ed25519_dalek::VerifyingKey::from_bytes(k).is_err())
            .expect("a deterministic non-curve key must exist");
        let mut config = configured_mesh();
        config.mesh.peer_auth_keys[0] = hex::encode(invalid);
        assert!(
            config
                .validate()
                .expect_err("non-curve Ed25519 public key must be rejected")
                .to_string()
                .contains("not a valid Ed25519 public verification key")
        );
    }

    #[test]
    fn mesh_accepts_distinct_local_and_peer_keys() {
        configured_mesh()
            .validate()
            .expect("distinct per-node keys should validate");
    }

    #[test]
    fn mesh_debug_redacts_local_and_peer_keys() {
        let config = configured_mesh();
        let rendered = format!("{:?}", config.mesh);
        assert!(!rendered.contains(&config.mesh.auth_key));
        assert!(!rendered.contains(&config.mesh.peer_auth_keys[0]));
        assert!(rendered.contains("[REDACTED"));
    }

    #[test]
    fn mesh_rejects_peer_without_matching_identity_or_key() {
        let mut config = configured_mesh();
        config.mesh.peer_node_ids.clear();
        assert!(
            config
                .validate()
                .expect_err("missing peer identity must fail")
                .to_string()
                .contains("peer_node_ids")
        );

        let mut config = configured_mesh();
        config.mesh.peer_auth_keys[0] = local_pubkey_hex();
        assert!(
            config
                .validate()
                .expect_err("shared key must fail")
                .to_string()
                .contains("keys must all be unique")
        );
    }
}

#[cfg(test)]
mod ipc_key_tests {
    use super::*;

    const DEFAULT_KEY: &str = "k1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn rejects_lowercase_default_key() {
        let mut config = Config::default();
        config.ipc.auth_keys = vec![DEFAULT_KEY.into()];
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_uppercase_default_key() {
        let mut config = Config::default();
        config.ipc.auth_keys =
            vec!["k1:0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF".into()];
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_default_key_even_on_loopback() {
        // Loopback TCP is not protected by filesystem permissions; a local
        // process can connect. The known dev key must be rejected on any bind.
        let mut config = Config::default();
        assert_eq!(config.ipc.tcp_addr, "127.0.0.1:7890");
        config.ipc.auth_keys = vec![DEFAULT_KEY.into()];
        assert!(config.validate().is_err());
    }

    #[test]
    fn accepts_different_key() {
        let mut config = Config::default();
        config.ipc.auth_keys =
            vec!["k2:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567".into()];
        config.ipc.key_roles = vec![KeyRoleConfig {
            key_id: "k2".into(),
            role: KeyRole::Admin,
        }];
        assert!(config.validate().is_ok());
    }
}

#[cfg(test)]
mod wal_mesh_tests {
    use super::*;

    fn mesh_config() -> Config {
        let mut config = Config::default();
        config.mesh.enabled = true;
        config.mesh.node_id = 1;
        config.mesh.listen_addr = "127.0.0.1:7900".into();
        config.mesh.auth_key = "11".repeat(32);
        config
    }

    #[test]
    fn mesh_enabled_requires_wal_enabled() {
        let mut config = mesh_config();
        config.wal.enabled = false;
        assert!(
            config.validate().is_err(),
            "mesh enabled with wal disabled must fail"
        );
        assert!(
            config
                .validate()
                .unwrap_err()
                .to_string()
                .contains("wal.enabled must be true")
        );
    }

    #[test]
    fn mesh_enabled_with_wal_enabled_passes() {
        let mut config = mesh_config();
        config.wal.enabled = true;
        config.validate().expect("mesh+wal should validate");
    }
}
