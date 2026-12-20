//! Subnet key helpers: u128 keys shared by detection batch aggregation and
//! storage subnet tables.
//!
//! IPv6 /64 keys are the network-order prefix in the HIGH 64 bits with the
//! host half zeroed (low 64 bits always 0). IPv4 /24 keys carry a family tag
//! (bit 32) above the packed /24 in the low 32 bits:
//!   key_v4 = V4_TAG | (octets[0..2] as /24)
//!   key_v6 = prefix64 << 64
//! The tag keeps every IPv4 key in the low 64 bits with bit 32 set while
//! every IPv6 key has low 64 bits = 0, so the families are disjoint for ALL
//! addresses. Without it, 0.0.0.0/24 (e.g. host 0.0.0.1) and ::/64 (e.g.
//! host ::1) both packed to 0 and contaminated each other's subnet counts
//! (A-003).

use ramshield_types::IpNetwork;
use std::net::IpAddr;

/// Family tag for IPv4 subnets: bit 32 (in the low-64 half where IPv6
/// keys are always zero).
pub const SUBNET_KEY_V4_TAG: u128 = 1 << 32;

/// Pack IPv4 /24 into u128: tag in bit 32, /24 in the low 32 bits.
#[inline]
pub fn subnet_key_v4(octets: [u8; 4]) -> u128 {
    SUBNET_KEY_V4_TAG | u32::from_be_bytes([octets[0], octets[1], octets[2], 0]) as u128
}

/// Pack IPv6 /64 prefix into u128 for subnet-scale counters.
/// Network byte order: first 8 bytes in high bits, host bits zeroed.
#[inline]
pub fn subnet_key_v6(octets: [u8; 16]) -> u128 {
    let full = u128::from_be_bytes(octets);
    // Zero out the lower 64 bits (host part of /64)
    full & 0xFFFF_FFFF_FFFF_FFFF_0000_0000_0000_0000
}

/// Get network key as u128 for both address families (see module docs for
/// the encoding; families are disjoint by construction).
#[inline]
pub fn subnet_key(ip: IpAddr) -> Option<(u128, IpNetwork)> {
    match ip {
        IpAddr::V4(v4) => {
            let net = IpNetwork::ipv4_subnet(v4);
            Some((subnet_key_v4(v4.octets()), net))
        }
        IpAddr::V6(v6) => {
            let net = IpNetwork::ipv6_subnet(v6);
            Some((subnet_key_v6(v6.octets()), net))
        }
    }
}

/// u128 subnet key without metadata (hot path).
#[inline]
pub fn subnet_key_u128(ip: IpAddr) -> Option<u128> {
    match ip {
        IpAddr::V4(v4) => Some(subnet_key_v4(v4.octets())),
        IpAddr::V6(v6) => Some(subnet_key_v6(v6.octets())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4_roundtrip() {
        let ip: IpAddr = "10.20.30.40".parse().unwrap();
        let (key, net) = subnet_key(ip).unwrap();
        assert_eq!(
            key,
            SUBNET_KEY_V4_TAG | (10u32 << 24 | 20 << 16 | 30 << 8) as u128
        );
        assert_eq!(net.prefix_len(), 24);
        assert_eq!(net.to_string(), "10.20.30.0/24");
    }

    #[test]
    fn v6_host_bits_zeroed() {
        let ip: IpAddr = "2001:db8::1".parse().unwrap();
        let (key, net) = subnet_key(ip).unwrap();
        assert_eq!(key & 0xFFFF, 0); // host bits zero
        assert_eq!(net.prefix_len(), 64);
        let k2 = subnet_key_u128(ip).unwrap();
        assert_eq!(key, k2);
    }

    #[test]
    fn families_never_collide() {
        let v4 = subnet_key_u128("1.2.3.4".parse().unwrap()).unwrap();
        let v6 = subnet_key_u128("::102:304".parse().unwrap()).unwrap();
        assert_ne!(v4, v6);
    }

    /// A-003: the zero-prefix families MUST NOT share a key. Hosts 0.0.0.1
    /// and ::1 are valid (non-unspecified) inputs that aggregate before any
    /// unspecified filter; previously both keyed to 0.
    #[test]
    fn zero_prefix_families_are_disjoint() {
        let v4 = subnet_key_u128("0.0.0.1".parse().unwrap()).unwrap();
        let v6 = subnet_key_u128("::1".parse().unwrap()).unwrap();
        assert_eq!(v4, SUBNET_KEY_V4_TAG);
        assert_eq!(v6, 0);
        assert_ne!(v4, v6, "0.0.0.0/24 and ::/64 must not collide");
        // Every IPv4 key has low-64 bit 32 set; every IPv6 key has low 64 =
        // 0. Disjoint sets by construction.
        assert_ne!(v4 & (1 << 32), 0);
        assert_eq!(v6 & 0xFFFF_FFFF_FFFF_FFFF, 0);
        // Stress non-zero v6 prefixes that set the same numeric bit region.
        for s in [
            "::1:0:0:0:0",           // high64 = 0x1
            "2001:db8::",            // common global prefix
            "ffff:ffff:ffff:ffff::", // all-ones high64
        ] {
            let k = subnet_key_u128(s.parse().unwrap()).unwrap();
            assert_eq!(k & 0xFFFF_FFFF_FFFF_FFFF, 0, "{s}");
            assert_ne!(k, v4);
        }
        // Two different v4 /24s stay distinct.
        let a = subnet_key_u128("0.0.0.1".parse().unwrap()).unwrap();
        let b = subnet_key_u128("10.0.0.1".parse().unwrap()).unwrap();
        assert_ne!(a, b);
    }
}
