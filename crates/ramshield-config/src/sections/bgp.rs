//! `[bgp]` — optional RTBH egress speaker to an upstream peer.
//!
//! Disabled by default. When enabled (and the binary is built with the `bgp`
//! feature), the engine launches a background task that maintains the BGP
//! session and announces an RTBH /32 for every blocked IPv4, withdrawing it
//! when the block clears. It never imports routes or touches the kernel FIB.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgpSection {
    /// Master switch. Off by default; enabling launches the BGP speaker task.
    pub enabled: bool,
    /// Local autonomous system number (RFC 6793: must be non-zero).
    pub local_asn: u16,
    /// Peer (upstream) autonomous system number (must be non-zero).
    pub peer_asn: u16,
    /// Peer IP address to connect to (IPv4).
    pub peer_ip: String,
    /// Peer TCP port (`179` by default).
    pub peer_port: u16,
    /// Local BGP identifier as a unicast IPv4 address (RFC 4271 §4.2, required).
    pub router_id: String,
    /// Hold time seconds (`90` default).
    pub hold_time: u16,
    /// Keepalive seconds (`30` default; `0` derives `hold/3` in the session).
    pub keepalive_time: u16,
    /// Announce RTBH for blocked IPv4s. Off = connect + keepalive only.
    /// F-008: RTBH tells the upstream to discard traffic DESTINED to the
    /// announced /32 — a different policy than RamShield's source-IP blocks.
    /// It therefore never runs without the per-prefix authorization below.
    pub announce_blocks: bool,
    /// F-008: announce a blocked IPv4 ONLY when it falls inside one of these
    /// operator-authorized prefixes. Empty = announce nothing (opt-in).
    #[serde(default)]
    pub announce_prefixes: Vec<String>,
    /// F-008: upper bound on simultaneous announcements (default 1024).
    #[serde(default = "default_max_rtbh_announcements")]
    pub max_rtbh_announcements: usize,
    /// NEXT_HOP carried in RTBH announces (RFC 7999 default "0.0.0.0";
    /// upstreams following RFC 5635 practice set "192.0.2.1").
    #[serde(default = "default_rtbh_next_hop")]
    pub rtbh_next_hop: String,
}

fn default_rtbh_next_hop() -> String {
    "0.0.0.0".to_string()
}

fn default_max_rtbh_announcements() -> usize {
    1024
}

impl Default for BgpSection {
    fn default() -> Self {
        BgpSection {
            enabled: false,
            local_asn: 0,
            peer_asn: 0,
            peer_ip: String::new(),
            peer_port: 179,
            router_id: String::new(),
            hold_time: 90,
            keepalive_time: 30,
            announce_blocks: false,
            announce_prefixes: Vec::new(),
            max_rtbh_announcements: 1024,
            rtbh_next_hop: default_rtbh_next_hop(),
        }
    }
}
