pub mod command;
pub mod error;
pub mod events;
pub mod ip_network;

pub use command::{EnforceAction, EnforceCommand, EnforceResult, EnforcementError};
pub use error::{BlockReason, Durability, Result, RsError};
pub use events::{
    BlockDecision, ConnectionEvent, Http2Telemetry, HttpMethod, HttpVersion, L7Metadata,
};
pub use ip_network::IpNetwork;

// Enforcement provenance: external/community reputation is not an authoritative source.
pub use command::EvidenceSource;

/// Current wall-clock time in UNIX-epoch nanoseconds (0 before the epoch).
/// Single source for every producer that stamps a wall-clock ns value, so the
/// epoch-ns domain has exactly one implementation across crates.
pub fn unix_now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Canonicalize an IP for v4-mapped comparison: `::ffff:a.b.c.d` → `a.b.c.d`
/// (RFC 4291 §2.7). Shared by the XDP projection and the userspace CIDR set
/// so a mapped address and its v4 form resolve to the same key.
pub fn canonical_ip(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(std::net::IpAddr::V4)
            .unwrap_or(std::net::IpAddr::V6(v6)),
        other => other,
    }
}
