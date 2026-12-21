use super::sanitize_ttl;
use super::verify_frame_auth;
use super::{parse_replay_cap_override, replay_global_cap};
use crate::config::Config;
use crate::engine::Engine;
use crate::ipc::server::handlers::RequestContext;
use crate::storage::Store;
use ramshield_metrics::Metrics;
use ramshield_protocol::auth::{self, ReplayStore};
use ramshield_types::ConnectionEvent;
use ramshield_types::{EnforceAction, EnforceCommand, IpNetwork};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use uuid::Uuid;

#[test]
fn sanitize_ttl_clamps_overflow_class() {
    // P1-1 go-live guard: u64::MAX used to reach `Instant::now() +
    // Duration::from_secs(u64::MAX)` and panic the enforcement task.
    assert!(sanitize_ttl(Some(u64::MAX)).is_err());
    assert!(sanitize_ttl(Some(31_536_001)).is_err());
    assert_eq!(sanitize_ttl(Some(31_536_000)), Ok(31_536_000));
    assert_eq!(sanitize_ttl(Some(60)), Ok(60));
    assert_eq!(sanitize_ttl(None), Ok(0));
}

#[test]
fn replay_cap_override_absent_defaults_to_4096() {
    assert_eq!(parse_replay_cap_override(None), 1_048_576);
    assert_eq!(parse_replay_cap_override(Some("512".into())), 512);
    assert_eq!(parse_replay_cap_override(Some("1048576".into())), 1_048_576);
}

// F-64: an invalid override previously fell back to the demo cap silently;
// it must now fail loudly (replay-protection change without an operator
// decision is not a fallback case). panic = abort, so catch_unwind.
#[test]
fn replay_cap_override_invalid_is_fatal() {
    let result = std::panic::catch_unwind(|| parse_replay_cap_override(Some("nope".into())));
    assert!(
        result.is_err(),
        "invalid override must be fatal, not silent"
    );
    let zero = std::panic::catch_unwind(|| parse_replay_cap_override(Some("0".into())));
    assert!(zero.is_err(), "zero cap must be fatal");
    let huge = std::panic::catch_unwind(|| parse_replay_cap_override(Some("99999999999".into())));
    assert!(huge.is_err(), "over-cap value must be fatal");
}

/// F-16: the GLOBAL replay-marker cap must come from configuration, not a
/// literal. At capacity the store rejects a fresh nonce, so this value is the
/// ceiling on authenticated frames per TTL window — an operator has to be able
/// to raise it without a rebuild.
#[test]
fn replay_global_cap_comes_from_config() {
    let mut cfg = crate::config::Config::default();
    assert_eq!(
        replay_global_cap(&cfg),
        1_048_576,
        "default: streaming telemetry must not saturate the store (2026-12-21 remote-host load finding)"
    );
    cfg.ipc.replay_global_cap = Some(4096);
    assert_eq!(replay_global_cap(&cfg), 4096);
    cfg.ipc.replay_global_cap = Some(0);
    assert_eq!(
        replay_global_cap(&cfg),
        1,
        "zero is clamped, never unbounded"
    );
}

#[test]
fn parse_cidr_normalizes_and_rejects_invalid_prefixes() {
    let net: IpNetwork = "192.0.2.123/24".parse().unwrap();
    assert_eq!(net.to_string(), "192.0.2.0/24");
    assert!("192.0.2.1/33".parse::<IpNetwork>().is_err());
    assert!("not-cidr".parse::<IpNetwork>().is_err());
}

fn signed_frame(key_id: &str, key: &[u8]) -> Vec<u8> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let payload = br#"{"type":"get_status"}"#;
    let sig = auth::sign(key, key_id, now, payload).expect("sign");
    format!(
        "{{\"auth\":{{\"key_id\":\"{}\",\"ts_ms\":{},\"sig\":\"{}\"}},\"type\":\"get_status\"}}\n",
        key_id, now, sig
    )
    .into_bytes()
}

/// P1: authenticated key identity must survive frame verification and be
/// returned to the requester for enforcement attribution.
#[test]
fn verify_frame_auth_returns_authenticated_key_id() {
    let keys = vec![
        ("key-a".to_string(), b"secret-a".to_vec()),
        ("key-b".to_string(), b"secret-b".to_vec()),
    ];
    let store = ReplayStore::new(64, Duration::from_secs(65));

    let (_, a) = verify_frame_auth(&keys, &signed_frame("key-a", b"secret-a"), &store).unwrap();
    assert_eq!(a, "key-a");

    let (_, b) = verify_frame_auth(&keys, &signed_frame("key-b", b"secret-b"), &store).unwrap();
    assert_eq!(b, "key-b");
}

/// P1: an unauthenticated frame must fail verification; there is no
/// principal to attribute.
#[test]
fn verify_frame_auth_rejects_unknown_key() {
    let keys = vec![("key-a".to_string(), b"secret-a".to_vec())];
    let store = ReplayStore::new(64, Duration::from_secs(65));
    assert!(verify_frame_auth(&keys, &signed_frame("key-zz", b"secret-a"), &store).is_err());
}

// ---- P2 authorization tests ----

use super::{Principal, authorize};
use crate::ipc::Request;
use ramshield_config::KeyRole;

fn p(role: KeyRole) -> Principal {
    Principal {
        key_id: "k".to_string(),
        role,
    }
}

fn block_req() -> Request {
    serde_json::from_str(r#"{"type":"block_ip","ip":"10.0.0.1","reason":"t","ttl_secs":60}"#)
        .unwrap()
}

fn report_req() -> Request {
    serde_json::from_str(
        r#"{"type":"report_connection","ip":"10.0.0.1","bytes":1,"status_code":200,"proto_fp":0}"#,
    )
    .unwrap()
}

fn stats_req() -> Request {
    serde_json::from_str(r#"{"type":"get_stats"}"#).unwrap()
}

/// telemetry key → report allowed
#[test]
fn telemetry_key_reports_allowed() {
    assert!(authorize(&p(KeyRole::Telemetry), &report_req()).is_ok());
}

/// telemetry key → block forbidden (least-privilege default)
#[test]
fn telemetry_key_block_forbidden() {
    assert!(authorize(&p(KeyRole::Telemetry), &block_req()).is_err());
}

/// telemetry key → read forbidden (below ReadOnly)
#[test]
fn telemetry_key_stats_forbidden() {
    assert!(authorize(&p(KeyRole::Telemetry), &stats_req()).is_err());
}

/// readonly key → read allowed, block forbidden
#[test]
fn readonly_key_read_allowed_block_forbidden() {
    assert!(authorize(&p(KeyRole::ReadOnly), &stats_req()).is_ok());
    assert!(authorize(&p(KeyRole::ReadOnly), &block_req()).is_err());
}

/// operator key → block + unblock allowed, read allowed
#[test]
fn operator_key_block_unblock_allowed() {
    let unblock: Request =
        serde_json::from_str(r#"{"type":"unblock_ip","ip":"10.0.0.1"}"#).unwrap();
    assert!(authorize(&p(KeyRole::Operator), &block_req()).is_ok());
    assert!(authorize(&p(KeyRole::Operator), &unblock).is_ok());
    assert!(authorize(&p(KeyRole::Operator), &stats_req()).is_ok());
}

/// admin key → administrative request (Flush) allowed
#[test]
fn admin_key_flush_allowed() {
    let flush: Request = serde_json::from_str(r#"{"type":"flush"}"#).unwrap();
    assert!(authorize(&p(KeyRole::Admin), &flush).is_ok());
    assert!(authorize(&p(KeyRole::Operator), &flush).is_err());
}

/// unknown key → authentication failure (no principal at all).
/// Authen vs authz separation: verify_frame_auth rejects before authorize.
#[test]
fn unknown_key_is_authentication_failure_not_authz() {
    // No principal → authorize never runs; the 401 path handles it (P1 test).
    // Here: assert the 403/401 distinction — authorize on None is unreachable,
    // but an authenticated low-role key gets 403, not 401.
    let pr = p(KeyRole::Telemetry);
    let err = authorize(&pr, &block_req()).unwrap_err();
    assert_eq!(err, "insufficient role");
}

/// P8: enforcement queue full returns explicit 503, not silent drop.
// Chat-audit batch 0 verdict (round 0ccc5c38): this test previously never
// asserted a 503 — it filled a raw mpsc and trusted a comment that the
// response arms "verify" the mapping. Now we drive the real handler with a
// saturated queue and pin the actual wire contract.
#[test]
fn enforcement_queue_full_maps_to_503_error_response() {
    use crate::config::Config;
    use crate::engine::Engine;
    use crate::ipc::server::handlers::{RequestContext, handle_block_ip};
    use ramshield_metrics::Metrics;
    use ramshield_protocol::{Request, Response};
    use ramshield_storage::Store;
    use ramshield_types::ConnectionEvent;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;

    // A queue of exactly 1: cheap, and full is reachable in two sends.
    let (enforcement_tx, _rx) = mpsc::channel::<EnforceCommand>(1);
    let (event_tx, _event_rx) = crossbeam_channel::unbounded::<ConnectionEvent>();
    let engine = Arc::new(Engine::new(
        Config::default(),
        Arc::new(Store::new(16)),
        Arc::new(Metrics::new()),
    ));
    let store = Store::new(16);
    let dropped_events = Arc::new(AtomicU64::new(0));

    // Saturate the queue. `_rx` is still alive, so the first send lands.
    let fill = EnforceCommand {
        decision_id: Uuid::new_v4(),
        policy_version: 1,
        source: "test".into(),
        actor: "test".into(),
        timestamp_utc: 0,
        ttl_seconds: 60,
        reason: "saturation".into(),
        ip: "10.0.0.1".parse().unwrap(),
        cidr: None,
        action: EnforceAction::Block,
        evidence_source: ramshield_types::EvidenceSource::Operator,
    };
    enforcement_tx
        .try_send(fill)
        .expect("capacity-1 queue takes one");

    let ctx = RequestContext {
        engine: &engine,
        event_tx: &event_tx,
        store: &store,
        enforcement_tx: &enforcement_tx,
        dropped_events: &dropped_events,
        actor: "test".to_string(),
    };
    let req = Request::BlockIp {
        ip: "10.0.0.2".to_string(),
        reason: "queue-full probe".to_string(),
        ttl_secs: Some(60),
    };

    match handle_block_ip(req, &ctx) {
        Response::Error { code, message } => {
            assert_eq!(code, 503, "a full enforcement queue must answer 503");
            assert!(
                message.contains("queue full"),
                "the operator-facing message must say the queue is full, got: {message}"
            );
        }
        other => panic!("expected Error response for a full queue, got {other:?}"),
    }
}

/// F-INT-03: a full detection ingest channel must be observable end-to-end:
/// the IPC producer answers rejected=1, increments both the local dropped
/// counter and the operator metrics (events_rejected + ipc_event_drops), and
/// enqueues nothing.
#[test]
fn detection_queue_full_is_observable_at_the_ipc_boundary() {
    use crate::config::Config;
    use crate::engine::Engine;
    use crate::ipc::server::handlers::{RequestContext, handle_report_connection};
    use ramshield_metrics::Metrics;
    use ramshield_protocol::{Request, Response};
    use ramshield_storage::Store;
    use ramshield_types::ConnectionEvent;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let metrics = Arc::new(Metrics::new());
    let engine = Arc::new(Engine::new(
        Config::default(),
        Arc::new(Store::new(8)),
        Arc::clone(&metrics),
    ));
    let (event_tx, event_rx) = crossbeam_channel::bounded::<ConnectionEvent>(1);
    let (enforcement_tx, _erx) = mpsc::channel(1);
    let store = Store::new(8);
    let dropped_events = Arc::new(AtomicU64::new(0));
    event_tx
        .try_send(ConnectionEvent {
            ip: "10.0.0.9".parse().unwrap(),
            timestamp_ns: 0,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .expect("fill the single channel slot");
    assert_eq!(event_tx.len(), 1, "channel must be full before the probe");

    let ctx = RequestContext {
        engine: &engine,
        event_tx: &event_tx,
        store: &store,
        enforcement_tx: &enforcement_tx,
        dropped_events: &dropped_events,
        actor: "test".to_string(),
    };
    let req: Request = serde_json::from_str(
        r#"{"type":"report_connection","ip":"10.0.0.10","bytes":512,"status_code":404,"proto_fp":1}"#,
    )
    .expect("request decodes");
    match handle_report_connection(req, &ctx) {
        Response::BatchOk { accepted, rejected } => {
            assert_eq!(accepted, 0);
            assert_eq!(rejected, 1, "full channel must report the event rejected");
        }
        other => panic!("expected BatchOk rejection, got {other:?}"),
    }
    assert_eq!(dropped_events.load(Ordering::Relaxed), 1);
    assert_eq!(
        metrics.events_rejected.load(Ordering::Relaxed),
        1,
        "operator counter events_rejected must observe the loss"
    );
    assert_eq!(
        metrics.ipc_event_drops.load(Ordering::Relaxed),
        1,
        "operator counter ipc_event_drops must observe the loss"
    );
    assert_eq!(event_rx.len(), 1, "no additional event may be enqueued");
}

/// F-INT-09: a client disconnect after the mutation was queued must not
/// cancel or tear the queued enforcement command. The handler returns the
/// pending ACK, the connection/context is dropped, and the enforcement actor
/// (represented by the receiver) still receives the complete command.
#[tokio::test]
async fn ipc_disconnect_does_not_cancel_queued_enforcement_command() {
    use crate::config::Config;
    use crate::engine::Engine;
    use crate::ipc::server::handlers::{RequestContext, handle_block_ip};
    use ramshield_metrics::Metrics;
    use ramshield_protocol::{Request, Response};
    use ramshield_storage::Store;
    use ramshield_types::EnforceCommand;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let metrics = Arc::new(Metrics::new());
    let engine = Arc::new(Engine::new(
        Config::default(),
        Arc::new(Store::new(8)),
        Arc::clone(&metrics),
    ));
    let (event_tx, _event_rx) = crossbeam_channel::bounded(4);
    let (enforcement_tx, mut enforcement_rx) = mpsc::channel::<EnforceCommand>(4);
    let store = Store::new(8);
    let dropped_events = Arc::new(AtomicU64::new(0));
    let req: Request = serde_json::from_str(
        r#"{"type":"block_ip","ip":"203.0.113.77","reason":"disconnect test","ttl_secs":60}"#,
    )
    .expect("request decodes");
    let response = {
        let ctx = RequestContext {
            engine: &engine,
            event_tx: &event_tx,
            store: &store,
            enforcement_tx: &enforcement_tx,
            dropped_events: &dropped_events,
            actor: "unauthenticated".to_string(),
        };
        handle_block_ip(req, &ctx)
    };
    match response {
        Response::Ok { state, .. } => assert_eq!(state.as_deref(), Some("pending")),
        other => panic!("expected pending ACK, got {other:?}"),
    }
    // Simulate the connection dropping: all handler-side context is gone.
    drop(enforcement_tx);
    let queued = enforcement_rx
        .recv()
        .await
        .expect("queued command must survive client disconnect");
    assert_eq!(queued.ip.to_string(), "203.0.113.77");
    assert_eq!(queued.ttl_seconds, 60);
    assert!(matches!(
        queued.action,
        ramshield_types::EnforceAction::Block
    ));
    assert!(
        enforcement_rx.recv().await.is_none(),
        "closed queue => enforcement actor drains then observes channel end"
    );
    assert_eq!(
        metrics.events_rejected.load(Ordering::Relaxed),
        0,
        "a disconnected client must not be counted as a rejected event"
    );
}

/// F-INT-04 command-level proof: (1) deterministic handshake — protected
/// config yields 403 with no queued command; allowed config yields exactly one
/// pending ACK and exactly one complete queued command; (2) concurrent reload
/// stress — every call is 403 or pending ACK and queued commands == ACKs.
#[tokio::test]
async fn config_reload_command_uses_one_policy_version() {
    use crate::config::Config;
    use crate::engine::Engine;
    use crate::ipc::server::handlers::{RequestContext, handle_block_ip};
    use ramshield_metrics::Metrics;
    use ramshield_protocol::{Request, Response};
    use ramshield_storage::Store;
    use ramshield_types::{EnforceAction, EnforceCommand};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    let target = "203.0.113.77";
    let mut protected = Config::default();
    protected.engine.protected_ips = vec![target.parse().expect("ip")];
    let mut allowed = Config::default();
    allowed
        .engine
        .protected_ips
        .retain(|ip| ip.to_string() != target);

    let metrics = Arc::new(Metrics::new());
    let engine = Arc::new(Engine::new(
        allowed.clone(),
        Arc::new(Store::new(8)),
        Arc::clone(&metrics),
    ));
    let (event_tx, _erx) = crossbeam_channel::bounded(4);
    let (enforcement_tx, mut enforcement_rx) = mpsc::channel::<EnforceCommand>(8192);
    let store = Store::new(8);
    let dropped = Arc::new(AtomicU64::new(0));
    let req: Request = serde_json::from_str(
        r#"{"type":"block_ip","ip":"203.0.113.77","reason":"reload test","ttl_secs":60}"#,
    )
    .expect("request");
    let call = |cfg: Config| {
        Arc::clone(&engine).config.store(Arc::new(cfg));
        let ctx = RequestContext {
            engine: &engine,
            event_tx: &event_tx,
            store: &store,
            enforcement_tx: &enforcement_tx,
            dropped_events: &dropped,
            actor: "test".to_string(),
        };
        handle_block_ip(req.clone(), &ctx)
    };

    // (1) Deterministic: protected version => 403 and nothing queued.
    match call(protected.clone()) {
        Response::Error { code: 403, .. } => {}
        other => panic!("protected config must reject 403, got {other:?}"),
    }
    assert!(
        enforcement_rx.try_recv().is_err(),
        "403 must queue no enforcement command"
    );
    // Allowed version => pending ACK and exactly one complete queued command.
    match call(allowed.clone()) {
        Response::Ok { state, .. } => assert_eq!(state.as_deref(), Some("pending")),
        other => panic!("allowed config must ACK pending, got {other:?}"),
    }
    let first = enforcement_rx
        .recv()
        .await
        .expect("allowed request must queue one command");
    assert_eq!(first.ip.to_string(), target);
    assert_eq!(first.ttl_seconds, 60);
    assert!(matches!(first.action, EnforceAction::Block));
    assert!(
        enforcement_rx.try_recv().is_err(),
        "allowed request must queue exactly one command"
    );

    // (2) Concurrent reload stress: no mixed outcome/overflow.
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let handle = Arc::clone(&engine.config);
        let stop = Arc::clone(&stop);
        let protected = protected.clone();
        let allowed = allowed.clone();
        std::thread::spawn(move || {
            let mut flip = false;
            while !stop.load(Ordering::Acquire) {
                handle.store(Arc::new(if flip {
                    protected.clone()
                } else {
                    allowed.clone()
                }));
                flip = !flip;
            }
        })
    };
    let mut ok_count = 0usize;
    for _ in 0..2_000 {
        let ctx = RequestContext {
            engine: &engine,
            event_tx: &event_tx,
            store: &store,
            enforcement_tx: &enforcement_tx,
            dropped_events: &dropped,
            actor: "test".to_string(),
        };
        match handle_block_ip(req.clone(), &ctx) {
            Response::Error { code: 403, .. } => {}
            Response::Ok { state, .. } => {
                assert_eq!(state.as_deref(), Some("pending"));
                ok_count += 1;
            }
            other => panic!("mixed/overflow outcome under reload: {other:?}"),
        }
    }
    stop.store(true, Ordering::Release);
    writer.join().expect("writer");
    drop(enforcement_tx);
    // The deterministic allowed command was already received above.
    let mut queued = 1usize;
    while let Some(cmd) = enforcement_rx.recv().await {
        assert_eq!(cmd.ip.to_string(), target);
        assert_eq!(cmd.ttl_seconds, 60);
        assert!(matches!(cmd.action, EnforceAction::Block));
        queued += 1;
    }
    assert_eq!(
        queued,
        ok_count + 1,
        "deterministic allowed command + one per stress ACK"
    );
}

#[test]
fn verify_frame_auth_rejects_replay() {
    let keys = vec![(
        "k1".to_string(),
        b"0123456789abcdef0123456789abcdef".to_vec(),
    )];
    let store = ReplayStore::new(64, Duration::from_secs(65));
    let frame = signed_frame("k1", b"0123456789abcdef0123456789abcdef");
    assert!(verify_frame_auth(&keys, &frame, &store).is_ok());
    assert!(
        verify_frame_auth(&keys, &frame, &store).is_err(),
        "identical frame must be rejected as replay"
    );
}

/// The server does not MAC the client's bytes. It parses the frame into a
/// `serde_json::Value`, removes `auth`, and re-serialises what is left.
/// `serde_json` is built without `preserve_order`, so that re-serialisation
/// is KEY-SORTED - the server never sees the client's key order.
///
/// So the signing rule is: sign the compact, key-sorted serialization of the
/// frame without its `auth` object. A client that signs its own byte order
/// gets a different MAC and is rejected.
///
/// This test pins that rule, because nothing else in the tree exercises a
/// multi-key frame end to end: the existing server test uses a single-key
/// payload, where sort order cannot differ, and the protocol crate's own
/// test calls `auth::verify` directly, bypassing the server's
/// re-serialisation.
#[test]
fn verify_frame_auth_signs_the_key_sorted_payload_not_the_client_bytes() {
    let key = b"0123456789abcdef0123456789abcdef";
    let keys = vec![("k1".to_string(), key.to_vec())];
    let store = ReplayStore::new(64, Duration::from_secs(65));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    // Two keys, deliberately in the opposite order in the two frames. The
    // payload is the same set of members either way, so the key-sorted
    // serialization is the same string and one signature covers both.
    let sorted = br#"{"ip":"1.2.3.4","type":"check_ip"}"#;
    let shuffled = br#"{"type":"check_ip","ip":"1.2.3.4"}"#;

    let sig = auth::sign(key, "k1", now, sorted).expect("sign");
    let frame = format!(
        "{{\"auth\":{{\"key_id\":\"k1\",\"ts_ms\":{},\"sig\":\"{}\"}},\"ip\":\"1.2.3.4\",\"type\":\"check_ip\"}}\n",
        now, sig
    );
    assert!(
        verify_frame_auth(&keys, frame.as_bytes(), &store).is_ok(),
        "a frame signed over the key-sorted payload must be accepted"
    );

    // Same members, opposite order on the wire, same signature. The server
    // sorts before MACing, so it accepts this too - the client's key order
    // is not part of the contract.
    let store2 = ReplayStore::new(64, Duration::from_secs(65));
    let frame_shuffled = format!(
        "{{\"auth\":{{\"key_id\":\"k1\",\"ts_ms\":{},\"sig\":\"{}\"}},\"type\":\"check_ip\",\"ip\":\"1.2.3.4\"}}\n",
        now, sig
    );
    assert!(
        verify_frame_auth(&keys, frame_shuffled.as_bytes(), &store2).is_ok(),
        "the server sorts before MACing, so the client's key order is not part of the contract"
    );

    // Signing the client's own byte order instead is a different MAC input
    // and must be rejected. This is the failure a client hits if it signs
    // the frame as it sent it.
    //
    // The frame carries the client's own order on the wire AND the
    // signature over that same order. That is what makes the assertion
    // mean something: a server that MACed the client's bytes would accept
    // this frame, and a server that sorts before MACing rejects it. With
    // the wire order sorted, both implementations reject it and the
    // assertion cannot tell them apart.
    let store3 = ReplayStore::new(64, Duration::from_secs(65));
    let sig_unsorted = auth::sign(key, "k1", now, shuffled).expect("sign");
    let frame_wrong = format!(
        "{{\"auth\":{{\"key_id\":\"k1\",\"ts_ms\":{},\"sig\":\"{}\"}},\"type\":\"check_ip\",\"ip\":\"1.2.3.4\"}}\n",
        now, sig_unsorted
    );
    assert!(
        verify_frame_auth(&keys, frame_wrong.as_bytes(), &store3).is_err(),
        "a frame signed over the client's own key order must be rejected: the server MACs the sorted payload"
    );
    // The reject must be actionable for the integrator (field finding
    // 2026-12-21: a fresh operator's non-sorting signer only sees
    // "signature mismatch" and has no path to the sorted-key contract).
    let err = verify_frame_auth(&keys, frame_wrong.as_bytes(), &store3)
        .expect_err("mismatched-signature frame must be rejected");
    assert!(
        err.contains("sort_keys"),
        "signature mismatch error must point integrators at the canonical sorted-key signing form, got: {err}"
    );
}

#[test]
fn verify_frame_auth_rejects_malformed_frames() {
    let keys = vec![(
        "k1".to_string(),
        b"0123456789abcdef0123456789abcdef".to_vec(),
    )];
    let store = ReplayStore::new(64, Duration::from_secs(65));
    assert!(verify_frame_auth(&keys, b"not-json", &store).is_err());
    assert!(verify_frame_auth(&keys, b"[]", &store).is_err());
    assert!(verify_frame_auth(&keys, br#"{"type":"get_status"}"#, &store).is_err());
    assert!(verify_frame_auth(&keys, br#"{"auth":"x","type":"get_status"}"#, &store).is_err());
    assert!(
        verify_frame_auth(
            &keys,
            br#"{"auth":{"key_id":"k1"},"type":"get_status"}"#,
            &store
        )
        .is_err()
    );
}

#[test]
fn parse_ipc_keys_fails_closed_on_bad_entries() {
    use super::parse_ipc_keys;
    use crate::config::Config;
    let mut cfg = Config::default();
    cfg.ipc.auth_keys = vec!["bad".into()];
    assert!(parse_ipc_keys(&cfg).is_err());
    cfg.ipc.auth_keys = vec!["k1:not-hex".into()];
    assert!(parse_ipc_keys(&cfg).is_err());
    cfg.ipc.auth_keys = vec!["k1:abcd".into()];
    assert!(parse_ipc_keys(&cfg).is_err());
    cfg.ipc.auth_keys = vec!["k1:0123456789abcdef0123456789abcdef".into()];
    assert!(parse_ipc_keys(&cfg).is_ok());
}

/// P0: the protocol's mutating classification and the IPC's role table must
/// agree.
///
/// `Request::is_mutation()` drives the unauthenticated-path gate: a request
/// that mutates enforcement state is refused when it carries no verified
/// principal. `authorize` is the role table applied when a principal IS
/// present. If the two ever disagree — a new variant added to one and
/// forgotten in the other — a request could be classified as read-only and
/// still change enforcement state, which is exactly the hole this change
/// closes.
///
/// A request is a mutation exactly when a ReadOnly principal is denied it
/// but an Admin is allowed it. Every request variant is covered, so adding a
/// variant to the enum without classifying it fails here.
#[test]
fn mutating_classification_agrees_with_the_role_table() {
    let cases = [
        ("check_ip", r#"{"type":"check_ip","ip":"10.0.0.1"}"#),
        (
            "block_ip",
            r#"{"type":"block_ip","ip":"10.0.0.1","reason":"t","ttl_secs":60}"#,
        ),
        (
            "block_cidr",
            r#"{"type":"block_cidr","cidr":"10.0.0.0/24","reason":"t","ttl_secs":60}"#,
        ),
        ("unblock_ip", r#"{"type":"unblock_ip","ip":"10.0.0.1"}"#),
        (
            "unblock_cidr",
            r#"{"type":"unblock_cidr","cidr":"10.0.0.0/24"}"#,
        ),
        ("get_ip_stats", r#"{"type":"get_ip_stats","ip":"10.0.0.1"}"#),
        ("get_stats", r#"{"type":"get_stats"}"#),
        ("get_status", r#"{"type":"get_status"}"#),
        (
            "report_connection",
            r#"{"type":"report_connection","ip":"10.0.0.1","bytes":1,"status_code":200,"proto_fp":0}"#,
        ),
        (
            "report_connections",
            r#"{"type":"report_connections","events":[]}"#,
        ),
        ("flush", r#"{"type":"flush"}"#),
    ];
    for (name, json) in cases {
        let req: Request = serde_json::from_str(json)
            .unwrap_or_else(|e| panic!("{name} did not parse as a Request: {e}"));
        let read_only_ok = authorize(&p(KeyRole::ReadOnly), &req).is_ok();
        let admin_ok = authorize(&p(KeyRole::Admin), &req).is_ok();
        assert!(admin_ok, "{name}: an Admin must be allowed to do anything");
        assert_eq!(
            req.is_mutation(),
            !read_only_ok && admin_ok,
            "{name}: is_mutation() disagrees with the role table"
        );
    }
}

/// Part 3 gate C: an HTTP request pointed at the IPC port (operator error or
/// reverse-proxy misroute) must fail as a typed frame rejection — never a
/// panic, never a hang, never a partial parse. The trust boundary is the
/// frame parser; exercise it directly with a real HTTP/1.1 request line.
#[test]
fn http_request_to_ipc_port_is_rejected_not_panicked() {
    let replay = ramshield_protocol::auth::ReplayStore::default();
    let http = b"GET / HTTP/1.1\r\nHost: localhost\r\nUser-Agent: curl\r\n\r\n";
    let err = verify_frame_auth(&[], http, &replay).expect_err("HTTP must not parse as a frame");
    assert_eq!(err, "frame is not valid JSON");

    // Empty and oversized-garbage lines stay in the same typed-rejection class.
    let err = verify_frame_auth(&[], b"\r\n", &replay).expect_err("blank line must be rejected");
    assert_eq!(err, "frame is not valid JSON");
    let garbage = vec![0x00u8; 8192];
    let err = verify_frame_auth(&[], &garbage, &replay).expect_err("NUL garbage must be rejected");
    assert_eq!(err, "frame is not valid JSON");
}

// C-20261217 finding (live exercise): the protected floor guarded detection/
// forecaster and enforcement, but the operator IPC path queued a manual block
// on the configured upstream.protected_prefix and it committed (blocked=True,
// reason=manual). Fail fast at the IPC layer with the same predicate
// enforcement applies, plus upstream.protected_prefix coverage.
macro_rules! protected_ctx {
    ($engine:expr, $body:expr) => {{
        let (enforcement_tx, _rx) = mpsc::channel::<EnforceCommand>(8);
        let (event_tx, _event_rx) = crossbeam_channel::unbounded::<ConnectionEvent>();
        let store = Store::new(16);
        let dropped_events = Arc::new(AtomicU64::new(0));
        let ctx = RequestContext {
            engine: $engine,
            event_tx: &event_tx,
            store: &store,
            enforcement_tx: &enforcement_tx,
            dropped_events: &dropped_events,
            actor: "test".to_string(),
        };
        $body(&ctx)
    }};
}

fn protected_engine(
    protected_prefix: Option<&str>,
    protected_ips: &[&str],
) -> std::sync::Arc<Engine> {
    let mut cfg = Config::default();
    cfg.upstream.protected_prefix = protected_prefix.map(str::to_string);
    cfg.engine.protected_ips = protected_ips.iter().map(|s| s.parse().unwrap()).collect();
    Arc::new(Engine::new(
        cfg,
        Arc::new(Store::new(16)),
        Arc::new(Metrics::new()),
    ))
}

#[test]
fn block_ip_on_upstream_protected_prefix_is_refused() {
    use crate::ipc::server::handlers::handle_block_ip;
    use ramshield_protocol::{Request, Response};
    let engine = protected_engine(Some("203.0.113.10/32"), &[]);
    let req = Request::BlockIp {
        ip: "203.0.113.10".to_string(),
        reason: "manual".to_string(),
        ttl_secs: Some(60),
    };
    protected_ctx!(
        &engine,
        |ctx: &RequestContext<'_>| match handle_block_ip(req, ctx) {
            Response::Error { code, message } => {
                assert_eq!(code, 403, "protected target must refuse with 403");
                assert!(message.contains("protected"), "got: {message}");
            }
            other => panic!("expected Error for a protected-prefix block, got {other:?}"),
        }
    )
}

#[test]
fn block_cidr_covering_upstream_protected_prefix_is_refused() {
    use crate::ipc::server::handlers::handle_block_cidr;
    use ramshield_protocol::{Request, Response};
    let engine = protected_engine(Some("203.0.113.10/32"), &[]);
    let req = Request::BlockCidr {
        cidr: "203.0.113.0/24".to_string(),
        reason: "manual".to_string(),
        ttl_secs: Some(60),
    };
    protected_ctx!(
        &engine,
        |ctx: &RequestContext<'_>| match handle_block_cidr(req, ctx) {
            Response::Error { code, message } => {
                assert_eq!(code, 403, "covering CIDR must refuse with 403");
                assert!(message.contains("protected"), "got: {message}");
            }
            other => panic!("expected Error for covering CIDR, got {other:?}"),
        }
    )
}

#[test]
fn block_ip_on_config_protected_ip_is_refused() {
    use crate::ipc::server::handlers::handle_block_ip;
    use ramshield_protocol::{Request, Response};
    let engine = protected_engine(None, &["198.51.100.7"]);
    let req = Request::BlockIp {
        ip: "198.51.100.7".to_string(),
        reason: "manual".to_string(),
        ttl_secs: Some(60),
    };
    protected_ctx!(
        &engine,
        |ctx: &RequestContext<'_>| match handle_block_ip(req, ctx) {
            Response::Error { code, message } => {
                assert_eq!(code, 403, "configured protected host must refuse with 403");
                assert!(message.contains("protected"), "got: {message}");
            }
            other => panic!("expected Error for protected host, got {other:?}"),
        }
    )
}

#[test]
fn ordinary_block_ip_still_queues() {
    use crate::ipc::server::handlers::handle_block_ip;
    use ramshield_protocol::{Request, Response};
    let engine = protected_engine(None, &[]);
    let req = Request::BlockIp {
        ip: "198.51.120.1".to_string(),
        reason: "manual".to_string(),
        ttl_secs: Some(60),
    };
    protected_ctx!(
        &engine,
        |ctx: &RequestContext<'_>| match handle_block_ip(req, ctx) {
            Response::Ok { message, .. } => assert!(message.contains("queued"), "got: {message}"),
            other => panic!("ordinary block must still queue, got {other:?}"),
        }
    )
}
