//! `[discovery]` — service telemetry assessment subsystem (F-05 functionalization).
//!
//! Disabled by default: when `enabled = false` (the default and the production
//! baseline), no discovery thread is spawned, no events are tapped, and the
//! `ramshield-discovery` crate stays inert. The crate's own identity invariant
//! is honored by construction: service identity comes only from the telemetry
//! producer's `l7.host_hash` (a producer-declared stable hash), never derived
//! from IP addresses or ports.

use ramshield_discovery::DEFAULT_METRIC_MEMORY_BYTES;
use serde::{Deserialize, Serialize};

fn default_data_path() -> String {
    "state/discovery.json".to_string()
}

fn default_observation_days() -> u16 {
    90
}

fn default_max_ports_per_hour() -> usize {
    64
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiscoveryConfig {
    /// Master switch. `false` keeps the subsystem fully inert.
    #[serde(default)]
    pub enabled: bool,
    /// Persistence path for discovery state (relative to the working dir
    /// unless absolute). Written atomically on each sealed window.
    #[serde(default = "default_data_path")]
    pub data_path: String,
    /// Retention horizon for hourly observation buckets. The crate validates
    /// `1..=365`; note the default 2 GiB memory budget only covers ~90 days
    /// (`Discovery::open` rejects larger horizons at the default budget).
    #[serde(default = "default_observation_days")]
    pub observation_days: u16,
    /// Per-hour distinct-port cap retained per service profile.
    #[serde(default = "default_max_ports_per_hour")]
    pub max_ports_per_hour: usize,
    /// Hard ceiling on worst-case retained metric-profile memory (AUD-018).
    #[serde(default = "default_metric_memory_bytes")]
    pub max_metric_memory_bytes: usize,
}

fn default_metric_memory_bytes() -> usize {
    DEFAULT_METRIC_MEMORY_BYTES
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            data_path: default_data_path(),
            observation_days: default_observation_days(),
            max_ports_per_hour: default_max_ports_per_hour(),
            max_metric_memory_bytes: default_metric_memory_bytes(),
        }
    }
}
