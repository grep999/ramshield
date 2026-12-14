use ramshield_bgp::BgpConfig;
use ramshield_bgp::BgpError;
use ramshield_bgp::attributes::{PathAttr, PathAttrType, communities, encode_community};
use ramshield_bgp::flowspec::{
    FlowComponent, FlowComponentType, FlowOperator, FlowPair, FlowSpecNLRI,
};
use ramshield_bgp::fsm::{BgpEvent, BgpFsm, BgpState, TransitionAction};
use ramshield_bgp::messages::{BgpHeader, BgpMsgType};
use ramshield_bgp::rtbh::{announce_rtbh, verify_rtbh_communities};

// Helper: default equality operator (1-octet value)
fn default_op() -> FlowOperator {
    FlowOperator::default()
}

#[test]
fn test_flow_component_encode_decode_operator() {
    // RFC 8955 Figure 2 numeric operator:
    //   e(0x80) a(0x40) len(bits 5-4) 0(0x08) lt(0x04) gt(0x02) eq(0x01)
    let eq1 = FlowOperator::default(); // equality, 1 octet
    assert_eq!(eq1.encode(FlowComponentType::Port, false), 0x01);

    // equality + 2-octet value, end-of-list set
    let eq2 = FlowOperator {
        operand_len: 2,
        ..FlowOperator::default()
    };
    assert_eq!(
        eq2.encode(FlowComponentType::Port, true),
        0x80 | 0x10 | 0x01
    );
    assert_eq!(eq2.encode(FlowComponentType::Port, false), 0x10 | 0x01);

    // bitmask (RFC 8955 Figure 3): not(0x02) + match(0x01), 1 octet
    let bm = FlowOperator {
        not: true,
        mask: true,
        ..FlowOperator::default()
    };
    assert_eq!(bm.encode(FlowComponentType::TcpFlags, false), 0x03);

    // decode recovers both forms
    let (d, eol) = FlowOperator::decode(eq2.encode(FlowComponentType::Port, true), false);
    assert!(eol);
    assert_eq!(d.operand_len, 2);
    assert!(d.equality);
    let (d2, _) = FlowOperator::decode(bm.encode(FlowComponentType::TcpFlags, false), true);
    assert!(d2.not && d2.mask);
}

#[test]
fn test_flow_component_roundtrip() {
    // Type 1 DestPrefix carries <prefix_len, prefix_octets>: no length octet
    // and no operator octet (RFC 8955 4.2.2.1).
    let comp = FlowComponent {
        comp_type: FlowComponentType::DestPrefix,
        pairs: vec![FlowPair {
            operator: FlowOperator::default(),
            value: vec![24, 10, 0, 0],
        }],
    };
    let encoded = comp.encode();
    assert_eq!(encoded, vec![0x01, 24, 10, 0, 0]);
    let (decoded, used) = FlowComponent::decode(&encoded).unwrap();
    assert_eq!(used, encoded.len());
    assert_eq!(decoded, comp);
}

#[test]
fn test_flowspec_nlri_ordering() {
    // Valid: DestPrefix(1) < IpProtocol(3) < SourcePort(6)
    let valid = FlowSpecNLRI {
        components: vec![
            FlowComponent {
                comp_type: FlowComponentType::DestPrefix,
                pairs: vec![FlowPair {
                    operator: default_op(),
                    value: vec![24, 10, 0, 0],
                }],
            },
            FlowComponent {
                comp_type: FlowComponentType::IpProtocol,
                pairs: vec![FlowPair {
                    operator: default_op(),
                    value: vec![17],
                }],
            },
            FlowComponent {
                comp_type: FlowComponentType::SourcePort,
                pairs: vec![FlowPair {
                    operator: FlowOperator {
                        operand_len: 2,
                        ..FlowOperator::default()
                    },
                    value: vec![0, 53],
                }],
            },
        ],
    };
    assert!(valid.encode().is_ok());

    // Invalid: IpProtocol(3) before DestPrefix(1)
    let invalid = FlowSpecNLRI {
        components: vec![
            FlowComponent {
                comp_type: FlowComponentType::IpProtocol,
                pairs: vec![FlowPair {
                    operator: default_op(),
                    value: vec![17],
                }],
            },
            FlowComponent {
                comp_type: FlowComponentType::DestPrefix,
                pairs: vec![FlowPair {
                    operator: default_op(),
                    value: vec![24, 10, 0, 0],
                }],
            },
        ],
    };
    assert!(matches!(
        invalid.encode().err(),
        Some(BgpError::ComponentOrdering)
    ));

    // Invalid: same type twice
    let dup = FlowSpecNLRI {
        components: vec![
            FlowComponent {
                comp_type: FlowComponentType::DestPrefix,
                pairs: vec![FlowPair {
                    operator: default_op(),
                    value: vec![24, 10, 0, 0],
                }],
            },
            FlowComponent {
                comp_type: FlowComponentType::DestPrefix,
                pairs: vec![FlowPair {
                    operator: default_op(),
                    value: vec![24, 10, 0, 1],
                }],
            },
        ],
    };
    assert!(matches!(
        dup.encode().err(),
        Some(BgpError::ComponentOrdering)
    ));
}

#[test]
fn test_rtbh_announce_carries_standard_communities() {
    let bh = encode_community(communities::BLACKHOLE.0, communities::BLACKHOLE.1);
    let ne = encode_community(communities::NO_EXPORT.0, communities::NO_EXPORT.1);
    assert_eq!(bh, [0xFF, 0xFF, 0x02, 0x9A]);
    assert_eq!(ne, [0xFF, 0xFF, 0xFF, 0x01]);

    // The announced UPDATE must carry the 4-octet standard communities, not
    // malformed 8-octet extended communities (RFC 7999).
    let update = announce_rtbh("198.51.100.1", 65001, 65002).unwrap();
    let attr_len = u16::from_be_bytes([update[21], update[22]]) as usize;
    let mut attrs = &update[23..23 + attr_len];
    let mut found: Option<Vec<u8>> = None;
    while !attrs.is_empty() {
        let (attr, used) = PathAttr::decode(attrs).unwrap();
        attrs = &attrs[used..];
        if attr.attr_type == PathAttrType::Community {
            found = Some(attr.value);
        }
    }
    let value = found.expect("COMMUNITY attribute present in RTBH UPDATE");
    assert_eq!(value, [bh.as_slice(), ne.as_slice()].concat());
    let parsed: Vec<Vec<u8>> = value.chunks(4).map(|c| c.to_vec()).collect();
    assert!(verify_rtbh_communities(&parsed));
}

#[test]
fn test_rtbh_announce() {
    let update = announce_rtbh("198.51.100.1", 65001, 65002).unwrap();
    // marker + length + type + withdrawn + attr_len + attrs
    assert!(update.len() > 23);
    assert_eq!(&update[0..16], &[0xFFu8; 16]);
    assert_eq!(update[18], 2, "UPDATE type");
    let length = u16::from_be_bytes([update[16], update[17]]) as usize;
    assert_eq!(length, update.len(), "BGP header length matches buffer");
    let withdrawn = u16::from_be_bytes([update[19], update[20]]);
    assert_eq!(withdrawn, 0, "no withdrawn routes");
    let attr_len = u16::from_be_bytes([update[21], update[22]]) as usize;
    // B2-14: legacy NLRI field carries the /32 after the path attributes.
    assert_eq!(attr_len, update.len() - 23 - 5, "path attr length matches");
    let mut offset = 23;
    let end = 23 + attr_len;
    let mut codes = Vec::new();
    while offset < end {
        let (attr, used) = PathAttr::decode(&update[offset..end]).unwrap();
        offset += used;
        codes.push(attr.attr_type.code());
    }
    assert_eq!(offset, end, "attributes end exactly at total length");
    assert!(codes.contains(&1), "ORIGIN is well-known mandatory");
    assert!(codes.contains(&2), "AS_PATH is well-known mandatory");
    // /32 prefix in the legacy NLRI field (not MP_REACH).
    assert_eq!(&update[end..], &[32, 198, 51, 100, 1], "legacy NLRI /32");
    // No MP_REACH (type 14) attribute — RTBH is IPv4 unicast default AFI.
    assert!(!codes.contains(&14), "no MP_REACH for RTBH");
    // IPv6 rejected
    assert!(announce_rtbh("2001:db8::1", 65001, 65002).is_err());
}

#[test]
fn test_rtbh_verify_communities() {
    let bh = encode_community(communities::BLACKHOLE.0, communities::BLACKHOLE.1);
    let ne = encode_community(communities::NO_EXPORT.0, communities::NO_EXPORT.1);

    // Manually check the encoded community bytes
    // BLACKHOLE: ASN=0xFFFF, Value=0x029A → bytes [0xFF, 0xFF, 0x02, 0x9A]
    assert_eq!(bh, [0xFF, 0xFF, 0x02, 0x9A], "BLACKHOLE community encoding");
    // NO_EXPORT: ASN=0xFFFF, Value=0xFF01 → bytes [0xFF, 0xFF, 0xFF, 0x01]
    assert_eq!(ne, [0xFF, 0xFF, 0xFF, 0x01], "NO_EXPORT community encoding");

    // Both present => verify_rtbh_communities should return true
    assert!(
        verify_rtbh_communities(&[bh.to_vec(), ne.to_vec()]),
        "verify_rtbh_communities should return true when both BLACKHOLE and NO_EXPORT are present"
    );

    // Only blackhole => should be false
    assert!(
        !verify_rtbh_communities(&[bh.to_vec()]),
        "verify_rtbh_communities should return false when only BLACKHOLE is present"
    );

    // Empty => should be false
    assert!(
        !verify_rtbh_communities(&[]),
        "verify_rtbh_communities should return false when no communities present"
    );
}

#[test]
fn test_bgp_header_verify() {
    // Valid KEEPALIVE header
    let mut buf = [0u8; 19];
    buf[0..16].copy_from_slice(&[0xFFu8; 16]);
    buf[16..18].copy_from_slice(&19u16.to_be_bytes());
    buf[18] = 4; // KEEPALIVE
    let hdr = BgpHeader::verify(&buf).unwrap();
    assert_eq!(hdr.msg_type, BgpMsgType::Keepalive);
    assert_eq!(hdr.length, 19);

    // Bad marker (not all 0xFF)
    let mut bad_marker = [0u8; 19];
    bad_marker[0..16].copy_from_slice(&[0x00u8; 16]);
    bad_marker[16..18].copy_from_slice(&19u16.to_be_bytes());
    bad_marker[18] = 4;
    assert!(matches!(
        BgpHeader::verify(&bad_marker),
        Err(BgpError::BadMagic(_))
    ));

    // Too short
    let short = [0u8; 10];
    assert!(matches!(
        BgpHeader::verify(&short),
        Err(BgpError::TooShort { .. })
    ));

    // Header-only buffers may declare a body: verify checks framing fields
    // only; full-frame presence is enforced at the read site.
    let mut body_len = [0u8; 19];
    body_len[0..16].copy_from_slice(&[0xFFu8; 16]);
    body_len[16..18].copy_from_slice(&100u16.to_be_bytes());
    body_len[18] = 1; // OPEN
    let hdr = BgpHeader::verify(&body_len).unwrap();
    assert_eq!(hdr.length, 100);

    // Length outside 19..=4096 is rejected.
    let mut bad_len = [0u8; 19];
    bad_len[0..16].copy_from_slice(&[0xFFu8; 16]);
    bad_len[16..18].copy_from_slice(&4097u16.to_be_bytes());
    bad_len[18] = 4;
    assert!(matches!(
        BgpHeader::verify(&bad_len),
        Err(BgpError::TooShort { .. })
    ));
}

#[test]
fn test_bgp_keepalive_encode_decode() {
    let data = ramshield_bgp::messages::BgpKeepalive::encode();
    assert_eq!(data.len(), 19);
    ramshield_bgp::messages::decode_keepalive(&data).unwrap();

    // Wrong type should fail
    let mut bad = data.clone();
    bad[18] = 2; // UPDATE type in KEEPALIVE message
    assert!(ramshield_bgp::messages::decode_keepalive(&bad).is_err());
}

#[test]
fn test_flowspec_udp_reflection() {
    // Pass just the IP prefix without CIDR notation
    let nflri = FlowSpecNLRI::udp_reflection("198.51.100.0", &[53, 123]).unwrap();
    assert_eq!(nflri.components.len(), 3);
    assert_eq!(nflri.components[0].comp_type, FlowComponentType::DestPrefix);
    assert_eq!(nflri.components[1].comp_type, FlowComponentType::IpProtocol);
    assert_eq!(nflri.components[2].comp_type, FlowComponentType::SourcePort);
    // Single SourcePort component with concatenated port bytes (53, 123)
    // Two {op, value} pairs, each 2 octets: 53 and 123
    assert_eq!(nflri.components[2].pairs.len(), 2);
    assert_eq!(nflri.components[2].pairs[0].value, vec![0u8, 53]);
    assert_eq!(nflri.components[2].pairs[1].value, vec![0u8, 123]);
    // encode() must succeed (no duplicate component type)
    let _ = nflri.encode().unwrap();
}

#[test]
fn test_bgp_fsm_transitions() {
    let peer_ip = std::net::IpAddr::from([198, 51, 100, 1]);
    let mut fsm = BgpFsm::new(65001, 174, peer_ip, 0x0A0B0C0D);
    assert_eq!(fsm.state(), BgpState::Idle);
    assert!(!fsm.is_established());

    // Manual start -> Connect
    fsm.process_event(BgpEvent::ManualStart).unwrap();
    assert_eq!(fsm.state(), BgpState::Connect);

    // TCP connected -> OpenSent
    fsm.process_event(BgpEvent::TcpConnectionConfirmed).unwrap();
    assert_eq!(fsm.state(), BgpState::OpenSent);

    // Open received -> OpenConfirm
    fsm.process_event(BgpEvent::OpenReceived).unwrap();
    assert_eq!(fsm.state(), BgpState::OpenConfirm);

    // Keepalive received -> Established
    fsm.process_event(BgpEvent::KeepaliveReceived).unwrap();
    assert_eq!(fsm.state(), BgpState::Established);
    assert!(fsm.is_established());

    // Manual stop -> Idle
    fsm.process_event(BgpEvent::ManualStop).unwrap();
    assert_eq!(fsm.state(), BgpState::Idle);
    assert!(!fsm.is_established());

    // Hold timer expired in Established -> Idle
    fsm.process_event(BgpEvent::ManualStart).unwrap();
    fsm.process_event(BgpEvent::TcpConnectionConfirmed).unwrap();
    fsm.process_event(BgpEvent::OpenReceived).unwrap();
    fsm.process_event(BgpEvent::KeepaliveReceived).unwrap();
    assert!(fsm.is_established());
    fsm.process_event(BgpEvent::HoldTimerExpired).unwrap();
    assert_eq!(fsm.state(), BgpState::Idle);
}

#[test]
fn test_bgp_fsm_active_and_hold_notification() {
    let peer_ip = std::net::IpAddr::from([198, 51, 100, 1]);
    let mut fsm = BgpFsm::new(65001, 174, peer_ip, 0x0A0B0C0D);

    // Idle -> Connect; a retry timeout initiates another TCP attempt
    // while remaining in Connect (RFC 4271 §8.2.2).
    fsm.process_event(BgpEvent::ManualStart).unwrap();
    fsm.process_event(BgpEvent::ConnectRetryTimerExpired)
        .unwrap();
    assert_eq!(fsm.state(), BgpState::Connect);

    // Exercise the Active-side confirmation path independently.
    fsm.attrs.state = BgpState::Active;
    fsm.process_event(BgpEvent::TcpConnectionConfirmed).unwrap();
    assert_eq!(fsm.state(), BgpState::OpenSent);

    // Hold expiry before OPEN is confirmed must send NOTIFICATION(4,0).
    let actions = fsm.process_event(BgpEvent::HoldTimerExpired).unwrap();
    assert_eq!(fsm.state(), BgpState::Idle);
    assert!(actions.contains(&TransitionAction::SendNotification(4, 0)));
}

#[test]
fn test_flowspec_rtbh() {
    let fs = FlowSpecNLRI::rtbh_flowspec("198.51.100.1").unwrap();
    assert_eq!(fs.components.len(), 1);
    assert_eq!(fs.components[0].comp_type, FlowComponentType::DestPrefix);
    assert_eq!(fs.components[0].pairs[0].value, vec![32, 198, 51, 100, 1]);

    // IPv6 should fail
    assert!(FlowSpecNLRI::rtbh_flowspec("2001:db8::1").is_err());
}

#[test]
fn test_hmac_verify() {
    let key = b"secret";
    let msg = b"hello world";
    // Correct tag
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(key).unwrap();
    use hmac::{KeyInit, Mac};
    mac.update(msg);
    let tag = mac.finalize().into_bytes();
    assert!(ramshield_bgp::verify_hmac(msg, key, &tag).is_ok());

    // Wrong tag → HmacFailed
    assert!(matches!(
        ramshield_bgp::verify_hmac(msg, key, &[0u8; 32]),
        Err(BgpError::HmacFailed)
    ));

    // Wrong key → HmacFailed
    assert!(matches!(
        ramshield_bgp::verify_hmac(msg, b"other", &tag),
        Err(BgpError::HmacFailed)
    ));
}

#[test]
fn test_config_debug_redacts_peer_key() {
    let cfg = BgpConfig {
        experimental_peer_shared_key: Some(vec![0xAA, 0xBB]),
        ..Default::default()
    };
    let debug = format!("{cfg:?}");
    assert!(debug.contains("REDACTED"), "debug output: {debug}");
    assert!(
        !debug.contains("170, 187"),
        "secret bytes leaked in debug output: {debug}"
    );
}
