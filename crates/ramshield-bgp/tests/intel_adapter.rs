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
    let bytes = to_rtbh(&f, &d, &i, "evidence", 65001, 65002, 0)
        .unwrap()
        .unwrap();
    assert_eq!(&bytes[..16], &[0xff; 16]);
    assert_eq!(bytes[18], 2);
}

#[test]
fn rtbh_adapter_rejects_non_32() {
    let f = field("203.0.113.0/24");
    let d = decision(0);
    let i = intent(&d, "203.0.113.0/24", 60, 0);
    assert!(to_rtbh(&f, &d, &i, "evidence", 65001, 65002, 0).is_err());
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
        to_rtbh(&f, &d, &i, "evidence", 65001, 65002, 0)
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
    assert!(to_rtbh(&f, &d, &i, "evidence", 65001, 65002, 60).is_err());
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
    assert!(to_rtbh(&f, &d, &i, "other", 65001, 65002, 0).is_err());
}

#[test]
fn intent_rejects_changed_prefix_decision_and_evidence() {
    let mut f = field("203.0.113.1/32");
    let d = decision(0);
    let i = intent(&d, "203.0.113.1/32", 60, 0);

    f.nodes[0].prefix = "198.51.100.9/32".into();
    assert!(to_rtbh(&f, &d, &i, "evidence", 65001, 65002, 0).is_err());
    f.nodes[0].prefix = "203.0.113.1/32".into();

    let mut changed = d.clone();
    changed.score += 0.5;
    assert!(to_rtbh(&f, &changed, &i, "evidence", 65001, 65002, 0).is_err());
    changed = d.clone();
    changed.confidence = 0.5;
    assert!(to_rtbh(&f, &changed, &i, "evidence", 65001, 65002, 0).is_err());
    changed = d.clone();
    changed.entropy = 0.5;
    assert!(to_rtbh(&f, &changed, &i, "evidence", 65001, 65002, 0).is_err());
    assert!(to_rtbh(&f, &d, &i, "new-evidence", 65001, 65002, 0).is_err());
}
