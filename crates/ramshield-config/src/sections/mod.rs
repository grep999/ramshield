//! Per-section configuration structs and their serde defaults.

mod bgp;
mod dashboard;
mod detection;
mod discovery;
mod engine;
mod forecasting;
mod ipc;
mod security;
mod wal;
mod xdp;

pub use bgp::BgpSection;
pub use dashboard::DashboardConfig;
pub use detection::{DetectionConfig, L7Rule};
pub use discovery::DiscoveryConfig;
pub use engine::EngineConfig;
pub use forecasting::ForecastingConfig;
pub use ipc::{IpcConfig, KeyRole, KeyRoleConfig};
pub use security::{
    AutonomousConfig, MeshConfig, NativeIngestConfig, SynproxyConfig, UpstreamConfig,
};
pub use wal::WalConfig;
pub use xdp::XdpConfig;
