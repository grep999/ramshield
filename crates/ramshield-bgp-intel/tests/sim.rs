use ramshield_bgp_intel::{
    Action, ActionKind, Beta, DecisionConfig, Field, FieldConfig, Observation, choose,
};

fn field_with(cfg: FieldConfig) -> Field {
    Field::new(
        vec![
            "p0".into(),
            "p1".into(),
            "p2".into(),
            "p3".into(),
            "p4".into(),
        ],
        vec![10.0; 5],
        vec![(2, 1, 1.0), (2, 3, 1.0), (1, 0, 1.0), (3, 4, 1.0)],
        cfg,
    )
    .unwrap()
}

fn field() -> Field {
    field_with(FieldConfig::default())
}

fn attack(f: &mut Field, confidence: f64) {
    f.observe(&[Observation::new(2, 1_000.0, confidence)])
        .unwrap();
    f.step();
}

fn rtbh(target: usize) -> Action {
    Action {
        kind: ActionKind::Rtbh,
        target: Some(target),
        effect: 1.0,
        collateral: 0.0,
        churn: 0.0,
        cost: 0.0,
        efficacy: None,
    }
}

/// Threshold baseline: RTBH the highest-strain node above `tau`.
fn threshold_rtbh(f: &Field, tau: f64) -> Option<Action> {
    let (target, node) = f
        .nodes
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.strain.total_cmp(&b.1.strain))?;
    (node.strain > tau).then(|| rtbh(target))
}

#[test]
fn psf_beats_no_action_on_a_sustained_attack() {
    let mut baseline = field();
    let mut treated = field();

    for _ in 0..10 {
        attack(&mut baseline, 1.0);
        attack(&mut treated, 1.0);
    }

    let d = choose(&treated, &[rtbh(2)], DecisionConfig::default());
    assert!(d.action.is_some(), "expected an intervention");
    let a = d.action.unwrap();
    treated
        .apply_effect(
            a.target.unwrap(),
            -a.effect * treated.nodes[a.target.unwrap()].strain,
        )
        .unwrap();
    treated.observe(&[Observation::new(2, 0.0, 1.0)]).unwrap();
    treated.step();

    let untreated: f64 = baseline
        .nodes
        .iter()
        .map(|n| n.strain)
        .fold(0.0_f64, f64::max);
    let post: f64 = treated
        .nodes
        .iter()
        .map(|n| n.strain)
        .fold(0.0_f64, f64::max);
    assert!(post < untreated * 0.5, "post={post} untreated={untreated}");
}

#[test]
fn low_confidence_never_auto_intervenes() {
    let mut f = field();
    attack(&mut f, 0.2);
    let d = choose(&f, &[rtbh(2)], DecisionConfig::default());
    assert!(d.action.is_none());
}

#[test]
fn no_action_is_the_default() {
    let f = field();
    let d = choose(&f, &[], DecisionConfig::default());
    assert!(d.action.is_none());
    assert_eq!(d.score, 0.0);
}

#[test]
fn beta_efficacy_changes_decision() {
    let mut f = field();
    attack(&mut f, 1.0);
    let mut low = rtbh(2);
    low.efficacy = Some(Beta::new(1.0, 1.0));
    let mut high = rtbh(2);
    high.efficacy = Some(Beta::new(9.0, 1.0));
    let d = DecisionConfig {
        tau: 0.6,
        ..DecisionConfig::default()
    };
    assert!(choose(&f, &[low], d).action.is_none());
    assert!(choose(&f, &[high], d).action.is_some());
}

#[test]
fn node_dropout_vetoes_action() {
    let mut f = field();
    f.nodes[2].strain = 1.0;
    f.nodes[2].confidence = 0.0;
    let d = choose(&f, &[rtbh(2)], DecisionConfig::default());
    assert!(d.action.is_none());
}

#[test]
fn delayed_observation_decays_below_threshold() {
    let mut f = field();
    attack(&mut f, 1.0);
    f.observe(&[Observation::new(2, 0.0, 1.0)]).unwrap();
    for _ in 0..20 {
        f.step();
    }
    let d = DecisionConfig {
        tau: 0.5,
        ..DecisionConfig::default()
    };
    assert!(choose(&f, &[rtbh(2)], d).action.is_none());
}

#[test]
fn two_source_attack_keeps_both_sources_and_selects_higher() {
    let mut f = field();
    f.observe(&[
        Observation::new(1, 1_000.0, 1.0),
        Observation::new(2, 2_000.0, 1.0),
    ])
    .unwrap();
    f.step();
    assert!(f.nodes[1].strain > 0.0);
    assert!(f.nodes[2].strain > 0.0);
    let d = choose(&f, &[rtbh(1), rtbh(2)], DecisionConfig::default());
    assert_eq!(d.action.unwrap().target, Some(2));
}

#[test]
fn threshold_baseline_intervenes_only_above_threshold() {
    let mut f = field();
    assert!(threshold_rtbh(&f, 0.5).is_none());
    attack(&mut f, 1.0);
    assert_eq!(threshold_rtbh(&f, 0.5).unwrap().target, Some(2));
}

#[test]
fn temporal_field_changes_decision_on_first_tick() {
    let cfg = FieldConfig {
        excitation: 1_000.0,
        excitation_decay: 0.5,
        ..FieldConfig::default()
    };
    let mut psf = field();
    let mut hef = field_with(cfg);
    for f in [&mut psf, &mut hef] {
        f.nodes[1].strain = 700.0;
        f.observe(&[Observation::new(2, 2_000.0, 1.0)]).unwrap();
        f.step();
    }
    let d = DecisionConfig {
        tau: 0.6,
        lambda: 0.0,
        ..DecisionConfig::default()
    };
    let psf_decision = choose(&psf, &[rtbh(2)], d);
    let hef_decision = choose(&hef, &[rtbh(2)], d);
    assert!(hef.nodes[2].strain > psf.nodes[2].strain);
    assert!(psf_decision.action.is_none());
    assert!(hef_decision.action.is_some());
}
