use crate::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub worker_threads: usize,
    pub ram_limit_mb: usize,
    pub shard_count: usize,
    /// Enforcement tick period (ms). Lower = fresher enforcement, more CPU.
    #[serde(default = "default_enforcement_tick_ms")]
    pub enforcement_tick_ms: u64,
    /// Detection never emits blocks for these addresses. Exact IPs only —
    /// no subnets — so a protected entry can never suppress blocks for an
    /// attacker range. Loopback (127/8, ::1) is always protected in code.
    /// F-55: the engine blocklisted its own veth address under flood.
    #[serde(default)]
    pub protected_ips: Vec<std::net::IpAddr>,
}

fn default_enforcement_tick_ms() -> u64 {
    250
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            worker_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
            ram_limit_mb: 512,
            shard_count: 256,
            enforcement_tick_ms: 250,
            protected_ips: Vec::new(),
        }
    }
}
