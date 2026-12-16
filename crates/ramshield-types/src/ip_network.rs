use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// IP network prefix with configurable CIDR length.
/// Supports both IPv4 and IPv6 with normalized byte order (network byte order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct IpNetwork {
    /// Network address in network byte order (big-endian).
    /// Private (F-010): `new()` is the only way to build a value whose
    /// `prefix_len` is in range for its family. Public fields let any caller
    /// forge /33 and make `contains()` shift by `32 - 33`.
    addr: IpAddr,
    /// CIDR prefix length (0-32 for IPv4, 0-128 for IPv6).
    prefix_len: u8,
}

impl IpNetwork {
    /// Network address in network byte order.
    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    /// CIDR prefix length, guaranteed in range for the address family.
    pub fn prefix_len(&self) -> u8 {
        self.prefix_len
    }
}

/// Deserialize through `new()` instead of deriving, so a hand-crafted frame
/// or an edited WAL record cannot inject an out-of-range prefix (/33, /129).
/// The BPF LPM trie rejects those with EINVAL and the block silently fails
/// open. Wire format is unchanged: `{"addr":..,"prefix_len":..}`.
impl<'de> Deserialize<'de> for IpNetwork {
    fn deserialize<D>(de: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            addr: IpAddr,
            prefix_len: u8,
        }
        let Raw { addr, prefix_len } = Raw::deserialize(de)?;
        Self::new(addr, prefix_len).map_err(serde::de::Error::custom)
    }
}

impl IpNetwork {
    /// Create new IpNetwork, normalizing to network byte order.
    pub fn new(addr: IpAddr, prefix_len: u8) -> Result<Self, &'static str> {
        let max_prefix = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if prefix_len > max_prefix {
            return Err("prefix length exceeds address family maximum");
        }
        let addr = match addr {
            IpAddr::V4(ip) => {
                let bits = u32::from(ip);
                let mask = if prefix_len == 0 {
                    0
                } else {
                    !0u32 << (32 - prefix_len)
                };
                IpAddr::V4(Ipv4Addr::from(bits & mask))
            }
            IpAddr::V6(ip) => {
                let bits = u128::from(ip);
                let mask = if prefix_len == 0 {
                    0
                } else {
                    !0u128 << (128 - prefix_len)
                };
                IpAddr::V6(Ipv6Addr::from(bits & mask))
            }
        };
        Ok(Self { addr, prefix_len })
    }

    /// Create IPv4 /24 network (backward compatible with existing batch logic).
    pub fn ipv4_subnet(ip: Ipv4Addr) -> Self {
        let octets = ip.octets();
        // Normalize: mask last octet to zero (network address)
        let network = Ipv4Addr::new(octets[0], octets[1], octets[2], 0);
        Self {
            addr: IpAddr::V4(network),
            prefix_len: 24,
        }
    }

    /// Create IPv6 /64 network (common subnet size for IPv6).
    pub fn ipv6_subnet(ip: Ipv6Addr) -> Self {
        let octets = ip.octets();
        // Normalize: mask last 64 bits to zero (network address)
        let mut network_octets = [0u8; 16];
        network_octets[..8].copy_from_slice(&octets[..8]);
        let network = Ipv6Addr::from(network_octets);
        Self {
            addr: IpAddr::V6(network),
            prefix_len: 64,
        }
    }

    /// Get the address family (4 or 6).
    pub fn family(&self) -> u8 {
        match self.addr {
            IpAddr::V4(_) => 4,
            IpAddr::V6(_) => 6,
        }
    }

    /// Canonical subnet for any IP: v4 → /24, v6 → /64.
    pub fn of_ip(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => Self::ipv4_subnet(v4),
            IpAddr::V6(v6) => Self::ipv6_subnet(v6),
        }
    }

    /// Check if an IP address is within this network.
    pub fn contains(&self, ip: IpAddr) -> bool {
        if self.family()
            != match ip {
                IpAddr::V4(_) => 4,
                IpAddr::V6(_) => 6,
            }
        {
            return false;
        }

        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(host)) => {
                let net_bits = u32::from(net);
                let host_bits = u32::from(host);
                let mask = if self.prefix_len == 0 {
                    0
                } else {
                    !0u32 << (32 - self.prefix_len)
                };
                (net_bits & mask) == (host_bits & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(host)) => {
                let net_bits = u128::from(net);
                let host_bits = u128::from(host);
                let mask = if self.prefix_len == 0 {
                    0
                } else {
                    !0u128 << (128 - self.prefix_len)
                };
                (net_bits & mask) == (host_bits & mask)
            }
            _ => false,
        }
    }

    /// IPv4-mapped IPv6 → IPv4 canonical form (RFC 4291 §2.7).
    ///
    /// `::ffff:a.b.c.d/len` with `len >= 96` becomes `a.b.c.d/(len-96)`;
    /// anything else (including a mapped prefix with `len < 96`, which spans
    /// more than the mapped range) is returned unchanged. Shared by the XDP
    /// projection and the authoritative userspace CIDR set so insertion,
    /// lookup, recovery and reporting all agree on the same prefix.
    pub fn canonical_v4_mapped(&self) -> IpNetwork {
        if let IpAddr::V6(v6) = self.addr
            && self.prefix_len >= 96
            && let Some(v4) = v6.to_ipv4_mapped()
        {
            return IpNetwork::new(IpAddr::V4(v4), self.prefix_len - 96).unwrap_or(*self);
        }
        *self
    }

    /// Pack network prefix into u128 for use as hash map key.
    /// IPv4: stored in lower 32 bits, IPv6: full 128 bits.
    pub fn pack(&self) -> u128 {
        match self.addr {
            IpAddr::V4(v4) => u128::from(u32::from(v4)),
            IpAddr::V6(v6) => u128::from_be_bytes(v6.octets()),
        }
    }

    /// Unpack from u128 with address family indicator.
    pub fn unpack(packed: u128, family: u8, prefix_len: u8) -> Result<Self, &'static str> {
        match family {
            4 => {
                let octets = (packed as u32).to_be_bytes();
                let addr = IpAddr::V4(Ipv4Addr::from(octets));
                Self::new(addr, prefix_len)
            }
            6 => {
                let octets = packed.to_be_bytes();
                let addr = IpAddr::V6(Ipv6Addr::from(octets));
                Self::new(addr, prefix_len)
            }
            _ => Err("invalid address family"),
        }
    }

    /// Get network prefix bytes for storage/indexing.
    /// IPv4 /24: returns 3 bytes (like legacy [u8; 3]).
    /// IPv6 /64: returns first 8 bytes.
    pub fn prefix_bytes(&self) -> Vec<u8> {
        match self.addr {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                match self.prefix_len {
                    0..=8 => vec![o[0]],
                    9..=16 => vec![o[0], o[1]],
                    17..=24 => vec![o[0], o[1], o[2]],
                    _ => o.to_vec(),
                }
            }
            IpAddr::V6(v6) => {
                let o = v6.octets();
                // Return bytes up to prefix_len / 8 (rounded up)
                let byte_len = (self.prefix_len as usize).div_ceil(8);
                o[..byte_len.min(16)].to_vec()
            }
        }
    }
}

impl fmt::Display for IpNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix_len)
    }
}

/// Parse `"192.0.2.0/24"` or `"2001:db8::/64"` into an `IpNetwork`.
/// Centralised here so the IPC layer and any other caller don't
/// duplicate CIDR parsing rules (prefix validation, address family).
impl FromStr for IpNetwork {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (addr, prefix) = s
            .split_once('/')
            .ok_or("CIDR requires a prefix length (e.g. 10.0.0.0/24)")?;
        let addr: IpAddr = addr.parse().map_err(|_| "invalid IP address in CIDR")?;
        let prefix: u8 = prefix
            .parse()
            .map_err(|_| "prefix length must be a number")?;
        Self::new(addr, prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ipv4_network_creation() {
        let ip = Ipv4Addr::new(192, 168, 1, 100);
        let net = IpNetwork::ipv4_subnet(ip);
        assert_eq!(net.prefix_len, 24);
        assert!(net.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
        assert!(net.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 254))));
        assert!(!net.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 2, 1))));
    }

    #[test]
    fn test_ipv6_network_creation() {
        let ip = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 1, 2, 3, 4);
        let net = IpNetwork::ipv6_subnet(ip);
        assert_eq!(net.prefix_len, 64);
        assert!(net.contains(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1))));
        assert!(!net.contains(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb9, 0, 0, 0, 0, 0, 1))));
    }

    #[test]
    fn test_contains_cross_family() {
        let ipv4_net = IpNetwork::ipv4_subnet(Ipv4Addr::new(10, 0, 0, 1));
        assert!(!ipv4_net.contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    }

    #[test]
    fn test_pack_unpack_ipv4() {
        let net = IpNetwork::ipv4_subnet(Ipv4Addr::new(10, 20, 30, 40));
        let packed = net.pack();
        let unpacked = IpNetwork::unpack(packed, 4, 24).unwrap();
        assert_eq!(net, unpacked);
    }

    #[test]
    fn test_prefix_bytes() {
        let ipv4_net = IpNetwork::new(IpAddr::V4(Ipv4Addr::new(10, 20, 30, 40)), 24).unwrap();
        assert_eq!(ipv4_net.prefix_bytes(), vec![10, 20, 30]);

        let ipv6_net = IpNetwork::new(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
            64,
        )
        .unwrap();
        // 2001:db8::/64 → the first 8 octets in bytes.
        assert_eq!(
            ipv6_net.prefix_bytes(),
            vec![0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0]
        );
    }

    #[test]
    fn test_deserialize_rejects_out_of_range_prefix() {
        // A /33 (IPv4) or /129 (IPv6) deserialized straight into the struct
        // bypassed new()'s validation and reached the BPF LPM trie, where the
        // kernel rejects it with EINVAL and the block silently fails open.
        for bad in [
            r#"{"addr":"192.0.2.1","prefix_len":33}"#,
            r#"{"addr":"2001:db8::1","prefix_len":129}"#,
        ] {
            assert!(
                serde_json::from_str::<IpNetwork>(bad).is_err(),
                "out-of-range prefix must be rejected at deserialization: {bad}"
            );
        }
        // Valid prefixes still round-trip unchanged.
        let ok: IpNetwork =
            serde_json::from_str(r#"{"addr":"10.20.30.0","prefix_len":24}"#).unwrap();
        assert_eq!(ok.prefix_len, 24);
        assert_eq!(ok.addr, "10.20.30.0".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn test_invalid_prefix_length() {
        assert!(IpNetwork::new(IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)), 33).is_err());
        assert!(IpNetwork::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 129).is_err());
    }

    #[test]
    fn test_new_normalizes_ipv4_host_bits() {
        let net = IpNetwork::new(IpAddr::V4(Ipv4Addr::new(10, 20, 30, 40)), 24).unwrap();
        assert_eq!(net.addr, IpAddr::V4(Ipv4Addr::new(10, 20, 30, 0)));
        assert_eq!(net.to_string(), "10.20.30.0/24");
    }

    #[test]
    fn test_new_normalizes_non_byte_aligned_prefix() {
        let net = IpNetwork::new(IpAddr::V4(Ipv4Addr::new(10, 20, 30, 255)), 25).unwrap();
        assert_eq!(net.addr, IpAddr::V4(Ipv4Addr::new(10, 20, 30, 128)));
    }

    #[test]
    fn mapped_cidr_canonical_matches_v4_query() {
        // Cause: the XDP projection canonicalized `::ffff:a.b.c.d/len>=96` to
        // v4, but the userspace set kept the v6 form and `contains()` rejected
        // the v4 query. Effect: status reported not-blocked while XDP dropped.
        let mapped = IpNetwork::new("::ffff:192.0.2.0".parse().unwrap(), 120).unwrap();
        // The original v6 form does NOT contain a v4 query (the bug).
        assert!(!mapped.contains("192.0.2.5".parse().unwrap()));
        // Canonical form does — shared by insertion and lookup.
        let canon = mapped.canonical_v4_mapped();
        assert_eq!(canon.to_string(), "192.0.2.0/24");
        let q = crate::canonical_ip("192.0.2.5".parse().unwrap());
        assert!(canon.contains(q));
        // A mapped prefix with len<96 is NOT a v4 network; unchanged.
        let wide = IpNetwork::new("::ffff:192.0.2.0".parse().unwrap(), 64).unwrap();
        assert_eq!(wide.canonical_v4_mapped().to_string(), wide.to_string());
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    /// F-010: the invariant-bearing fields are private, so the only public
    /// constructors are `new`/`from_str`/deserialize — all of which validate.
    #[test]
    fn invalid_prefix_is_rejected() {
        assert!(IpNetwork::new("192.0.2.0".parse().unwrap(), 33).is_err());
        assert!(IpNetwork::new("2001:db8::".parse().unwrap(), 129).is_err());
        assert!(IpNetwork::new("192.0.2.0".parse().unwrap(), 24).is_ok());
    }
}
