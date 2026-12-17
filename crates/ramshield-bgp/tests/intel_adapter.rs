use ramshield_bgp::intel::{FlowRule, to_flowspec, to_rtbh};
use ramshield_bgp_intel::{Action, ActionKind, Decision, Field, FieldConfig, Intent, Observation};
fn field(prefix: &str) -> Field {
    let mut f = Field::new(
        vec![prefix.into()],
        vec![1.0],
        vec![],
        FieldConfig::default(),
    )
    .unwrap();
    f.observe(&[Observation::new(0, 10.0, 1.0)]).unwrap();
    f.step();
    f
}

fn decision(target: usize) -> Decision {
    Decision {
        action: Some(Action {
            kind: ActionKind::Rtbh,
            target: Some(target),
            effect: 1.0,
            collateral: 0.0,
            churn: 0.0,
            cost: 0.0,
            efficacy: None,
        }),
        score: 1.0,
        confidence: 1.0,
        entropy: 0.0,
    }
}

fn intent(d: &Decision, prefix: &str, ttl: u64, now: u64) -> Intent {
    let mut i = Intent::new(d, "evidence", now, ttl).unwrap();
    i.bind_target_prefix(prefix);
    i
}

#[test]
fn rtbh_adapter_emits_update_for_v4_32() {
    let f = field("203.0.113.1/32");
    let d = decision(0);
    let i = intent(&d, "203.0.113.1/32", 60, 0);
    let bytes = to_rtbh(
        &f,
        &d,
        &i,
        "evidence",
        65001,
        65002,
        std::net::Ipv4Addr::UNSPECIFIED,
        0,
    )
    .unwrap()
    .unwrap();
    assert_eq!(&bytes[..16], &[0xff; 16]);
    assert_eq!(bytes[18], 2);
    // Chat-audit batch 6: marker+type alone passes for ANY well-formed
    // UPDATE. Decode the frame for real: walk the path attributes, require
    // the COMMUNITY attribute to carry exactly BLACKHOLE + NO_EXPORT, and
    // require the legacy NLRI to be the exact /32 (B2-14: no MP_REACH).
    assert_eq!(
        u16::from_be_bytes([bytes[16], bytes[17]]),
        bytes.len() as u16,
        "length field must cover the frame"
    );
    assert_eq!(
        u16::from_be_bytes([bytes[19], bytes[20]]),
        0,
        "announce has an empty Withdrawn Routes field"
    );
    let attr_len = u16::from_be_bytes([bytes[21], bytes[22]]) as usize;
    let attrs = &bytes[23..23 + attr_len];
    let nlri = &bytes[23 + attr_len..];
    let mut communities: Vec<(u16, u16)> = Vec::new();
    let mut saw_next_hop_zero = false;
    let mut i = 0;
    while i < attrs.len() {
        // Walk over self-produced frames, but a malformed attr_len must fail
        // as an assertion, not a bare index/slice panic.
        assert!(
            i + 3 <= attrs.len(),
            "truncated attribute header at offset {i}"
        );
        let flags = attrs[i];
        let atype = attrs[i + 1];
        assert!(
            flags & 0x10 == 0,
            "these attrs are all short-form; extended length would need another parse"
        );
        let alen = attrs[i + 2] as usize;
        assert!(
            i + 3 + alen <= attrs.len(),
            "attribute value overruns the attribute section: alen {alen} at {i}"
        );
        let value = &attrs[i + 3..i + 3 + alen];
        match atype {
            // COMMUNITY is path-attribute type 8 (RFC 1997).
            8 => {
                assert_eq!(alen % 4, 0, "COMMUNITY values are 4-byte pairs");
                for pair in value.as_chunks::<4>().0 {
                    communities.push((
                        u16::from_be_bytes([pair[0], pair[1]]),
                        u16::from_be_bytes([pair[2], pair[3]]),
                    ));
                }
            }
            // NEXT_HOP is type 3; RFC 7999 blackholes it to 0.0.0.0.
            3 => saw_next_hop_zero = value == [0, 0, 0, 0],
            _ => {}
        }
        i += 3 + alen;
    }
    assert!(
        saw_next_hop_zero,
        "RS-AUD-018: RTBH announce must carry NEXT_HOP 0.0.0.0"
    );
    assert_eq!(
        communities,
        vec![(0xFFFF, 0x029A), (0xFFFF, 0xFF01)],
        "RTBH must carry BLACKHOLE (65535:666) + NO_EXPORT (65535:65281), got {communities:?}"
    );
    assert_eq!(
        nlri,
        &[32, 203, 0, 113, 1],
        "legacy NLRI must be the exact /32 (B2-14), got {nlri:?}"
    );
}

#[test]
fn rtbh_adapter_rejects_non_32() {
    let f = field("203.0.113.0/24");
    let d = decision(0);
    let i = intent(&d, "203.0.113.0/24", 60, 0);
    assert!(
        to_rtbh(
            &f,
            &d,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
}

#[test]
fn non_rtbh_decision_is_noop() {
    let f = field("203.0.113.1/32");
    let d = Decision {
        action: Some(Action {
            kind: ActionKind::Flowspec,
            target: Some(0),
            effect: 1.0,
            collateral: 0.0,
            churn: 0.0,
            cost: 0.0,
            efficacy: None,
        }),
        score: 1.0,
        confidence: 1.0,
        entropy: 0.0,
    };
    let i = intent(&d, "203.0.113.1/32", 60, 0);
    assert!(
        to_rtbh(
            &f,
            &d,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn flowspec_explicit_rule_emits_nlri() {
    let d = Decision {
        action: Some(Action {
            kind: ActionKind::Flowspec,
            target: Some(0),
            effect: 1.0,
            collateral: 0.0,
            churn: 0.0,
            cost: 0.0,
            efficacy: None,
        }),
        score: 1.0,
        confidence: 1.0,
        entropy: 0.0,
    };
    let mut i = intent(&d, "203.0.113.1/32", 60, 0);
    i.bind_target_prefix("198.51.100.0/24");
    i.bind_target_ports(&[53]);
    let rule = FlowRule {
        dest_prefix: "198.51.100.0/24",
        ports: &[53],
    };
    let bytes = to_flowspec(&rule, &d, &i, "evidence", 0).unwrap().unwrap();
    assert_eq!(bytes[1], 1); // DestPrefix component
}

#[test]
fn expired_intent_is_rejected() {
    let f = field("203.0.113.1/32");
    let d = decision(0);
    let i = intent(&d, "203.0.113.1/32", 60, 0);
    assert!(
        to_rtbh(
            &f,
            &d,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            60
        )
        .is_err()
    );
}

#[test]
fn mismatched_intent_is_rejected() {
    let f = field("203.0.113.1/32");
    let d = decision(0);
    let other = Decision {
        action: Some(Action {
            kind: ActionKind::Rtbh,
            target: Some(1),
            effect: 1.0,
            collateral: 0.0,
            churn: 0.0,
            cost: 0.0,
            efficacy: None,
        }),
        score: 1.0,
        confidence: 1.0,
        entropy: 0.0,
    };
    let mut i = Intent::new(&other, "other", 0, 60).unwrap();
    i.bind_target_prefix("203.0.113.1/32");
    assert!(
        to_rtbh(
            &f,
            &d,
            &i,
            "other",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
}

#[test]
fn intent_rejects_changed_prefix_decision_and_evidence() {
    let mut f = field("203.0.113.1/32");
    let d = decision(0);
    let i = intent(&d, "203.0.113.1/32", 60, 0);

    f.nodes[0].prefix = "198.51.100.9/32".into();
    assert!(
        to_rtbh(
            &f,
            &d,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
    f.nodes[0].prefix = "203.0.113.1/32".into();

    let mut changed = d.clone();
    changed.score += 0.5;
    assert!(
        to_rtbh(
            &f,
            &changed,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
    changed = d.clone();
    changed.confidence = 0.5;
    assert!(
        to_rtbh(
            &f,
            &changed,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
    changed = d.clone();
    changed.entropy = 0.5;
    assert!(
        to_rtbh(
            &f,
            &changed,
            &i,
            "evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
    assert!(
        to_rtbh(
            &f,
            &d,
            &i,
            "new-evidence",
            65001,
            65002,
            std::net::Ipv4Addr::UNSPECIFIED,
            0
        )
        .is_err()
    );
}
