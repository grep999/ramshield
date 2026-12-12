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
        }
    }
}
