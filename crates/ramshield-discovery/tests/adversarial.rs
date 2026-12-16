//! Stage 6 adversarial evaluation: deterministic ground-truth scenarios.
//! No PCAP dependency; exercises existing public API with known inputs.
//! Covers: ground truth, fault injection, window integrity, durability,
//! baseline poisoning, slow ramps, flash crowds, high cardinality, clock skew.

use ramshield_discovery::{
    CardinalityEstimate, CardinalityEstimator, CollectorHealth, CountMetric, CountMoments,
    DistributionAssessment, IngestConfig, IngestionEngine, MetricAssessment, MetricProfileStore,
    ObservationQuality, RecordOutcome, ServiceId, TrafficDirection, WindowError, WindowKey,
    WindowLedger, WindowObservation, WindowState, assess_cardinality_anomaly,
    assess_metric_distribution, calibrate_threshold,
};
use ramshield_types::ConnectionEvent;
use std::net::{IpAddr, Ipv4Addr};
use tempfile::tempdir;

fn event(ip: IpAddr, ts_ns: u64, bytes: u64) -> ConnectionEvent {
    ConnectionEvent {
        ip,
        timestamp_ns: ts_ns,
        bytes,
        status_code: 200,
        proto_fingerprint: 1,
        l7: None,
    }
}

fn mk_key(svc: &str, start: u64, seconds: u32) -> WindowKey {
    mk_key_direction(svc, start, seconds, TrafficDirection::Unknown)
}

fn mk_key_direction(svc: &str, start: u64, seconds: u32, direction: TrafficDirection) -> WindowKey {
    WindowKey {
        service_id: svc.to_string(),
        direction,
        window_start_secs: start,
        window_seconds: seconds,
    }
}

fn mk_obs(key: WindowKey, packets: u64, bytes: u64, drops: u64) -> WindowObservation {
    let state = if drops > 0 {
        WindowState::Degraded {
            packets,
            captured_bytes: bytes,
            wire_bytes: bytes,
            truncated_packets: 0,
            capture_drops: drops,
            ingest_drops: 0,
            malformed: 0,
        }
    } else {
        WindowState::Observed {
            packets,
            captured_bytes: bytes,
            wire_bytes: bytes,
        }
    };
    WindowObservation { key, state }
}

// ── Ground truth ───────────────────────────────────────────────────────

#[test]
fn ground_truth_counts_match_input_exactly() {
    let mut eng = IngestionEngine::new(100, IngestConfig::default()).unwrap();
    let service = ServiceId::new(1001);
    let ip: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
    let events = vec![
        event(ip, 1_000_000_000, 100),
        event(ip, 1_000_000_500, 200),
        event(ip, 1_000_000_999, 50),
    ];
    eng.record_batch(service, TrafficDirection::Ingress, &events)
        .unwrap();
    // Clean classification requires an explicit health report (AUD-019).
    eng.record_window_health(
        service,
        TrafficDirection::Ingress,
        0,
        CollectorHealth::default(),
    )
    .unwrap();
    let outcomes = eng.seal_completed(3_600).unwrap();
    assert_eq!(outcomes, vec![RecordOutcome::Inserted]);

    let key = mk_key_direction(&service.as_string(), 0, 3_600, TrafficDirection::Ingress);
    let state = eng
        .ledger()
        .get(&key)
        .expect("window should exist after seal");
    assert!(matches!(
        state,
        WindowState::Observed {
            packets: 3,
            captured_bytes: 350,
            wire_bytes: 350,
        }
    ));
}

#[test]
fn ground_truth_wire_bytes_never_underreported() {
    let mut eng = IngestionEngine::new(100, IngestConfig::default()).unwrap();
    let service = ServiceId::new(1002);
    let ip: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
    let events = vec![event(ip, 1_000_000_000, 64)];
    eng.record_batch(service, TrafficDirection::Ingress, &events)
        .unwrap();
    // Mark as degraded (simulate truncation via health)
    eng.record_window_health(
        service,
        TrafficDirection::Ingress,
        0,
        CollectorHealth {
            capture_drops: 1,
            ..CollectorHealth::default()
        },
    )
    .unwrap();
    eng.seal_completed(3_600).unwrap();
    let key = mk_key_direction(&service.as_string(), 0, 3_600, TrafficDirection::Ingress);
    let state = eng.ledger().get(&key).expect("window should exist");
    assert!(matches!(
        state,
        WindowState::Degraded {
            captured_bytes: 64,
            wire_bytes: 64,
            truncated_packets: 0,
            capture_drops: 1,
            ..
        }
    ));
}

#[test]
fn ring_drop_marks_window_degraded() {
    let mut eng = IngestionEngine::new(100, IngestConfig::default()).unwrap();
    let service = ServiceId::new(1003);
    eng.record_window_health(
        service,
        TrafficDirection::Ingress,
        0,
        CollectorHealth {
            capture_drops: 5,
            ..CollectorHealth::default()
        },
    )
    .unwrap();
    let ip: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
    eng.record_batch(
        service,
        TrafficDirection::Ingress,
        &[event(ip, 1_000_000_000, 100)],
    )
    .unwrap();
    eng.seal_completed(3_600).unwrap();
    let key = mk_key_direction(&service.as_string(), 0, 3_600, TrafficDirection::Ingress);
    let state = eng.ledger().get(&key).expect("window should exist");
    assert!(matches!(
        state,
        WindowState::Degraded {
            capture_drops: 5,
            ..
        }
    ));
}

#[test]
fn parse_reject_marks_window_degraded() {
    let mut eng = IngestionEngine::new(100, IngestConfig::default()).unwrap();
    let service = ServiceId::new(1004);
    eng.record_window_health(
        service,
        TrafficDirection::Ingress,
        0,
        CollectorHealth {
            malformed: 3,
            ..CollectorHealth::default()
        },
    )
    .unwrap();
    let ip: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
    eng.record_batch(
        service,
        TrafficDirection::Ingress,
        &[event(ip, 1_000_000_000, 100)],
    )
    .unwrap();
    eng.seal_completed(3_600).unwrap();
    let key = mk_key_direction(&service.as_string(), 0, 3_600, TrafficDirection::Ingress);
    let state = eng.ledger().get(&key).expect("window should exist");
    assert!(matches!(state, WindowState::Degraded { malformed: 3, .. }));
}

// ── Window integrity ───────────────────────────────────────────────────

#[test]
fn duplicate_window_returns_duplicate_outcome() {
    let mut ledger = WindowLedger::new(100).unwrap();
    let k = mk_key("svc-a", 0, 60);
    assert_eq!(
        ledger.record(mk_obs(k.clone(), 10, 1000, 0)).unwrap(),
        RecordOutcome::Inserted
    );
    assert_eq!(
        ledger.record(mk_obs(k.clone(), 10, 1000, 0)).unwrap(),
        RecordOutcome::Duplicate
    );
}

#[test]
fn conflicting_duplicate_window_returns_conflict() {
    let mut ledger = WindowLedger::new(100).unwrap();
    let k = mk_key("svc-a", 0, 60);
    ledger.record(mk_obs(k.clone(), 10, 1000, 0)).unwrap();
    assert_eq!(
        ledger.record(mk_obs(k.clone(), 11, 1100, 0)).unwrap(),
        RecordOutcome::ConflictingDuplicate
    );
}

#[test]
fn out_of_order_window_rejected_too_old() {
    let mut ledger = WindowLedger::new(2).unwrap();
    // Fill capacity with two distinct keys
    let k_full1 = mk_key("svc-full-a", 60, 60);
    let k_full2 = mk_key("svc-full-b", 60, 60);
    ledger.record(mk_obs(k_full1.clone(), 10, 1000, 0)).unwrap();
    ledger.record(mk_obs(k_full2.clone(), 10, 1000, 0)).unwrap();
    // Window at slot 0 is older than slot 60 — rejected when at capacity
    let k_old = mk_key("svc-a", 0, 60);
    assert_eq!(
        ledger.record(mk_obs(k_old, 10, 1000, 0)).unwrap(),
        RecordOutcome::RejectedTooOld
    );
}

// ── Durability ─────────────────────────────────────────────────────────

#[test]
fn crash_recovery_preserves_committed_windows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("ledger.json");
    let service = ServiceId::new(1005);
    {
        let mut eng = IngestionEngine::new(100, IngestConfig::default()).unwrap();
        let ip: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
        eng.record_batch(
            service,
            TrafficDirection::Ingress,
            &[event(ip, 1_000_000_000, 100)],
        )
        .unwrap();
        eng.record_window_health(
            service,
            TrafficDirection::Ingress,
            0,
            CollectorHealth::default(),
        )
        .unwrap();
        eng.seal_completed(3_600).unwrap();
        eng.persist(&path).unwrap();
    }
    let eng = IngestionEngine::reopen(&path, 100, IngestConfig::default()).unwrap();
    let key = mk_key_direction(&service.as_string(), 0, 3_600, TrafficDirection::Ingress);
    let state = eng
        .ledger()
        .get(&key)
        .expect("committed window survives restart");
    assert!(matches!(
        state,
        WindowState::Observed {
            packets: 1,
            captured_bytes: 100,
            wire_bytes: 100,
        }
    ));
}

#[test]
fn corrupted_snapshot_is_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("corrupt.json");
    std::fs::write(&path, b"not valid json at all").unwrap();
    let result = WindowLedger::reopen(&path, 100);
    // Pin the kind: corrupt JSON must be a parse failure (Io), not a
    // variant that a future refactor could repurpose for something else.
    match result {
        Err(WindowError::Io(msg)) => {
            // serde's message mentions the actual parse error, not a generic
            // string — pins that the bytes were really attempted.
            assert!(
                msg.contains("expected") || msg.contains("json") || msg.contains("invalid"),
                "corrupt JSON must surface the parse error, got {msg:?}"
            );
        }
        Err(e) => panic!("corrupted snapshot must be Err(Io(_)), got {e:?}"),
        Ok(_) => panic!("corrupted snapshot must fail closed, but reopen() succeeded"),
    }
}

// ── Baseline poisoning ─────────────────────────────────────────────────

#[test]
fn baseline_poisoning_detected_as_requires_review() {
    let base = CardinalityEstimate {
        estimate: 10_000,
        standard_error: 0.1,
        observations: 100,
    };
    let current = CardinalityEstimate {
        estimate: 100,
        standard_error: 0.1,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, Some(&base), 100);
    assert_eq!(result, DistributionAssessment::RequiresReview);
}

#[test]
fn baseline_poisoning_growth_detected() {
    let base = CardinalityEstimate {
        estimate: 10,
        standard_error: 0.1,
        observations: 100,
    };
    let current = CardinalityEstimate {
        estimate: 10_000,
        standard_error: 0.1,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, Some(&base), 100);
    assert_eq!(result, DistributionAssessment::RequiresReview);
}

// ── Slow ramps (evasion below 2x threshold) ────────────────────────────

#[test]
fn slow_ramp_below_threshold_passes_normal() {
    let base = CardinalityEstimate {
        estimate: 100,
        standard_error: 0.1,
        observations: 100,
    };
    let current = CardinalityEstimate {
        estimate: 150,
        standard_error: 0.1,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, Some(&base), 100);
    assert_eq!(result, DistributionAssessment::Normal);
}

#[test]
fn slow_ramp_exact_2x_is_normal() {
    let base = CardinalityEstimate {
        estimate: 100,
        standard_error: 0.1,
        observations: 100,
    };
    let current = CardinalityEstimate {
        estimate: 200,
        standard_error: 0.1,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, Some(&base), 100);
    assert_eq!(result, DistributionAssessment::Normal);
}

// ── Flash crowds ───────────────────────────────────────────────────────

#[test]
fn flash_crowd_cardinality_spike_requires_review() {
    let base = CardinalityEstimate {
        estimate: 100,
        standard_error: 0.1,
        observations: 100,
    };
    let current = CardinalityEstimate {
        estimate: 250,
        standard_error: 0.1,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, Some(&base), 100);
    assert_eq!(result, DistributionAssessment::RequiresReview);
}

// ── High cardinality / estimator saturation ────────────────────────────

#[test]
fn saturated_estimator_returns_insufficient_data() {
    let current = CardinalityEstimate {
        estimate: u64::MAX,
        standard_error: f64::INFINITY,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, None, 100);
    assert_eq!(result, DistributionAssessment::InsufficientData);
}

#[test]
fn saturated_baseline_returns_insufficient_data() {
    let current = CardinalityEstimate {
        estimate: 100,
        standard_error: 0.1,
        observations: 100,
    };
    let base = CardinalityEstimate {
        estimate: u64::MAX,
        standard_error: 0.1,
        observations: 100,
    };
    let result = assess_cardinality_anomaly(&current, Some(&base), 100);
    assert_eq!(result, DistributionAssessment::InsufficientData);
}

// ── Cardinality estimator under adversarial load ───────────────────────

#[test]
fn high_cardinality_estimator_stays_bounded() {
    // Chat-audit batch 4: "estimate > 0 || estimate == u64::MAX" is true for
    // every value except zero — it pins nothing. The contract under
    // adversarial load is exact: below saturation the estimate stays in a
    // sane band for the observed cardinality; at saturation the sentinel
    // u64::MAX is reported so the stats gate can reject the evidence.
    let mut ce = CardinalityEstimator::new(4096);
    for i in 0..50_000u64 {
        ce.observe(i);
    }
    let est = ce.estimate();
    assert!(
        est.estimate == u64::MAX || (est.estimate >= 1_000 && est.estimate <= 50_000),
        "50k distinct into 4096 bits must be saturated or sane, got {}",
        est.estimate
    );

    // And the sentinel is reachable exactly: a tiny bitmap saturates fast.
    let mut tiny = CardinalityEstimator::new(64);
    for i in 0..5_000u64 {
        tiny.observe(i);
    }
    assert_eq!(
        tiny.estimate().estimate,
        u64::MAX,
        "saturated bitmap must report the sentinel, not a guess"
    );
}

// ── Clock skew / out-of-order timestamps ───────────────────────────────

#[test]
fn out_of_order_timestamps_does_not_panic() {
    let mut eng = IngestionEngine::new(100, IngestConfig::default()).unwrap();
    let service = ServiceId::new(1006);
    let ip: IpAddr = Ipv4Addr::new(10, 0, 0, 1).into();
    let events = vec![
        event(ip, 1_000_000_900, 100),
        event(ip, 1_000_000_100, 100),
        event(ip, 1_000_000_500, 100),
    ];
    eng.record_batch(service, TrafficDirection::Ingress, &events)
        .unwrap();
    let outcomes = eng.seal_completed(3_600).unwrap();
    // Chat-audit batch 4: len==1 alone passes even if the out-of-order
    // events were silently dropped or mis-marked. Pin the real property:
    // the three events share one rotated-down window, accepted exactly
    // once as a clean Inserted — never RejectedTooOld or a spurious
    // Duplicate.
    assert_eq!(
        outcomes,
        vec![RecordOutcome::Inserted],
        "out-of-order arrival must land as one clean insertion: got {:?}",
        outcomes
    );
}

// ── Quality gate: degraded never promotes to Normal ────────────────────

#[test]
fn degraded_quality_never_promotes_to_normal() {
    let mut moments = CountMoments::default();
    for _ in 0..10 {
        moments.push(11);
    }
    let assessment = MetricAssessment {
        metric: CountMetric::Packets,
        observed_packets: 113,
        quality: ObservationQuality::Degraded,
        moments,
        clean_observations: 10,
        degraded_observations: 1,
        baseline_source: None,
        last_updated_secs: 0,
    };
    let result = assess_metric_distribution(&assessment);
    assert!(
        !matches!(result, DistributionAssessment::Normal),
        "degraded quality must not produce Normal assessment"
    );
}

// ── Calibration fail-closed ────────────────────────────────────────────

#[test]
fn calibration_saturated_cardinality_never_normal() {
    let result = calibrate_threshold(
        &DistributionAssessment::Normal,
        &DistributionAssessment::Normal,
        true,
        100,
    );
    assert_eq!(result, DistributionAssessment::InsufficientData);
}

#[test]
fn calibration_insufficient_clean_observations_never_normal() {
    let result = calibrate_threshold(
        &DistributionAssessment::Normal,
        &DistributionAssessment::Normal,
        false,
        3,
    );
    assert_eq!(result, DistributionAssessment::InsufficientData);
}

#[test]
fn calibration_requires_review_propagates() {
    let result = calibrate_threshold(
        &DistributionAssessment::RequiresReview,
        &DistributionAssessment::Normal,
        false,
        100,
    );
    assert_eq!(result, DistributionAssessment::RequiresReview);
}

// ── Per-service cardinality independence under attack ──────────────────

#[test]
fn adversarial_traffic_one_service_does_not_poison_another() {
    let mut store = MetricProfileStore::new();
    for i in 0..100u64 {
        store.observe_cardinality(
            "svc-attacked".into(),
            TrafficDirection::Ingress,
            0,
            Some(i),
            None,
            ObservationQuality::Clean,
        );
    }
    store.observe_cardinality(
        "svc-quiet".into(),
        TrafficDirection::Ingress,
        0,
        Some(1u64),
        None,
        ObservationQuality::Clean,
    );
    let a_est = store
        .source_cardinality_estimate("svc-attacked", TrafficDirection::Ingress, 0)
        .unwrap();
    let b_est = store
        .source_cardinality_estimate("svc-quiet", TrafficDirection::Ingress, 0)
        .unwrap();
    assert!(
        a_est.estimate > b_est.estimate,
        "services must stay independent"
    );
}
