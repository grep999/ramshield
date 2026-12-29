//! Property-based fuzz harness for CGNAT rule table.
//! Run: `cargo test -p ramshield-cgnat --test fuzz`
//!
//! Targets:
//! 1. `CgnatGuard::classify_subnet` with adversarial subnet IP + host_count + rate — always produces u8 (0-3) classification and never panics.
//! 2. `CgnatGuard::is_shared_infrastructure(ip)` — always returns bool, never panics.
//! 3. Constant `FLAG_SHARED_INFRA == 1u8`.

use proptest::prelude::*;
use ramshield_cgnat::CgnatGuard;

/// Arbitrary IP generator (V4 or V6, unspecified, loopback, private, etc.).
fn arbitrary_ip() -> impl Strategy<Value = std::net::IpAddr> {
    proptest::collection::vec(any::<u8>(), 0..16).prop_map(|bytes| {
        if bytes.len() == 4 {
            let mut octets = [0u8; 4];
            octets.copy_from_slice(&bytes[..4]);
            std::net::IpAddr::V4(std::net::Ipv4Addr::from(octets))
        } else {
            let mut octets = [0u8; 16];
            let len = bytes.len().min(16);
            octets[..len].copy_from_slice(&bytes[..len]);
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(octets))
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// classify_subnet with adversarial inputs — never panic, always produce a u8 result.
    #[test]
    fn classify_subnet_never_panics(ip in arbitrary_ip(), host_count in 0u64..1_000_000u64, rate in 0u64..1_000_000u64) {
        let guard = CgnatGuard::new();
        let tier = guard.classify_subnet(ip, host_count, rate);
        prop_assert!(tier <= 3, "tier {} out of 0-3 range", tier);
    }

    /// is_shared_infrastructure with arbitrary IPs — always return a bool, never panic.
    #[test]
    fn is_shared_infrastructure_never_panics(ip in arbitrary_ip()) {
        let _ = CgnatGuard::is_shared_infrastructure(ip);
    }
}

#[test]
fn flag_shared_infrastructure_constant() {
    assert_eq!(ramshield_cgnat::FLAG_SHARED_INFRA, 1u8);
}

#[test]
fn shared_infrastructure_boundaries() {
    let shared = |s: &str| CgnatGuard::is_shared_infrastructure(s.parse().unwrap());
    assert!(shared("100.64.0.1"));
    assert!(shared("100.127.255.254"));
    assert!(!shared("100.128.0.1"));
    assert!(!shared("8.8.8.8"));
}
