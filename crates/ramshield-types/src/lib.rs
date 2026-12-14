pub mod command;
pub mod error;
pub mod events;
pub mod ip_network;

pub use command::{EnforceAction, EnforceCommand, EnforceResult, EnforcementError};
pub use error::{BlockReason, Durability, Result, RsError};
pub use events::{ConnectionEvent, Http2Telemetry, HttpMethod, HttpVersion, L7Metadata};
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

/// F-55 (infra audit 2026-12-14): the local-interface half of the protected
/// set, captured once at boot by every block emitter's owner process. Stored
/// here (shared crate) so detection AND forecasting guards consult the same
/// floor; `api_set_config` hot-reload replaces `engine.protected_ips`
/// wholesale and must not be able to drop it.
static PROTECTED_FLOOR: std::sync::OnceLock<Vec<std::net::IpAddr>> = std::sync::OnceLock::new();

/// Boot-only: record the local interface addresses as the protected floor.
/// A no-op when `ips` is empty (an empty set must NOT seal the floor —
/// getifaddrs failure would otherwise lock in zero protection) and when a
/// floor is already set (immutable for the process lifetime).
pub fn set_protected_floor(ips: Vec<std::net::IpAddr>) {
    if ips.is_empty() {
        return;
    }
    let _ = PROTECTED_FLOOR.set(ips);
}

/// Is `ip` covered by the boot-time protected floor? Canonicalizes both
/// sides (v4-mapped forms resolve to their v4 address).
pub fn in_protected_floor(ip: std::net::IpAddr) -> bool {
    let c = canonical_ip(ip);
    PROTECTED_FLOOR
        .get()
        .map(|v| v.iter().any(|p| canonical_ip(*p) == c))
        .unwrap_or(false)
}

/// Does the prefix cover any protected address (boot floor ∪ loopback)?
/// Used by CIDR block emitters: a prefix block that contains a host
/// address would drop the host's own traffic in the kernel LPM map.
pub fn cidr_covers_protected(net: &IpNetwork) -> bool {
    if net.contains(std::net::IpAddr::from([127, 0, 0, 1]))
        || net.contains(std::net::IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]))
    {
        return true;
    }
    PROTECTED_FLOOR
        .get()
        .map(|v| v.iter().any(|p| net.contains(canonical_ip(*p))))
        .unwrap_or(false)
}
