//! BGP fault injection tests — mirrors mesh_fault_injection.rs pattern.
//!
//! Exercises: session crash/restart, HMAC failure handling, and
//! BgpSession OPEN negotiation/teardown (F-39/40 review: the deleted FSM
//! tests only covered the unused state machine; these cover the live one).

use ramshield_bgp::messages::BgpHeader;
use ramshield_bgp::{BgpConfig, BgpError, verify_hmac};

/// Verify that HMAC verification rejects tampered BGP messages.
#[test]
fn hmac_rejects_tampered_message() {
    let key = b"peer-shared-secret";
    let msg = b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\x00\x13\x04";
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(key).unwrap();
    use hmac::{KeyInit, Mac};
    mac.update(msg);
    let good_tag = mac.finalize().into_bytes();

    // Good tag passes
    assert!(verify_hmac(msg, key, &good_tag).is_ok());

    // Tampered tag fails
    let mut bad_tag = good_tag;
    bad_tag[0] ^= 0xFF;
    assert!(matches!(
        verify_hmac(msg, key, &bad_tag),
        Err(BgpError::HmacFailed)
    ));

    // Wrong key fails
    assert!(matches!(
        verify_hmac(msg, b"wrong-key", &good_tag),
        Err(BgpError::HmacFailed)
    ));

    // Empty key fails gracefully
    assert!(matches!(
        verify_hmac(msg, b"", &good_tag),
        Err(BgpError::HmacFailed)
    ));
}

/// Verify that BgpHeader rejects malformed headers.
#[test]
fn header_rejects_malformed() {
    // Bad marker
    let mut buf = [0u8; 19];
    buf[0..16].copy_from_slice(&[0x00u8; 16]);
    buf[16..18].copy_from_slice(&19u16.to_be_bytes());
    buf[18] = 4;
    assert!(matches!(
        BgpHeader::verify(&buf),
        Err(BgpError::BadMagic(_))
    ));

    // Length too short
    let mut buf2 = [0u8; 19];
    buf2[0..16].copy_from_slice(&[0xFFu8; 16]);
    buf2[16..18].copy_from_slice(&18u16.to_be_bytes()); // < 19
    buf2[18] = 4;
    assert!(matches!(
        BgpHeader::verify(&buf2),
        Err(BgpError::TooShort { .. })
    ));

    // Unknown message type
    let mut buf3 = [0u8; 19];
    buf3[0..16].copy_from_slice(&[0xFFu8; 16]);
    buf3[16..18].copy_from_slice(&19u16.to_be_bytes());
    buf3[18] = 99;
    assert!(matches!(
        BgpHeader::verify(&buf3),
        Err(BgpError::BadType(99))
    ));
}

/// Verify BgpConfig debug redacts the shared key.
#[test]
fn config_debug_redacts_key() {
    let cfg = BgpConfig {
        experimental_peer_shared_key: Some(vec![0xAA, 0xBB, 0xCC]),
        ..Default::default()
    };
    let debug = format!("{cfg:?}");
    assert!(
        debug.contains("[REDACTED]"),
        "key must be redacted: {debug}"
    );
    assert!(
        !debug.contains("170, 187, 204"),
        "key bytes leaked in debug output: {debug}"
    );
}

/// Verify BgpConfig from_toml parses optional fields correctly.
#[test]
fn config_from_toml_parses_optional_fields() {
    let toml_str = r#"
        local_asn = 65001
        peer_asn = 174
        peer_ip = "192.0.2.1"
        router_id = 3221225985
        peer_port = 179
        hold_time = 90
        connect_retry_time = 120
    "#;
    let cfg = BgpConfig::from_toml(toml_str).unwrap();
    assert_eq!(cfg.local_asn, 65001);
    assert_eq!(cfg.peer_asn, 174);
    assert_eq!(cfg.peer_port, 179);
    assert_eq!(cfg.hold_time, 90);
    assert_eq!(cfg.connect_retry_time, 120);
    assert!(cfg.experimental_peer_shared_key.is_none());
}

/// Verify BgpConfig from_toml parses HMAC key.
#[test]
fn config_from_toml_parses_hmac_key() {
    let toml_str = r#"
        local_asn = 65001
        peer_asn = 174
        peer_ip = "192.0.2.1"
        router_id = 3221225985
        experimental_peer_shared_key = "aabbccdd"
    "#;
    let cfg = BgpConfig::from_toml(toml_str).unwrap();
    assert_eq!(
        cfg.experimental_peer_shared_key,
        Some(vec![0xAA, 0xBB, 0xCC, 0xDD])
    );
}

// F-39/40 (independent review): BgpSession is the live state machine. Cover
// its OPEN validation and close path so removal of the unused RFC4271 FSM
// does not leave session establishment untested.
fn open(asn: u16, version: u8, id: u32, hold: u16) -> ramshield_bgp::messages::BgpOpen {
    ramshield_bgp::messages::BgpOpen {
        version,
        my_asn: asn,
        hold_time: hold,
        bgp_id: id,
        opt_params: vec![],
    }
}

#[tokio::test]
async fn session_open_validates_peer_and_negotiates_hold() {
    use ramshield_bgp::BgpSession;
    // Chat-audit batch 6: built via from_config so the session carries a
    // local hold time — BgpSession::new() defaults hold_time to 0, and
    // RFC 4271 §6.2 then (correctly) disables keepalive for ANY OPEN. The
    // negotiation below pins the real 90/30 outcome from_config produces.
    let mut s = BgpSession::from_config(&ramshield_bgp::config::BgpConfig {
        local_asn: 65001,
        peer_asn: 65002,
        peer_ip: "127.0.0.1".parse().unwrap(),
        router_id: 0x0A00_0001, // 10.0.0.1 — distinct from the peer id below
        ..ramshield_bgp::config::BgpConfig::default()
    });
    assert!(!s.is_connected());
    assert!(
        s.validate_open(&open(999, 4, 2, 90)).await.is_err(),
        "ASN mismatch"
    );
    assert!(
        s.validate_open(&open(65002, 5, 2, 90)).await.is_err(),
        "bad version"
    );
    assert!(
        s.validate_open(&open(65002, 4, 0, 90)).await.is_err(),
        "zero BGP id"
    );
    assert!(
        s.validate_open(&open(65002, 4, 2, 1)).await.is_err(),
        "hold < 3"
    );
    assert!(
        s.validate_open(&open(65002, 4, 0x0A00_0001, 90))
            .await
            .is_err(),
        "id collision"
    );
    // Chat-audit batch 6: the accepting case must pin the negotiation, not
    // just is_ok() — the name promises hold/keepalive negotiation.
    assert!(s.validate_open(&open(65002, 4, 2, 90)).await.is_ok());
    // hold_time itself is private; the derived keepalive pins it exactly:
    // 90/3 = 30 only if the OPEN's 90 was accepted.
    assert_eq!(
        s.negotiated_keepalive(),
        30,
        "keepalive must be hold/3 of the negotiated 90"
    );
    // Note: validate_open is the state-machine step only — connectivity is
    // set by the TCP establish path, so is_connected is NOT asserted here.
    s.close().await;
    assert!(!s.is_connected());
}

#[tokio::test]
async fn session_open_zero_hold_disables_keepalive() {
    use ramshield_bgp::BgpSession;
    let mut s = BgpSession::new_with_router_id(
        65001,
        65002,
        "127.0.0.1".parse().unwrap(),
        179,
        "0.0.0.1".parse().unwrap(),
    );
    assert!(s.validate_open(&open(65002, 4, 2, 0)).await.is_ok());
    assert_eq!(s.negotiated_keepalive(), 0);
}
