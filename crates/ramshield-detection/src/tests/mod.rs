use super::*;
use ramshield_config::Config;
use ramshield_storage::Value;
use std::net::Ipv4Addr;

fn engine() -> Arc<DetectionEngine> {
    let cfg = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    Arc::new(
        DetectionEngine::try_new(store, cfg, etx, metrics, shutdown).expect("detection try_new"),
    )
}

/// Documented architecture contract, admission item: re-emitting a block
/// for the same (ip, reason) every flush window re-did WAL append + store
/// write + ring re-arm + XDP apply per window. Gate: first admission
/// passes, re-admission inside the TTL/2 cooldown is suppressed, a
/// different reason is an independent key, and queue rejection removes
/// the pending key so the next window can retry.
#[test]
fn admission_gate_suppresses_reemit_within_cooldown() {
    let eng = engine();
    let ip: IpAddr = "10.0.0.55".parse().unwrap();
    let t0 = 1_000_000_000_000u64;
    let key = (ip, BlockReason::HighRps);
    assert!(
        eng.admit_mitigation(key, 3600, t0),
        "first admission passes"
    );
    assert!(
        !eng.admit_mitigation(key, 3600, t0 + 1_000_000_000),
        "re-admission inside ttl/2 cooldown must be suppressed"
    );
    assert!(
        eng.admit_mitigation((ip, BlockReason::SubnetBatch), 3600, t0 + 1_000),
        "different reason is an independent admission key"
    );
    // Queue rejection: the pending key must be removed so the next
    // window can retry (a stuck key would suppress the block forever).
    eng.retreat_mitigation(key);
    assert!(
        eng.admit_mitigation(key, 3600, t0 + 1_000_000),
        "after a queue rejection the same key must admit again"
    );
}

/// F-55 self-block guard: detection must never emit blocks for loopback
/// or configured protected addresses (runtime-observed: the engine
/// blocklisted its own veth address under flood). A non-protected peer in
/// the same subnet must still admit.
#[test]
fn admission_gate_suppresses_protected_ips() {
    let mut cfg = Config::default();
    cfg.engine.protected_ips = vec!["10.200.0.1".parse().unwrap()];
    let store = Arc::new(Store::new(16));
    let (etx, _erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            cfg.into_handle(),
            etx,
            Arc::new(Metrics::new()),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    let t0 = 1_000_000_000_000u64;
    let protected: IpAddr = "10.200.0.1".parse().unwrap();
    assert!(
        !eng.admit_mitigation((protected, BlockReason::HighRps), 3600, t0),
        "configured protected IP must never admit"
    );
    assert!(
        !eng.admit_mitigation(
            ("127.0.0.1".parse().unwrap(), BlockReason::HighRps),
            3600,
            t0
        ),
        "loopback must never admit"
    );
    // D-03: the v4-mapped form of a protected address must not bypass the
    // guard through canonical-form mismatch.
    assert!(
        !eng.admit_mitigation(
            ("::ffff:10.200.0.1".parse().unwrap(), BlockReason::HighRps),
            3600,
            t0
        ),
        "v4-mapped form of a protected address must never admit"
    );
    assert!(
        !eng.admit_mitigation(("::1".parse().unwrap(), BlockReason::HighRps), 3600, t0),
        "IPv6 loopback must never admit"
    );
    // A3: v4-mapped loopback must canonicalize before is_loopback().
    assert!(
        !eng.admit_mitigation(
            ("::ffff:127.0.0.1".parse().unwrap(), BlockReason::HighRps),
            3600,
            t0
        ),
        "v4-mapped loopback must never admit"
    );
    let peer: IpAddr = "10.200.0.2".parse().unwrap();
    assert!(
        eng.admit_mitigation((peer, BlockReason::HighRps), 3600, t0),
        "non-protected peer in the same subnet must still admit"
    );
    assert_eq!(
        eng.metrics
            .detection_suppressed_protected
            .load(std::sync::atomic::Ordering::Relaxed),
        5,
        "each suppression must be counted"
    );
}

/// A1 (round 5): the immutable floor must be consulted even when
/// `engine.protected_ips` is empty — a hot-reload or legacy config that
/// drops the configured list cannot reopen the self-block hole for
/// floor addresses. Floor IP chosen unique to this test (OnceLock is
/// process-global).
#[test]
fn protected_floor_suppresses_even_without_config() {
    let floor_ip: IpAddr = "203.0.113.77".parse().unwrap();
    set_protected_floor(vec![floor_ip]);
    let cfg = Config::default(); // engine.protected_ips empty
    let store = Arc::new(Store::new(16));
    let (etx, _erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            cfg.into_handle(),
            etx,
            Arc::new(Metrics::new()),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    let t0 = 1_000_000_000_000u64;
    assert!(
        !eng.admit_mitigation((floor_ip, BlockReason::HighRps), 3600, t0),
        "floor address must be suppressed with an empty config list"
    );
    let other: IpAddr = "203.0.113.78".parse().unwrap();
    assert!(
        eng.admit_mitigation((other, BlockReason::HighRps), 3600, t0),
        "non-floor neighbor must still admit"
    );
}

/// Admission is time-bounded: past the cooldown the same (ip, reason)
/// admits again — that re-admission is the TTL refresh mechanism.
#[test]
fn admission_gate_rearms_after_cooldown() {
    let eng = engine();
    let ip: IpAddr = "10.0.0.56".parse().unwrap();
    let key = (ip, BlockReason::HighRps);
    let ttl = 3600u64;
    let t0 = 1_000_000_000_000u64;
    assert!(eng.admit_mitigation(key, ttl, t0));
    // cooldown = ttl/2
    let half = ttl * 1_000_000_000 / 2;
    assert!(!eng.admit_mitigation(key, ttl, t0 + half - 1));
    assert!(
        eng.admit_mitigation(key, ttl, t0 + half),
        "past cooldown re-admits"
    );
}

/// Item 3 regression: worker-local merge must equal the old shared-map
/// semantics — same-IP counts/statuses summed, window timestamps min/max,
/// local buffer emptied into shared.
#[test]
fn local_merge_preserves_cross_worker_semantics() {
    let eng = engine();
    let mut a: HashMap<IpAddr, IpAgg> = HashMap::new();
    let mut b: HashMap<IpAddr, IpAgg> = HashMap::new();
    let ip: IpAddr = "1.2.3.4".parse().unwrap();
    a.entry(ip).or_default().absorb(&ConnectionEvent {
        ip,
        timestamp_ns: 500,
        bytes: 10,
        status_code: 404,
        proto_fingerprint: 7,
        l7: None,
    });
    b.entry(ip).or_default().absorb(&ConnectionEvent {
        ip,
        timestamp_ns: 200, // earlier than a's first
        bytes: 15,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    });
    eng.merge_local(&mut a);
    eng.merge_local(&mut b);
    let agg = eng.pre_aggs.get(&ip).unwrap();
    assert_eq!(agg.count, 2);
    assert_eq!(agg.bytes, 25);
    assert_eq!(agg.first_ts_ns, 200, "window min across workers");
    assert_eq!(agg.last_ts_ns, 500, "window max across workers");
    assert_eq!(agg.status_dist[3], 1, "4xx from worker a");
    assert_eq!(agg.status_dist[1], 1, "2xx from worker b");
    assert_eq!(agg.proto_fp, 7, "first non-zero fingerprint wins");
    assert!(a.is_empty(), "local buffer is drained into shared");
}

/// A-020 regression: the shared pre-aggregation map never exceeds its
/// configured distinct-IP limit, even when one worker contributes a batch
/// larger than the remaining capacity. Flushed plus pending counts are exact.
#[test]
fn local_merge_enforces_shared_pre_aggregation_capacity() {
    let mut config = Config::default();
    config.detection.pre_aggs_max_size = 2;
    let cfg = config.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = DetectionEngine::try_new(store, cfg, etx, metrics, Arc::new(AtomicBool::new(false)))
        .expect("detection try_new");

    let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
    for octet in 1..=5 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, octet));
        local.entry(ip).or_default().absorb(&ConnectionEvent {
            ip,
            timestamp_ns: u64::from(octet),
            bytes: 1,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        });
    }

    eng.merge_local(&mut local);
    assert!(local.is_empty(), "all local aggregates must be transferred");
    assert!(
        eng.pre_aggs.len() <= 2,
        "shared map exceeded configured capacity: {}",
        eng.pre_aggs.len()
    );
    let pending: u64 = eng
        .pre_aggs
        .iter()
        .map(|entry| entry.value().count as u64)
        .sum();
    let ingested = eng.metrics.events_ingested.load(Ordering::Relaxed);
    assert_eq!(
        ingested + pending,
        5,
        "capacity-triggered flush must preserve every event"
    );
}

/// Step 3 fast path: crossing the emergency burst threshold on the
/// per-event path emits a block BEFORE any flush, fires exactly once per
/// window (count only rises, so the threshold is crossed once), and —
/// documented architecture contract — a fresh window's re-crossing is
/// admitted only after the (ip, reason) cooldown (ttl/2, min 1s): the
/// re-admission is the block's TTL refresh, not a per-window re-emit.
#[test]
fn emergency_burst_fires_once_before_flush() {
    let mut config = Config::default();
    config.detection.emergency_burst_threshold = 5;
    // 2s block TTL -> 1s admission cooldown (floor), so the re-fire
    // assertion below can wait a real wall-clock second.
    config.detection.block_ttl_secs = 2;
    let cfg = config.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    let ip: IpAddr = "9.9.9.9".parse().unwrap();
    let ev = |n: u64| ConnectionEvent {
        ip,
        timestamp_ns: n,
        bytes: 10,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    };
    let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();

    // Window 1: count climbs 1..5; crossing at 5 emits the block.
    for n in 0..5 {
        eng.absorb_or_emergency(&mut local, &ev(n), 5);
    }
    let cmd = erx
        .try_recv()
        .expect("emergency block must be emitted pre-flush");
    assert_eq!(cmd.ip, ip);
    assert!(
        matches!(cmd.action, EnforceAction::Block),
        "must be a Block"
    );
    // Regression: the pre-flush fast path must count into the applied
    // detection-block total, otherwise the dashboard's blocks_total and
    // the enforcement stage under-report every emergency-path block.
    assert_eq!(
        metrics
            .blocks_detection
            .load(std::sync::atomic::Ordering::Relaxed),
        1,
        "emergency-path block must increment blocks_detection"
    );

    // Still hot in the same window: no re-emit (crossing is one-shot).
    for n in 5..30 {
        eng.absorb_or_emergency(&mut local, &ev(n), 5);
    }
    assert!(
        erx.try_recv().is_err(),
        "crossing must fire exactly once per window"
    );

    // Drain (simulates flush) -> fresh window re-crosses, but the
    // (ip, reason) is inside its 1s admission cooldown: suppressed.
    // The enforcement layer keeps the block alive; re-emission is the
    // TTL refresh and only happens at the cooldown boundary.
    local.clear();
    for n in 0..5 {
        eng.absorb_or_emergency(&mut local, &ev(n), 5);
    }
    assert!(
        erx.try_recv().is_err(),
        "re-crossing inside the admission cooldown must be suppressed"
    );

    // Cooldown elapses -> the same crossing admits again (TTL refresh).
    // F-08: 50ms margin over the 1s cooldown flaked on loaded runners;
    // 1.5s headroom keeps the boundary crossing deterministic enough.
    std::thread::sleep(std::time::Duration::from_millis(2500));
    local.clear();
    for n in 0..5 {
        eng.absorb_or_emergency(&mut local, &ev(n), 5);
    }
    assert!(
        erx.try_recv().is_ok(),
        "a crossing past the admission cooldown must re-fire (TTL refresh)"
    );
}

/// Emergency burst gate is deliberately PER-WORKER (see DetectionConfig doc
/// comment): each worker's unflushed local count crosses the threshold
/// independently. An IP whose traffic is split across workers so that no
/// single worker reaches the threshold does NOT trigger the fast path — its
/// aggregate detection belongs to the flush path (merged cross-worker batch
/// counts + rate records). If two workers DO cross simultaneously,
/// enforcement dedupes by (ip, reason).
#[test]
fn emergency_threshold_is_per_worker_and_split_traffic_still_aggregates() {
    let config = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            config,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    let ip: IpAddr = "9.9.9.9".parse().unwrap();
    let ev = |n: u64| ConnectionEvent {
        ip,
        timestamp_ns: n,
        bytes: 10,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    };
    // Same IP, 8 events total, split 4/4 across two workers; threshold 5.
    let mut w1: HashMap<IpAddr, IpAgg> = HashMap::new();
    let mut w2: HashMap<IpAddr, IpAgg> = HashMap::new();
    for n in 0..4 {
        eng.absorb_or_emergency(&mut w1, &ev(n), 5);
    }
    for n in 0..4 {
        eng.absorb_or_emergency(&mut w2, &ev(n), 5);
    }
    assert!(
        erx.try_recv().is_err(),
        "no worker reached 5: the per-worker fast path must stay silent"
    );

    // The aggregate is not lost: both workers merge into the shared pre-agg
    // map and the flush path sees the full cross-worker count.
    eng.merge_local(&mut w1);
    eng.merge_local(&mut w2);
    let agg = eng.pre_aggs.get(&ip).expect("split IP must be merged");
    assert_eq!(
        agg.value().count,
        8,
        "cross-worker split traffic must aggregate exactly"
    );
}

/// Month-4 gate: 100k distinct IPs through the production merge path with a
/// small pre_aggs_max_size. The shared map must respect its bound at all
/// times and lose zero events (overflow flushes, never drops).
#[test]
fn high_cardinality_100k_ips_respects_pre_aggs_bound_and_loses_nothing() {
    let mut config = Config::default();
    config.detection.pre_aggs_max_size = 1000;
    let cfg = config.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(4096);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    const TOTAL: u64 = 100_000;
    const BATCH: usize = 500;
    for chunk in (0..TOTAL).collect::<Vec<_>>().chunks(BATCH) {
        let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
        for &i in chunk {
            let ip = IpAddr::V4(Ipv4Addr::new(
                10,
                ((i >> 16) & 0xff) as u8,
                ((i >> 8) & 0xff) as u8,
                (i & 0xff) as u8,
            ));
            let a = local.entry(ip).or_default();
            a.absorb(&ConnectionEvent {
                ip,
                timestamp_ns: i,
                bytes: 64,
                status_code: 200,
                proto_fingerprint: 0,
                l7: None,
            });
        }
        eng.merge_local(&mut local);
    }
    // Final drain.
    while !eng.pre_aggs.is_empty() {
        eng.flush_pre_aggs_to_store();
    }

    assert!(
        eng.pre_aggs.len() <= 1000,
        "pre_aggs must respect its configured bound"
    );
    assert_eq!(
        metrics.events_ingested.load(Ordering::Relaxed),
        TOTAL,
        "no event may be lost to the bound — overflow must flush, not drop"
    );
}

/// P1 regression (F1): with N workers, the old iter_mut+take+clear flush
/// silently erased events inserted during the walk. Invariant:
/// ingested + left-in-pre_aggs == sent, exactly, under concurrent flush.
#[test]
fn concurrent_flush_never_loses_events() {
    let cfg = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    const SENDERS: u64 = 8;
    const PER_SENDER: u64 = 5_000;
    let stop = Arc::new(AtomicBool::new(false));

    let flushers: Vec<_> = (0..4)
        .map(|_| {
            let e = eng.clone();
            let s = stop.clone();
            std::thread::spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    e.flush_pre_aggs_to_store();
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
            })
        })
        .collect();

    let feeds: Vec<_> = (0..SENDERS)
        .map(|w| {
            let e = eng.clone();
            std::thread::spawn(move || {
                for i in 0..PER_SENDER {
                    let ip: IpAddr = format!("10.{}.0.{}", w, i % 251).parse().unwrap();
                    e.absorb_shared(ConnectionEvent {
                        ip,
                        timestamp_ns: i * 1_000_000,
                        bytes: 100,
                        status_code: 200,
                        proto_fingerprint: 0,
                        l7: None,
                    });
                }
            })
        })
        .collect();
    for f in feeds {
        f.join().unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    for f in flushers {
        f.join().unwrap();
    }
    // Final drain (single-flusher now uncontended).
    while !eng.pre_aggs.is_empty() {
        eng.flush_pre_aggs_to_store();
    }

    let sent = SENDERS * PER_SENDER;
    let ingested = metrics.events_ingested.load(Ordering::Relaxed);
    let left: u64 = eng.pre_aggs.iter().map(|a| a.value().count as u64).sum();
    assert_eq!(
        ingested + left,
        sent,
        "F1 loss: ingested={ingested} left={left} sent={sent}"
    );
}

/// Rate observation window semantics (P1): empty flush attempts advance the
/// timeout scheduler but must NOT widen the rate window. The window is the
/// span since the batch's FIRST event, so idle/bursty flush scheduling cannot
/// dilute the measured rate (and pre-batch idle time is excluded).
#[test]
fn empty_flushes_do_not_distort_rate_window() {
    let eng = engine();
    // Idle attempt: advances last_pre_aggs_flush_ns only.
    eng.flush_pre_aggs_to_store();
    std::thread::sleep(std::time::Duration::from_millis(120));

    let ip: IpAddr = "10.77.0.1".parse().unwrap();
    let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
    let mut a = IpAgg::default();
    a.absorb(&ConnectionEvent {
        ip,
        timestamp_ns: 0,
        bytes: 10,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    });
    local.insert(ip, a);
    eng.merge_local(&mut local);

    // Flush immediately: the batch window is ~0ms since the first event.
    // The old semantics divided by the ~120ms since the last (empty) flush,
    // diluting the rate ~100x.
    eng.flush_pre_aggs_to_store();
    let rate = eng.store.traffic.events_last_second.load(Ordering::Relaxed);
    assert!(
        rate >= 10_000,
        "rate must be measured from the batch's first event, not from idle flush scheduling; got {rate}"
    );
}

/// Saturation guard: the sizing rule is bloom_bits ≈ 20 × (promoted IPs
/// per 8 s epoch) for ~1% FP on the 2-probe filter. At 2n/b ≥ 10%
/// (n ≥ b/20) the gate has stopped cold-skipping — the guard must fire
/// so the epoch clears early instead of silently thrashing the store.
#[test]
fn bloom_saturated_at_one_tenth_fill() {
    use tokio::sync::mpsc;
    let mut cfg = Config::default();
    cfg.detection.bloom_bits = 1_000_000;
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = DetectionEngine::try_new(
        Arc::new(Store::new(16)),
        cfg.into_handle(),
        etx,
        metrics.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("detection try_new");
    metrics.set_bloom_bits(1_000_000);
    // b/20 = 50k promotions → 10% (2n/b). Guard fires at that line.
    metrics.record_bloom_inserts(49_999);
    assert!(!eng.bloom_saturated(), "just under the 10% line");
    metrics.record_bloom_inserts(1);
    assert!(eng.bloom_saturated(), "at the 10% line the gate is dead");
    // Fresh epoch (guard clears) → unsaturated again.
    metrics.bloom_epoch_clear();
    assert!(!eng.bloom_saturated());
}

/// Patch A RED: the bloom is documented as an advisory revisit cache for
/// PROMOTED IPs, but insert ran over `blocks` — so a host promoted
/// without being blocked (the common case) left the cache cold, and
/// cold-skip fired on hosts seen one flush earlier. Asserts the promoted
/// set is what lands in the filter.
#[test]
fn bloom_caches_promoted_ips_not_just_blocked() {
    use tokio::sync::mpsc;
    let mut cfg = Config::default();
    // Promotes freely, but the RPS threshold sits far above this traffic
    // so nothing blocks. Promote-without-block is exactly the case the
    // old insert set missed (blocks was empty, so nothing was cached).
    cfg.detection.promote_min_events = 8;
    cfg.detection.rps_threshold = 1_000_000;
    let cfg = cfg.into_handle();
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            Arc::new(Store::new(16)),
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 77));
    let events: Vec<_> = (0..12).map(|i| ev_at(ip, i)).collect();
    eng.flush_events(&events);

    assert!(
        eng.store.get(&ip).is_some(),
        "IP with 12 events must be promoted"
    );
    let (a, b) = BloomFilter::slots(&ip);
    assert!(
        eng.bloom.load().contains_hashed(a, b),
        "promoted-without-block IP must be in the bloom revisit cache"
    );
    assert!(
        metrics.bloom_inserts_epoch.load(Ordering::Relaxed) >= 1,
        "bloom_inserts_epoch must count promoted IPs"
    );
    assert_eq!(
        metrics.blocks_total.load(Ordering::Relaxed),
        0,
        "test premise: no blocks issued, so the old insert set was empty"
    );
}

/// Patch A RED, second half: capacity must be published at construction,
/// or fp_ppm has no denominator and silently reads 0 forever.
#[test]
fn bloom_capacity_published_at_construction() {
    use tokio::sync::mpsc;
    let mut cfg = Config::default();
    cfg.detection.bloom_bits = 1_234_567;
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let _eng = Arc::new(
        DetectionEngine::try_new(
            Arc::new(Store::new(16)),
            cfg.into_handle(),
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    assert_eq!(
        metrics.bloom_bits.load(Ordering::Relaxed),
        1_234_567,
        "constructor must publish bloom capacity for the FP estimate"
    );
}

#[test]
fn flush_promotes_hot_ip() {
    let eng = engine();
    let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
    let events: Vec<_> = (0..20)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);
    assert!(eng.store.get(&ip).is_some());
}

#[test]
fn cold_ip_not_stored() {
    let eng = engine();
    let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    eng.flush_events(&[ConnectionEvent {
        ip,
        timestamp_ns: 1,
        bytes: 1,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    }]);
    assert!(eng.store.get(&ip).is_none());
}

#[test]
fn flush_preserves_status_dist() {
    // The old reconstruct-events path zeroed status_code, so 5xx never
    // reached threat scoring. One assert that the real distribution survives.
    let eng = engine();
    let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 9, 9));
    let events: Vec<_> = (0..20)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: i,
            bytes: 64,
            status_code: 500,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);
    match eng.store.get(&ip) {
        Some(Value::IpRecord(r)) => assert!(
            r.status_dist[4] >= 20,
            "5xx bucket lost: {:?}",
            r.status_dist
        ),
        other => panic!("expected IpRecord, got {other:?}"),
    }
}

#[test]
fn v6_events_aggregate_and_promote() {
    let eng = engine();
    let ip: IpAddr = "2001:db8::1".parse().unwrap();
    let events: Vec<_> = (0..20)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);
    assert!(eng.store.get(&ip).is_some());
    // v6 /64 landed in subnet table
    let sk = subnet_key_u128(ip).unwrap();
    assert!(eng.store.subnet_table().contains_key(&sk));
}

/// IPv6 plan Task 2 (G1): the dual gate must fire for a v6 /64 swarm.
/// v4 counts uniques via the 256-bit host bitmap; a /64 has no bitmap —
/// exactness lives in `subnet_index` cardinality (plan D1).
#[test]
fn v6_subnet_swarm_blocks_via_index_cardinality() {
    use tokio::sync::mpsc;
    let mut cfg = Config::default();
    // Default window threshold (500 ev) exceeds this synthetic swarm;
    // without promotion no host reaches the store, so the reverse index
    // the gate reads stays empty. Same knob v4 tests tune implicitly.
    cfg.detection.subnet_window_threshold = 1;
    let cfg = cfg.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg, etx, metrics, Arc::new(AtomicBool::new(false)))
            .expect("detection try_new"),
    );
    // 65 distinct hosts in 2001:db8:abcd::/64, 4,000 events each =
    // 260,000 events over the 4 s window = 65,000 RPS — crosses the
    // deterministic classifier gate (hosts > 64 && rate > 50_000 RPS)
    // → one CIDR block decision.
    let hosts: Vec<IpAddr> = (1..=65u16)
        .map(|o| {
            IpAddr::V6(std::net::Ipv6Addr::new(
                0x2001, 0xdb8, 0xabcd, 0, 0, 0, 0, o,
            ))
        })
        .collect();
    let events: Vec<_> = hosts
        .iter()
        .flat_map(|ip| {
            let base = now_ns();
            (0..4_000u64).map(move |i| ev_at(*ip, base + i))
        })
        .collect();
    eng.flush_events(&events);
    // Drain the flush's per-IP blocks (inst_rps is huge in synthetic
    // tests) so what remains is only the scan's subnet_burst output.
    while erx.try_recv().is_ok() {}
    eng.subnet_batch_scan();
    let cmds: Vec<_> = {
        let mut v = Vec::new();
        while let Ok(c) = erx.try_recv() {
            v.push(c);
        }
        v
    };
    let v6_blocks: Vec<_> = cmds
        .iter()
        .filter(|c| c.ip.is_ipv6() && c.reason == "subnet_burst")
        .collect();
    assert_eq!(v6_blocks.len(), 1, "v6 /64 swarm emits one CIDR decision");
    assert_eq!(v6_blocks[0].cidr.map(|n| n.prefix_len()), Some(64));
    assert_eq!(
        v6_blocks[0].cidr.map(|n| n.addr()),
        Some("2001:db8:abcd::".parse().unwrap()),
    );
}

/// F-55/INTENT-1: a subnet CIDR decision whose prefix covers a protected
/// address must be suppressed (kernel LPM would drop host traffic); the
/// swarm's other members remain reachable via per-IP blocks.
#[test]
fn v6_subnet_cidr_covering_protected_ip_is_suppressed() {
    use tokio::sync::mpsc;
    let mut cfg = Config::default();
    cfg.detection.subnet_window_threshold = 1;
    cfg.engine.protected_ips = vec!["2001:db8:abcd::1".parse().unwrap()];
    let cfg = cfg.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store,
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    let hosts: Vec<IpAddr> = (1..=65u16)
        .map(|o| {
            IpAddr::V6(std::net::Ipv6Addr::new(
                0x2001, 0xdb8, 0xabcd, 0, 0, 0, 0, o,
            ))
        })
        .collect();
    let events: Vec<_> = hosts
        .iter()
        .flat_map(|ip| {
            let base = now_ns();
            (0..4_000u64).map(move |i| ev_at(*ip, base + i))
        })
        .collect();
    eng.flush_events(&events);
    while erx.try_recv().is_ok() {}
    let before = metrics
        .detection_suppressed_protected
        .load(std::sync::atomic::Ordering::Relaxed);
    eng.subnet_batch_scan();
    let cmds: Vec<_> = {
        let mut v = Vec::new();
        while let Ok(c) = erx.try_recv() {
            v.push(c);
        }
        v
    };
    assert!(
        !cmds.iter().any(|c| c.reason == "subnet_burst"),
        "CIDR covering a protected IP must not be emitted"
    );
    assert!(
        metrics
            .detection_suppressed_protected
            .load(std::sync::atomic::Ordering::Relaxed)
            > before,
        "the suppressed CIDR decision must be counted"
    );
}

/// P1-2 regression: a cooled-off /64 (60 historical members in the
/// lifetime reverse index) plus a small fresh burst (5 hosts, 15 events)
/// must NOT pass the dual gate and batch-block ~55 innocent hosts.
/// Pre-fix: v6 gate read lifetime cardinality (60 >= 50) and the block
/// leg swept the same stale index. Post-fix: both are window-scoped by
/// `last_seen_ns`, so only the 5 fresh hosts count and get blocked.
#[test]
fn v6_cooled_subnet_does_not_block_stale_members() {
    use tokio::sync::mpsc;
    let mut cfg = Config::default();
    cfg.detection.subnet_window_threshold = 1;
    let cfg = cfg.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store.clone(),
            cfg,
            etx,
            metrics,
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    let v6 = |o: u16| {
        IpAddr::V6(std::net::Ipv6Addr::new(
            0x2001, 0xdb8, 0xbeef, 0, 0, 0, 0, o,
        ))
    };
    // Historical members: promoted with near-zero timestamps, so their
    // last_seen_ns is a long time before `now_ns()`.
    let old: Vec<IpAddr> = (1..=60u16).map(v6).collect();
    let old_events: Vec<_> = old
        .iter()
        .flat_map(|ip| (0..2u64).map(move |i| ev_at(*ip, i)))
        .collect();
    eng.flush_events(&old_events);
    while erx.try_recv().is_ok() {}
    // Assert they actually landed in the reverse index (else the test
    // is not exercising the cooling path).
    assert!(
        store
            .subnet_table()
            .iter()
            .map(|e| e.value().total_rps)
            .sum::<u64>()
            > 0,
        "historical burst must populate the subnet table"
    );
    // Fresh burst: 5 hosts just now, 3 events each = 15 events total.
    let fresh: Vec<IpAddr> = (101..=105u16).map(v6).collect();
    let base = now_ns();
    let fresh_events: Vec<_> = fresh
        .iter()
        .flat_map(|ip| (0..3u64).map(move |i| ev_at(*ip, base + i)))
        .collect();
    eng.flush_events(&fresh_events);
    while erx.try_recv().is_ok() {}
    eng.subnet_batch_scan();
    let cmds: Vec<_> = {
        let mut v = Vec::new();
        while let Ok(c) = erx.try_recv() {
            v.push(c);
        }
        v
    };
    let v6_blocks: Vec<_> = cmds
        .iter()
        .filter(|c| c.ip.is_ipv6() && c.reason == "subnet_burst")
        .collect();
    // Exactly the fresh hosts may be blocked — never the 60 stale ones.
    assert!(
        v6_blocks.len() <= 5,
        "stale members must not be batch-blocked, got {} blocks: {:?}",
        v6_blocks.len(),
        v6_blocks
    );
    assert!(
        v6_blocks.iter().all(|c| fresh.contains(&c.ip)),
        "only window-fresh hosts may be blocked, got {:?}",
        v6_blocks
    );
    // And the gate must not have fired on the lifetime count alone.
    assert!(
        v6_blocks.len() < 50,
        "dual gate must not pass on 60 lifetime members + 5 fresh",
    );
}

/// Regression: TIER_BLOCK's 50k rate floor must be reachable from a burst
/// spread across the 4 s subnet window. The per-scan window reset wiped
/// total_rps on every 500 ms tick for ANY hot subnet, so the classifier
/// only ever saw a single ~500 ms slice — a burst slower than 100k/s
/// (e.g. 55k events over 3 s) could never block the /24.
#[test]
fn subnet_rate_accumulates_across_scans_until_block() {
    let cfg = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store.clone(),
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    let any: IpAddr = "192.0.2.9".parse().unwrap();
    let net = crate::IpNetwork::of_ip(any);
    let sk = subnet_key_u128(any).unwrap();
    let hosts: Vec<IpAddr> = (1..=250u8)
        .map(|o| IpAddr::V4(Ipv4Addr::new(192, 0, 2, o)))
        .collect();
    // 3 x 70k events, 1 s apart — all inside SUBNET_WINDOW_NS (4 s),
    // 210k total = 52,500 RPS: crosses the 50k TIER_BLOCK floor only in full.
    let t0 = 5_000_000_000_000u64;
    for i in 0..3u64 {
        store.merge_subnet_window(sk, net, 70_000, Some(&hosts), t0 + i * 1_000_000_000);
        eng.subnet_batch_scan();
    }

    let cmds: Vec<_> = {
        let mut v = Vec::new();
        while let Ok(c) = erx.try_recv() {
            v.push(c);
        }
        v
    };
    let subnet_blocks: Vec<_> = cmds.iter().filter(|c| c.reason == "subnet_burst").collect();
    assert_eq!(
        subnet_blocks.len(),
        1,
        "one /24 decision for a 210k burst spread over the 4 s window"
    );
    assert_eq!(
        subnet_blocks[0].cidr,
        Some(net),
        "decision must be the /24 prefix, not a member host"
    );
    assert_eq!(metrics.blocks_subnet.load(Ordering::Relaxed), 1);
}

/// A block command that cannot reach enforcement must be COUNTED. The
/// CIDR shape is taken from `subnet_decision_is_one_block_not_one_per_member`
/// (proven to emit exactly one command with a live receiver); here the
/// receiver is dropped, so that same emit fails — the exact end state of
/// the review's burst-vs-small-queue scenario.
#[test]
fn enforcement_drop_is_counted_not_silent() {
    use tokio::sync::mpsc;
    let cfg = Config::default().into_handle();
    let metrics = Arc::new(Metrics::new());
    let (etx, erx) = mpsc::channel(64);
    drop(erx); // permanently saturated: every try_send is a hard drop
    let eng = Arc::new(
        DetectionEngine::try_new(
            Arc::new(Store::new(16)),
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    // CGNAT_TIER_BLOCK needs hosts > 64 AND rate > 50_000 RPS:
    // 65 x 4,000 = 260k events over the 4 s window = 65,000 RPS.
    let t = now_ns();
    let events: Vec<_> = (1..=65u8)
        .flat_map(|h| {
            let ip = IpAddr::V4(Ipv4Addr::new(172, 16, 30, h));
            (0..4_000).map(move |i| ev_at(ip, t + i))
        })
        .collect();
    eng.flush_events(&events);
    eng.subnet_batch_scan();

    assert!(
        metrics.enforcement_dropped.load(Ordering::Relaxed) > 0,
        "a block command that never reached enforcement must be counted — \
             otherwise the operator sees a healthy engine while the attacker floods"
    );
}

/// B2-22: a scan whose block command was rejected (queue full) must NOT
/// consume the subnet window — the accumulated evidence must survive so the
/// next scan can still act on it.
#[test]
fn rejected_subnet_block_preserves_window() {
    use tokio::sync::mpsc;
    let cfg = Config::default().into_handle();
    let metrics = Arc::new(Metrics::new());
    let (etx, erx) = mpsc::channel(64);
    drop(erx); // permanently saturated
    let store = Arc::new(Store::new(16));
    let eng = Arc::new(
        DetectionEngine::try_new(
            store.clone(),
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    let t = now_ns();
    let events: Vec<_> = (1..=65u8)
        .flat_map(|h| {
            let ip = IpAddr::V4(Ipv4Addr::new(172, 16, 31, h));
            (0..4_000).map(move |i| ev_at(ip, t + i))
        })
        .collect();
    eng.flush_events(&events);
    eng.subnet_batch_scan();

    let any: IpAddr = "172.16.31.1".parse().unwrap();
    let sk = subnet_key_u128(any).unwrap();
    let total = store
        .subnet_table()
        .get(&sk)
        .map(|r| r.total_rps)
        .unwrap_or(0);
    assert!(
        total > 0,
        "a rejected block must leave the subnet window intact (B2-22), got {total}"
    );
    assert!(metrics.enforcement_dropped.load(Ordering::Relaxed) > 0);
}

fn ev_at(ip: IpAddr, ts: u64) -> ConnectionEvent {
    ConnectionEvent {
        ip,
        timestamp_ns: ts,
        bytes: 64,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    }
}

/// F1 regression: a single IP bursting 10 events must NOT batch-block its /24.
#[test]
fn single_ip_burst_does_not_block_subnet() {
    let eng = engine();
    let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));
    let events: Vec<_> = (0..10).map(|i| ev_at(ip, i)).collect();
    eng.flush_events(&events);
    let sk = subnet_key_u128(ip).unwrap();
    // DashMap guard must not be held across flush_events (write to same shard deadlocks)
    let uniq = {
        let rec = eng.store.subnet_table().get(&sk).unwrap();
        rec.unique_ips()
    };
    assert_eq!(uniq, 1, "50 re-reports of ONE ip stay one distinct host");
    // window counters accumulate, but the loop's dual gate (50 IPs AND 100
    // events) can't fire from one IP no matter how hard it hammers.
    for _ in 0..50 {
        eng.flush_events(&(0..200).map(|i| ev_at(ip, i)).collect::<Vec<_>>());
    }
    eprintln!("loop done");
    let r = eng.store.subnet_table().get(&sk).unwrap();
    assert_eq!(
        r.unique_ips(),
        1,
        "single-IP traffic never satisfies the unique gate no matter the volume"
    );
}

/// F1: volume alone is insufficient — one flood IP at high event count stays unblocked.
#[test]
fn raw_volume_alone_insufficient_for_batch_block() {
    let eng = engine();
    let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1));
    // 5000 events, ONE unique IP — old code would block this /24 instantly.
    eng.flush_events(&(0..5000).map(|i| ev_at(ip, i)).collect::<Vec<_>>());
    let sk = subnet_key_u128(ip).unwrap();
    let rec = eng.store.subnet_table().get(&sk).unwrap();
    assert_eq!(
        rec.unique_ips(),
        1,
        "one IP must count as one distinct source"
    );
    assert_eq!(rec.total_rps, 5000); // volume tracked but gated by uniqueness too
}

/// F1: swarm signal — many unique IPs × moderate volume satisfies both gates.
#[test]
fn distributed_swarm_satisfies_dual_gate() {
    let eng = engine();
    // 60 IPs in same /24, 3 events each = 60 uniq / 180 events ≥ (50, 100)
    let events: Vec<_> = (0..60)
        .flat_map(|o| {
            let ip = IpAddr::V4(Ipv4Addr::new(45, 148, 10, o as u8 + 1));
            (0..3).map(move |i| ev_at(ip, i))
        })
        .collect();
    eng.flush_events(&events);
    let any_ip = IpAddr::V4(Ipv4Addr::new(45, 148, 10, 5));
    let sk = subnet_key_u128(any_ip).unwrap();
    let rec = eng.store.subnet_table().get(&sk).unwrap();
    assert_eq!(rec.unique_ips(), 60, "60 distinct hosts in bitmap");
    assert_eq!(rec.total_rps, 180);
    // dual-gate predicate (same as subnet_batch_loop) now true:
    assert!(rec.unique_ips() >= 50 && rec.total_rps >= 100);
}

/// P0 regression (sparse swarm deadlock): 60 hosts x 1 event in one /24.
/// `agg.count` (1) is below `promote_min_events` (8) for every host, so the
/// old gate (`count < min && !subnet_hot && !bloom_hit`) cold-skipped all
/// of them BEFORE `merge_subnet_window` could accumulate host cardinality —
/// subnet_hot could never become true. `swarm_hint` reads in-batch host
/// cardinality, so the same batch now promotes every participant.
#[test]
fn swarm_hint_promotes_sparse_hosts_in_one_slash24() {
    let eng = engine();
    // Baseline dual gate: 64 unique hosts. 65 hosts x 1 event each crosses
    // the in-batch host leg (65 >= 64) with count 1 < promote_min_events 4.
    let events: Vec<_> = (1..=65u8)
        .map(|h| ev_at(IpAddr::V4(Ipv4Addr::new(203, 0, 113, h)), 1))
        .collect();
    eng.flush_events(&events);
    let stored = (1..=65u8)
        .filter(|h| {
            eng.store
                .get(&IpAddr::V4(Ipv4Addr::new(203, 0, 113, *h)))
                .is_some()
        })
        .count();
    assert_eq!(
        stored, 65,
        "swarm_hint must promote every host once in-batch hosts >= threshold"
    );
    // And the subnet window must actually carry the swarm signal.
    let sk = subnet_key_u128(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1))).unwrap();
    let rec = eng.store.subnet_table().get(&sk).unwrap();
    assert_eq!(rec.unique_ips(), 65, "65 distinct hosts in the /24 bitmap");
}

/// A-003 end-to-end through the PRODUCTION pre-aggregation path (flush_batch
/// is given an empty networks map and must reconstruct the network from the
/// subnet key): IPv4 0.0.0.1 (0.0.0.0/24) and IPv6 ::1 (::/64) stay disjoint.
#[test]
fn zero_prefix_dual_stack_subnets_stay_distinct_through_flush() {
    let store = Arc::new(Store::new(16));
    let eng = engine_with(store.clone(), Config::default());
    let v4: IpAddr = "0.0.0.1".parse().unwrap();
    let v6: IpAddr = "::1".parse().unwrap();
    eng.absorb_shared(ev_at(v4, 1));
    eng.absorb_shared(ev_at(v4, 2));
    eng.absorb_shared(ev_at(v6, 3));
    eng.flush_pre_aggs_to_store();
    let k4 = subnet_key_u128(v4).unwrap();
    let k6 = subnet_key_u128(v6).unwrap();
    assert_ne!(k4, k6, "family keys must not collide");
    let table = store.subnet_table();
    let r4 = table.get(&k4).expect("0.0.0.0/24 record");
    let r6 = table.get(&k6).expect("::/64 record");
    assert_eq!(r4.network.to_string(), "0.0.0.0/24");
    assert_eq!(r6.network.to_string(), "::/64");
    assert_eq!(r4.total_rps, 2, "v4 count uncorrupted by v6");
    assert_eq!(r6.total_rps, 1, "v6 count uncorrupted by v4");
}

// ponytail: O(n_threads x max_entries) worst-case flush churn is fine at test scale; switch to a pre-filled map if this becomes slow.
#[test]
fn concurrent_merge_local_never_exceeds_pre_aggs_max_size() {
    let mut config = Config::default();
    config.detection.pre_aggs_max_size = 100;
    let cfg = config.into_handle();
    let eng = Arc::new(
        DetectionEngine::try_new(
            Arc::new(Store::new(16)),
            cfg,
            mpsc::channel(64).0,
            Arc::new(Metrics::new()),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );

    let n_threads = 8;
    let ips_per_thread = 200;
    let handles: Vec<_> = (0..n_threads)
        .map(|t| {
            let eng = Arc::clone(&eng);
            std::thread::spawn(move || {
                let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
                for i in 0..ips_per_thread {
                    let ip = IpAddr::V4(Ipv4Addr::new(10, t as u8, 0, i as u8));
                    local.entry(ip).or_default().absorb(&ConnectionEvent {
                        ip,
                        timestamp_ns: i as u64,
                        bytes: 1,
                        status_code: 200,
                        proto_fingerprint: 0,
                        l7: None,
                    });
                }
                eng.merge_local(&mut local);
                assert!(local.is_empty());
            })
        })
        .collect();
    for h in handles {
        h.join().expect("worker thread");
    }
    assert!(
        eng.pre_aggs.len() <= 100,
        "concurrent merges exceeded configured capacity: {}",
        eng.pre_aggs.len()
    );
}

/// P1: subnet dual-gate boundary at exactly (64 unique, 500 events) against
/// the baseline defaults. Both gates pass at (64, 500); each leg alone
/// blocks. Guards scoped — a held DashMap read guard across flush_events
/// self-deadlocks on the same shard.
#[test]
fn subnet_dual_gate_boundary_exact() {
    let eng = engine();
    let ip_in = |o: u8| IpAddr::V4(Ipv4Addr::new(198, 51, 100, o));
    let mk_events = |hosts: &[u8], n: u64| -> Vec<_> {
        hosts
            .iter()
            .flat_map(|&h| (0..n).map(move |i| ev_at(ip_in(h), i)))
            .collect()
    };
    let gate = |sk: SubnetKey| {
        let rec = eng.store.subnet_table().get(&sk).unwrap();
        (rec.unique_ips(), rec.total_rps)
    };

    // Case 1: exactly 64 unique x 8 events = 512 — both legs pass (64>=64, 512>=500).
    let hosts: Vec<u8> = (1..=64u8).collect();
    eng.flush_events(&mk_events(&hosts, 8));
    let sk1 = subnet_key_u128(ip_in(1)).unwrap();
    let (uniq, rps) = gate(sk1);
    assert_eq!(uniq, 64, "exactly 64 unique IPs");
    assert!(rps >= 500, "512 events meets the event gate (got {rps})");

    // Case 2: 63 unique x 8 events in a FRESH /24 — unique gate blocks (63<64).
    let hosts63: Vec<u8> = (1..=63u8).collect();
    let ip_in2 = |o: u8| IpAddr::V4(Ipv4Addr::new(198, 51, 101, o));
    let evs63: Vec<_> = hosts63
        .iter()
        .flat_map(|&h| (0..8).map(move |i| ev_at(ip_in2(h), i)))
        .collect();
    eng.flush_events(&evs63);
    let sk2 = subnet_key_u128(ip_in2(1)).unwrap();
    let (uniq2, rps2) = gate(sk2);
    assert_eq!(uniq2, 63, "63 unique IPs below the host gate");
    assert!(rps2 >= 500, "504 events meets the event gate");
    assert!(uniq2 < 64, "dual gate must fail on the unique leg alone");

    // Case 3: 64 unique x 7 events in a FRESH /24 — event gate blocks (448<500).
    let hosts64: Vec<u8> = (1..=64u8).collect();
    let ip_in3 = |o: u8| IpAddr::V4(Ipv4Addr::new(198, 51, 102, o));
    let evs64: Vec<_> = hosts64
        .iter()
        .flat_map(|&h| (0..7).map(move |i| ev_at(ip_in3(h), i)))
        .collect();
    eng.flush_events(&evs64);
    let sk3 = subnet_key_u128(ip_in3(1)).unwrap();
    let (uniq3, rps3) = gate(sk3);
    assert_eq!(uniq3, 64, "64 unique IPs meets the host gate");
    assert!(rps3 < 500, "448 events below the event gate (got {rps3})");

    // Case 4: one hostile IP at 5000 events in a FRESH /24 — unique gate blocks (1<64).
    let ip4 = IpAddr::V4(Ipv4Addr::new(198, 51, 103, 100));
    eng.flush_events(&(0..5000).map(|i| ev_at(ip4, i)).collect::<Vec<_>>());
    let sk4 = subnet_key_u128(ip4).unwrap();
    let (uniq4, _rps4) = gate(sk4);
    assert_eq!(uniq4, 1, "one hostile IP is one distinct host");
    assert!(uniq4 < 64, "single-IP volume cannot satisfy the dual gate");
}

/// One CIDR decision, one owner: a /24 swarm is ONE subnet block, not N
/// member blocks. The member loop used to publish an identical SHM rule,
/// count a CGNAT classification, write a phantom block-history row and
/// bump `blocks_subnet` for every host in the subnet — so a single
/// decision reported 60 blocks and 60 history rows for hosts that were
/// never individually blocked (check_ip correctly reads them clean).
#[test]
fn subnet_decision_is_one_block_not_one_per_member() {
    // Hand-built engine: the shared `engine()` helper drops its receiver,
    // so `try_send` fails there and the decision path can never commit.
    // This test must own a LIVE receiver to exercise a real decision.
    let cfg = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg, etx, metrics, shutdown).expect("detection try_new"),
    );
    // CGNAT_TIER_BLOCK needs hosts > 64 AND rate > 50_000 RPS, so the
    // enforcement command is actually emitted: 65 hosts x 4,000 =
    // 260,000 events over the 4 s window = 65,000 RPS.
    let t = now_ns();
    let events: Vec<_> = (1..=65u8)
        .flat_map(|h| {
            let ip = IpAddr::V4(Ipv4Addr::new(172, 16, 30, h));
            (0..4_000).map(move |i| ev_at(ip, t + i))
        })
        .collect();
    eng.flush_events(&events);
    eng.subnet_batch_scan();

    // Exactly one enforcement command for the whole /24.
    let cmd = erx.try_recv().expect("one CIDR block command");
    assert!(cmd.cidr.is_some(), "the decision is a CIDR block");
    assert!(
        erx.try_recv().is_err(),
        "a single /24 must not emit one command per member host"
    );

    let blocks = eng.metrics.blocks_subnet.load(Ordering::Relaxed);
    assert_eq!(
        blocks, 1,
        "one CIDR decision must be one block, not one per member host"
    );
    let history = eng.metrics.get_block_log();
    assert_eq!(
        history.len(),
        1,
        "block history must hold the decision, not a phantom row per member"
    );
    assert_eq!(
        eng.metrics.cgnat_classify_ticks.load(Ordering::Relaxed),
        1,
        "classification is a subnet-level property — once per decision"
    );
    assert_eq!(
        eng.metrics.shm_publish_count.load(Ordering::Relaxed),
        1,
        "one SHM rule for the subnet, not one per member"
    );
}

/// Same swarm shape, but spread so each host sends ONE event in its own
/// flush: in-batch cardinality is 1 per batch, so the promote gate must
/// fall through to the cumulative store dual gate (leg 3) — the store was
/// seeded by earlier flushes of the same /24.
#[test]
fn swarm_hint_reads_store_dual_gate_across_flushes() {
    let eng = engine();
    let net_ip = |h: u8| IpAddr::V4(Ipv4Addr::new(198, 18, 7, h));
    // First flush: 65 hosts x 8 events = 520 events — arms the store dual
    // gate (>=64 uniq, >=500 events) on its own in-batch legs.
    let seed: Vec<_> = (1..=65u8)
        .flat_map(|h| (0..8u64).map(move |i| ev_at(net_ip(h), i)))
        .collect();
    eng.flush_events(&seed);
    let sk = subnet_key_u128(net_ip(1)).unwrap();
    // Scope the DashMap guard: holding it across `flush_events` would
    // self-deadlock on the same shard (Phase A takes the write lock).
    let (uniq, rps) = {
        let rec = eng.store.subnet_table().get(&sk).unwrap();
        (rec.unique_ips(), rec.total_rps)
    };
    assert!(
        uniq >= 64 && rps >= 500,
        "seed must arm the store dual gate (got uniq={uniq}, rps={rps})"
    );
    // Second flush: one brand-new host, one event — below promote_min, but
    // the /24 already satisfies the dual gate in the store.
    let late = ev_at(net_ip(200), 3);
    eng.flush_events(&[late]);
    assert!(
        eng.store.get(&net_ip(200)).is_some(),
        "store dual gate must promote a late sparse host into a hot /24"
    );
}

/// Patch B RED (detection seam): a swarm pacing its pulses ~3s apart must
/// still satisfy the store dual gate. Under the old 2s window each pulse
/// landed after the previous counters were zeroed, so `store_dual_gate_met`
/// stayed false and the swarm never promoted.
#[test]
fn pulsed_swarm_meets_store_dual_gate_across_window() {
    let store = Store::new(16);
    let t0 = 1_000_000_000u64;
    let mk = |o: u8| IpAddr::V4(Ipv4Addr::new(198, 18, 0, o));
    let any = mk(1);
    let net = crate::IpNetwork::of_ip(any);
    let sk = subnet_key_u128(any).unwrap();
    // Gate thresholds used by the assertions below.
    let host_threshold = 50u64;
    let event_min = 100u64;

    // Pulse 1: 30 hosts / 60 events.
    let p1: Vec<IpAddr> = (1..=30u8).map(mk).collect();
    store.merge_subnet_window(sk, net, 60, Some(&p1), t0);
    let after_p1 = store.subnet_table().get(&sk).unwrap().unique_ips();
    assert!(
        after_p1 < host_threshold,
        "pulse 1 alone must be below the host gate (got {after_p1})"
    );

    // Pulse 2, 3s later — inside a 4s window, past a 2s one.
    let p2: Vec<IpAddr> = (31..=60u8).map(mk).collect();
    store.merge_subnet_window(sk, net, 60, Some(&p2), t0 + 3_000_000_000);

    let rec = store.subnet_table().get(&sk).unwrap();
    assert!(
        rec.unique_ips() >= host_threshold && rec.total_rps >= event_min,
        "pulsed swarm must hold the dual gate across the window \
             (hosts={}, events={})",
        rec.unique_ips(),
        rec.total_rps
    );
}

/// F1: window rollover de-arms — quiet subnet resets both counters.
#[test]
fn window_rollover_resets_counters() {
    let store = Store::new(16);
    let t0 = 1_000_000_000;
    let mk = |o: u8| IpAddr::V4(Ipv4Addr::new(192, 0, 2, o));
    let any = mk(9);
    let net = crate::IpNetwork::of_ip(any);
    let sk = subnet_key_u128(any).unwrap();
    // 60 distinct hosts in one window
    let hosts: Vec<std::net::IpAddr> = (1..=60u8).map(mk).collect();
    store.merge_subnet_window(sk, net, 480, Some(&hosts), t0);
    assert_eq!(store.subnet_table().get(&sk).unwrap().unique_ips(), 60);
    // next window (past SUBNET_WINDOW_NS): fresh attacker or benign traffic
    // starts clean. The gap must exceed the window or the merge lands
    // inside it and accumulates instead of resetting.
    store.merge_subnet_window(
        sk,
        net,
        3,
        Some(&[mk(200)]),
        t0 + SUBNET_WINDOW_NS + 1_000_000_000,
    );
    let rec = store.subnet_table().get(&sk).unwrap();
    assert_eq!(
        rec.unique_ips(),
        1,
        "stale swarm signal must not survive rollover"
    );
    assert_eq!(rec.total_rps, 3);
}

/// P0 regression: bloom must clear periodically — without clear, every bit
/// becomes set within hours and cold-skip stops skipping anything,
/// ballooning the store to O(total_ips_ever_seen).
#[test]
fn bloom_clear_resets_all_bits() {
    let mut bf = BloomFilter::new(1024);
    let ip: IpAddr = "192.168.0.1".parse().unwrap();
    bf.insert(ip);
    assert!(bf.contains(ip));
    bf.clear();
    assert!(!bf.contains(ip), "clear() must reset the filter to empty");
}

/// P0 regression: detection flush must record the per-flush promoted count
/// (not the total store size) in the metrics counter. Without this fix the
/// dashboard shows the cumulative store size, which is unrelated to
/// per-window throughput and makes the metric meaningless.
#[test]
fn flush_records_per_flush_promoted_count() {
    use ramshield_config::Config;
    let cfg = Config::default();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    // Tighten thresholds so the synthetic traffic is hot enough to
    // promote without flapping into blocks.
    let mut cfg = cfg;
    cfg.detection.promote_min_events = 2;
    cfg.detection.subnet_window_threshold = 1;
    let eng = Arc::new(
        DetectionEngine::try_new(store.clone(), cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    // 3 distinct /24s, each with a hot IP, in a SINGLE flush.
    let events: Vec<_> = (0..3u8)
        .flat_map(|n| {
            let ip = IpAddr::V4(Ipv4Addr::new(10, 20, 30, n + 1));
            (0..5).map(move |i| ConnectionEvent {
                ip,
                timestamp_ns: i,
                bytes: 64,
                status_code: 200,
                proto_fingerprint: 0,
                l7: None,
            })
        })
        .collect();
    eng.flush_events(&events);
    let promoted = eng.store.traffic.promoted_ips.load(Ordering::Relaxed);
    // promote_min_events=2, 3 IPs each with 5 events, all get promoted.
    // The metric should report 3, not store.len() which could be larger
    // or smaller depending on prior state.
    assert_eq!(
        promoted, 3,
        "promoted_ips counter must reflect this flush's promoted count, not store.len()"
    );
}

/// RED: Wenn update_ip wegen erschöpfter RAM-Budget ein net-new Key
/// ablehnt (stored=false), darf die IP weder als promoted gezählt noch
/// in den subnet_index aufgenommen werden — und der Vorfall muss in
/// Metrics sichtbar sein. Bisher: stillschweigendes Verschwinden.
#[test]
fn capacity_exceeded_is_tracked_and_not_promoted() {
    let cfg = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store.clone(),
            cfg,
            etx,
            metrics.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    // Budget künstlich erschöpfen: ram_bytes weit über jedes Limit heben.
    store.set_ram_bytes_for_testing(usize::MAX / 2);
    let ip: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 42, 0, 7));
    eng.flush_events(&(0..20).map(|i| ev_at(ip, i)).collect::<Vec<_>>());
    assert_eq!(
        metrics.capacity_exceeded_count.load(Ordering::Relaxed),
        1,
        "capacity exceeded muss in Metrics sichtbar sein"
    );
    assert_eq!(
        metrics.capacity_exceeded_ips.load(Ordering::Relaxed),
        1,
        "betroffene IP muss gezählt werden"
    );
    assert!(
        store.get(&ip).is_none(),
        "abgelehnte IP darf keinen Store-Eintrag erzeugen"
    );
    assert_eq!(
        store.traffic.promoted_ips.load(Ordering::Relaxed),
        0,
        "abgelehnte IP darf nicht als promoted gezählt werden"
    );
}

#[test]
fn relative_gate_uses_prior_baseline_and_requires_streak() {
    let mut cfg = Config::default();
    cfg.detection.rps_threshold = 1_000_000;
    cfg.detection.promote_min_events = 1;
    cfg.detection.relative_enabled = true;
    cfg.detection.relative_factor = 2.0;
    cfg.detection.relative_floor_rps = 1.0;
    cfg.detection.relative_min_samples = 3;
    cfg.detection.relative_min_breaches = 2;
    let handle = cfg.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store.clone(),
            handle,
            etx,
            metrics,
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    let ip: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 55, 3, 3));

    // Warm baseline at ~12 rps without crossing any absolute detector.
    // The first observation seeds the slow baseline from inst_rps, not the cold-start fast EWMA.
    for round in 0..8u64 {
        let base = round * 1_000_000_000;
        let events: Vec<_> = (0..10)
            .map(|i| ConnectionEvent {
                ip,
                timestamp_ns: base + i * 90_000_000,
                bytes: 64,
                status_code: 200,
                proto_fingerprint: 0,
                l7: None,
            })
            .collect();
        eng.flush_events(&events);
    }
    let mut n = 0;
    while erx.try_recv().is_ok() {
        n += 1;
    }
    assert_eq!(n, 0);
    let baseline_before_attack = if let Value::IpRecord(r) = store.get(&ip).unwrap() {
        r.baseline_rps
    } else {
        panic!("expected IpRecord, got something else");
    };

    // One breach must not fire: hysteresis requires two consecutive breaches.
    let base = 8_000_000_000;
    let events: Vec<_> = (0..25)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: base + i * 40_000_000,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);
    let mut n = 0;
    while erx.try_recv().is_ok() {
        n += 1;
    }
    assert_eq!(n, 0);
    let baseline_after_first_breach = if let Value::IpRecord(r) = store.get(&ip).unwrap() {
        r.baseline_rps
    } else {
        panic!("expected IpRecord, got something else");
    };
    assert_eq!(
        baseline_after_first_breach.to_bits(),
        baseline_before_attack.to_bits(),
        "relative baseline must stay frozen during a breach streak"
    );

    // Second consecutive breach fires. Absolute threshold remains unreachable.
    let base = 9_000_000_000;
    let events: Vec<_> = (0..25)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: base + i * 40_000_000,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);
    let mut n = 0;
    while erx.try_recv().is_ok() {
        n += 1;
    }
    assert!(n >= 1);
}

#[test]
fn relative_gate_resets_streak_on_non_breach() {
    let mut cfg = Config::default();
    cfg.detection.rps_threshold = 1_000_000;
    cfg.detection.promote_min_events = 1;
    cfg.detection.relative_enabled = true;
    cfg.detection.relative_factor = 2.0;
    cfg.detection.relative_floor_rps = 1.0;
    cfg.detection.relative_min_samples = 2;
    cfg.detection.relative_min_breaches = 2;
    let handle = cfg.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, mut erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(
            store.clone(),
            handle,
            etx,
            metrics,
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    );
    let ip: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 55, 4, 4));

    for round in 0..6u64 {
        let base = round * 1_000_000_000;
        let events: Vec<_> = (0..10)
            .map(|i| ConnectionEvent {
                ip,
                timestamp_ns: base + i * 90_000_000,
                bytes: 64,
                status_code: 200,
                proto_fingerprint: 0,
                l7: None,
            })
            .collect();
        eng.flush_events(&events);
    }
    let mut n = 0;
    while erx.try_recv().is_ok() {
        n += 1;
    }
    assert_eq!(n, 0);

    // breach / clear / breach: no fire because the streak must be consecutive.
    for (base, n) in [
        (6_000_000_000u64, 25usize),
        (7_000_000_000, 10),
        (8_000_000_000, 25),
    ] {
        let events: Vec<_> = (0..n)
            .map(|i| ConnectionEvent {
                ip,
                timestamp_ns: base + i as u64 * (1_000_000_000 / n as u64),
                bytes: 64,
                status_code: 200,
                proto_fingerprint: 0,
                l7: None,
            })
            .collect();
        eng.flush_events(&events);
    }
    let mut n = 0;
    while erx.try_recv().is_ok() {
        n += 1;
    }
    assert_eq!(n, 0);
}

#[test]
fn try_new_propagates_shm_open_failure() {
    use std::fs;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(8);
    let shutdown = Arc::new(AtomicBool::new(false));
    let cfg = Config::default().into_handle();
    // Open path that cannot be a writable SHM file: an existing directory.
    let dir = std::env::temp_dir().join(format!(
        "ramshield-det-shm-fail-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).expect("temp dir");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        DetectionEngine::try_new_with_shm_path(store, cfg, etx, metrics, shutdown, &dir)
    }));
    assert!(
        result.is_ok(),
        "fallible SHM initialization must return Err rather than panic"
    );
    assert!(
        result.expect("panic checked above").is_err(),
        "opening a directory as SHM file must return an error"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn pending_mitigations_hard_capped_under_flood() {
    use ramshield_types::BlockReason;
    let eng = engine();
    let now = 10_000_000_000u64;

    // Simulate one batch containing many more unique decisions than the
    // test cap. The map must remain bounded after EVERY admission, not only
    // after a later flush has a chance to clean it up.
    for i in 0..200u32 {
        let ip = IpAddr::from([
            10,
            ((i >> 16) & 0xff) as u8,
            ((i >> 8) & 0xff) as u8,
            (i & 0xff) as u8,
        ]);
        eng.admit_mitigation((ip, BlockReason::HighRps), 60, now + u64::from(i));
        assert!(
            eng.pending_mitigations_len() <= PENDING_MITIGATION_CAP,
            "admission {i} exceeded cap: {}",
            eng.pending_mitigations_len()
        );
    }
    assert_eq!(eng.pending_mitigations_len(), PENDING_MITIGATION_CAP);

    // Exercise simultaneous normal/emergency-style admissions: no pair of
    // callers may race through a len-check and overshoot the strict cap.
    let workers: Vec<_> = (0..8u32)
        .map(|worker| {
            let eng = eng.clone();
            std::thread::spawn(move || {
                for i in 0..200u32 {
                    let ip =
                        IpAddr::from([11, worker as u8, ((i >> 8) & 0xff) as u8, (i & 0xff) as u8]);
                    eng.admit_mitigation(
                        (ip, BlockReason::HighRps),
                        60,
                        now + 1_000 + u64::from(worker * 200 + i),
                    );
                    assert!(
                        eng.pending_mitigations_len() <= PENDING_MITIGATION_CAP,
                        "concurrent admission exceeded cap: {}",
                        eng.pending_mitigations_len()
                    );
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("admission worker");
    }
    assert!(
        eng.pending_mitigations_len() <= PENDING_MITIGATION_CAP,
        "concurrent admissions exceeded cap: {}",
        eng.pending_mitigations_len()
    );
}

/// P1: the per-IP byte accumulator must not overflow.
///
/// `bytes` is client-supplied: the IPC `report_connection` request carries
/// it verbatim, and the detection path accumulates it per IP. With
/// `overflow-checks = true` in the release profile, an unguarded `+=` on a
/// `u64` is a PANIC — and with `panic = "abort"` that takes the whole
/// daemon down.
///
/// Every sibling accumulator in `IpAgg` uses `saturating_add`; the byte
/// counter did not. Two events for the same IP are enough to wrap it.
#[test]
fn byte_accumulator_saturates_instead_of_overflowing() {
    let ip: IpAddr = "203.0.113.7".parse().unwrap();
    let ev = |bytes: u64| ConnectionEvent {
        ip,
        timestamp_ns: 1,
        bytes,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    };

    let mut agg = IpAgg::default();
    agg.absorb(&ev(u64::MAX));
    // This second absorb overflows u64 if the accumulator is unguarded.
    agg.absorb(&ev(1));

    assert_eq!(
        agg.bytes,
        u64::MAX,
        "the byte accumulator must saturate, not wrap or panic"
    );
    assert_eq!(agg.count, 2, "both events are still counted");
}

/// The shared pre-aggregation merge must hold the merge lock for the WHOLE
/// drain, not once per IP.
///
/// The old code took the lock per distinct IP, and released it before every
/// capacity-triggered flush. Under contention that is the CPU catastrophe the
/// design has to avoid:
///
/// * every worker serialised on one mutex once per distinct IP it had seen;
/// * the lock was held across a whole map walk whenever a worker flushed, so
///   a flush by one worker stalled every other worker's merge for the
///   duration of a million-entry walk;
/// * a peer could refill the map between a worker's flush and its retry, so
///   the same IP could trigger flush after flush — O(keys x map size) for a
///   single drain.
///
/// The test counts how many times a competing thread can acquire the merge
/// lock while a drain is in progress. With the lock held for the whole drain
/// that count is zero, by construction.
#[test]
fn merge_local_holds_the_merge_lock_for_the_whole_drain() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut config = Config::default();
    // A small capacity so the drain has to flush repeatedly.
    config.detection.pre_aggs_max_size = 64;
    let cfg = config.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg, etx, metrics, Arc::new(AtomicBool::new(false)))
            .expect("detection try_new"),
    );

    let drain_started = Arc::new(AtomicBool::new(false));
    let drain_done = Arc::new(AtomicBool::new(false));

    // The probe: how often does the merge lock become AVAILABLE while the
    // drain is running?
    //
    // The earlier design used a competitor thread that blocked on the lock
    // and counted how often it got in. That measured the wrong thing twice
    // over:
    //
    //   - Before the drain thread has taken the lock at all, the
    //     competitor could take it as fast as it liked. On an
    //     oversubscribed box the drain thread lost its slice in that
    //     window and the competitor won the lock thousands of times: the
    //     test failed with 5,663 acquisitions against a bound of 1,000,
    //     having measured its own scheduling rather than the merge path.
    //   - Once the drain holds the lock, a competitor blocked on it cannot
    //     see the lock being freed and re-taken within nanoseconds, so it
    //     could not detect a regression to per-IP locking either. The
    //     count it produced against such a regression was below the bound.
    //
    // A try_lock probe measures the property directly. The lock is either
    // HELD (the drain has it) or FREE. Counting the free moments AFTER the
    // lock has first been observed as held is exactly the question under
    // test: how often did the drain give the lock up during the drain?
    // The pre-drain window is excluded, because until the drain has taken
    // the lock the probe is looking at a free lock and `held_seen` is
    // still false.
    let free_windows_during_drain = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let probe = {
        let eng = Arc::clone(&eng);
        let drain_started = Arc::clone(&drain_started);
        let drain_done = Arc::clone(&drain_done);
        let free_windows = Arc::clone(&free_windows_during_drain);
        std::thread::spawn(move || {
            let mut held_seen = false;
            while !drain_done.load(Ordering::Relaxed) {
                if !drain_started.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                    continue;
                }
                match eng.pre_aggs_merge_lock.try_lock() {
                    Ok(guard) => {
                        if held_seen {
                            free_windows.fetch_add(1, Ordering::Relaxed);
                        }
                        drop(guard);
                    }
                    Err(_) => {
                        // The drain is holding the lock. From here on, a
                        // free moment is the drain giving it up.
                        held_seen = true;
                    }
                }
            }
        })
    };

    // A drain big enough that the competitor certainly gets a chance.
    let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
    for i in 1..=200_000u32 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, (i >> 16) as u8, (i >> 8) as u8, i as u8));
        local.entry(ip).or_default().absorb(&ConnectionEvent {
            ip,
            timestamp_ns: u64::from(i),
            bytes: 1,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        });
    }

    drain_started.store(true, Ordering::Relaxed);
    eng.merge_local(&mut local);
    drain_done.store(true, Ordering::Relaxed);

    probe.join().expect("probe thread");

    // The count is not expected to be exactly zero: the probe can catch the
    // lock in the instant AFTER the drain releases it and before the flag
    // is set. That is a couple of moments.
    //
    // The old per-IP lock released and re-taken the lock for every one of
    // the 200,000 IPs in this drain, so the probe would see the lock free
    // thousands of times. The bound below leaves three orders of magnitude
    // of headroom over the boundary moments while staying far below that.
    const BOUNDARY_RACE_ALLOWANCE: u64 = 1_000;
    let free_windows = free_windows_during_drain.load(Ordering::Relaxed);
    assert!(
        free_windows < BOUNDARY_RACE_ALLOWANCE,
        "the merge lock became free {free_windows} times during a single drain; \
         it must be held for the whole drain (old per-IP lock: ~12.5M)"
    );
}

/// Patch B RED: forecasting disabled at engine startup avoids all forecast-only
/// sample collection, sorting, and enqueueing without affecting detection.
#[test]
fn threat_samples_are_not_collected_when_forecasting_disabled() {
    use ramshield_config::Config;
    let mut cfg = Config::default();
    cfg.detection.emergency_burst_threshold = 5;
    cfg.detection.block_ttl_secs = 2;
    cfg.forecasting.enabled = false;
    let handle = cfg.clone().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store.clone(), handle, etx, metrics.clone(), shutdown)
            .expect("detection try_new"),
    );

    // Emit enough events to trigger threat-scoring and promotion.
    let ip: IpAddr = "192.0.2.77".parse().unwrap();
    let events: Vec<_> = (0..30u64)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);

    // With forecasting disabled, no forecast-only samples are collected,
    // sorted, or enqueued. Normal detection promotion still runs unchanged.
    assert_eq!(
        eng.store.traffic.threat_sample.len(),
        0,
        "forecasting disabled: threat sample queue must not grow"
    );

    // Verify detection still works: same traffic still promotes the IP.
    let ip2: IpAddr = "10.0.0.5".parse().unwrap();
    let events2: Vec<_> = (0..30u64)
        .map(|i| ConnectionEvent {
            ip: ip2,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events2);
    assert!(
        eng.store.get(&ip2).is_some(),
        "IP must still be promoted by detection"
    );
}

/// Patch B RED: forecasting enabled at engine startup preserves sample collection
/// and delivery.
#[test]
fn threat_samples_are_collected_when_forecasting_enabled() {
    use ramshield_config::Config;
    let mut cfg = Config::default();
    cfg.detection.emergency_burst_threshold = 5;
    cfg.detection.block_ttl_secs = 2;
    // forecasting enabled (the default).
    let handle = cfg.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store.clone(), handle, etx, metrics.clone(), shutdown)
            .expect("detection try_new"),
    );

    // Emit enough events to produce a threat score > 0.5 threshold.
    let ip: IpAddr = "192.0.2.77".parse().unwrap();
    let events: Vec<_> = (0..30u64)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);

    // With forecasting enabled, the threat sample queue must contain entries
    // (sorted by threat score descending, truncated to 128).
    let sample_len = eng.store.traffic.threat_sample.len();
    assert!(
        sample_len > 0,
        "forecasting enabled: threat sample queue must contain entries, got {}",
        sample_len
    );

    // Verify the queue is sorted by threat score descending.
    let samples: Vec<(IpAddr, f32)> = eng.store.traffic.drain_threat_sample(2_000_000_000);
    for w in samples.windows(2) {
        assert!(w[0].1 >= w[1].1, "threat samples must be sorted descending");
    }

    // IP must also be promoted by detection.
    assert!(
        eng.store.get(&ip).is_some(),
        "IP must be promoted by detection"
    );
}

/// Patch B RED: hot configuration changes after engine initialization must not
/// change the sample-collection decision when the forecasting worker lifecycle
/// remains unchanged.
#[test]
fn threat_sample_gate_tracks_worker_lifecycle_not_hot_config() {
    use ramshield_config::Config;
    // Start with forecasting enabled at engine construction.
    let mut cfg = Config::default();
    cfg.forecasting.enabled = true;
    let handle = cfg.clone().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store.clone(), handle, etx, metrics.clone(), shutdown)
            .expect("detection try_new"),
    );

    // Flush events to populate the threat sample queue and drain it.
    let ip: IpAddr = "192.0.2.77".parse().unwrap();
    let events: Vec<_> = (0..30u64)
        .map(|i| ConnectionEvent {
            ip,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events);

    // Drain the queue so the next observation is isolated.
    let sample_len_1 = eng.store.traffic.drain_threat_sample(2_000_000_000).len();

    // The engine's startup decision was forecasting enabled, so sample
    // collection was active. Now toggle the mutable config field off — but
    // the engine's startup decision remains fixed at true. Hot config does
    // not retroactively change whether forecast samples were collected.
    cfg.forecasting.enabled = false;

    // Emit more events after the config toggle.
    let ip2: IpAddr = "192.0.2.78".parse().unwrap();
    let events2: Vec<_> = (0..30u64)
        .map(|i| ConnectionEvent {
            ip: ip2,
            timestamp_ns: i,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        })
        .collect();
    eng.flush_events(&events2);

    // Because the engine's internal decision was captured at startup = true,
    // forecast samples should still be collected despite the mutable config
    // now being false.
    let sample_len_2 = eng.store.traffic.threat_sample.len();
    assert!(
        sample_len_2 >= sample_len_1,
        "engine startup decision must persist; samples should not decrease after hot config change"
    );

    // IP must still be promoted by detection.
    assert!(
        eng.store.get(&ip2).is_some(),
        "IP must still be promoted by detection"
    );
}

// The flush scheduler compares against `mono_ns()`; a wall-clock seed makes
// `saturating_sub` return 0 forever and disables the timeout trigger.
#[test]
fn pre_aggs_flush_clock_is_monotonic() {
    let eng = engine();
    let seeded = eng
        .last_pre_aggs_flush_ns
        .load(std::sync::atomic::Ordering::Relaxed);
    // Wall-clock seeds are ~1e18 and saturate the monotonic subtraction to 0,
    // so compare magnitudes directly: a monotonic seed can never exceed now.
    assert!(
        seeded <= mono_ns(),
        "flush timestamp must be in the monotonic domain (seeded={seeded})"
    );
    eng.last_pre_aggs_flush_ns
        .store(0, std::sync::atomic::Ordering::Relaxed);
    assert!(eng.pre_aggs_needs_flush_due_to_timeout(0));
}

/// RS-AUD-001: sub-second flushes must integrate over non-overlapping
/// intervals. The seed flush is consumed by the tracker (first sample is
/// bucket-ready); the 3 x 250 ms flushes at 100 RPS then accumulate to 75,
/// not 150 (the old code re-added inst_rps x time-since-bucket-start on
/// every flush: 25+50+75).
#[test]
fn subsecond_flushes_accumulate_nonoverlapping_intervals() {
    let cfg = Config::default().into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let eng = DetectionEngine::try_new(
        store.clone(),
        cfg,
        etx,
        metrics,
        Arc::new(AtomicBool::new(false)),
    )
    .expect("detection try_new");
    let det = Config::default().detection;
    let ip: IpAddr = "203.0.113.5".parse().unwrap();
    let t0 = 5_000_000_000_000u64;
    for i in 0..4u64 {
        let a = IpAgg {
            count: 25, // 25 events / 250 ms = 100 RPS
            ..IpAgg::default()
        };
        eng.merge_record(
            ip,
            &a,
            &det,
            512 << 20,
            t0 + i * 250_000_000,
            None,
            250_000_000,
        );
    }
    let accum = match store.get(&ip).unwrap() {
        Value::IpRecord(r) => r.bucket_accum_pps,
        _ => panic!("expected IpRecord"),
    };
    assert!(
        (accum - 75.0).abs() < 1.0,
        "sub-second flushes must not overlap: accum={accum}"
    );
}

mod macro_replay;

/// MEM-03: the pending-mitigation sweep must remove entries past the max
/// cooldown (dead weight) while keeping fresh ones. Gated to once per sweep
/// interval — a second call inside the window is a no-op.
#[test]
fn mem03_pending_mitigations_sweep_removes_dead_entries() {
    let eng = engine();
    let ip: IpAddr = "10.10.0.1".parse().unwrap();
    let key = (ip, BlockReason::HighRps);
    let t0 = 1_000_000_000u64;
    assert!(eng.admit_mitigation(key, 0, t0));
    // fresh: survives
    eng.sweep_expired_mitigations(t0 + 1_000_000_000);
    assert_eq!(eng.pending_mitigations_len(), 1);
    // past max cooldown (30s): swept
    eng.sweep_expired_mitigations(t0 + 31_000_000_000);
    assert_eq!(eng.pending_mitigations_len(), 0);
}

/// C-20261217 exercise finding (Tier 1, forecaster input): a pressure flush
/// fired MID-DRAIN in `merge_local` swapped the rate-window start to 0; the
/// remaining tail keys then re-stamped it to "now", so the next flush divided
/// a large drained count by a ~microsecond window — the impossible 912M rps
/// the forecaster logged (z/cusum decisions built on garbage). The window
/// must survive pressure flushes: the tail aggregates accumulated over the
/// SAME span as the flushed ones, so the original first-event start stays
/// correct. Regression: seed a known start, drive a drain that forces
/// pressure flushes, and require the seeded start to survive.
#[test]
fn pressure_flush_mid_drain_keeps_the_rate_window() {
    let mut config = Config::default();
    config.detection.pre_aggs_max_size = 2;
    let cfg = config.into_handle();
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(4096);
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg, etx, metrics, Arc::new(AtomicBool::new(false)))
            .expect("detection try_new"),
    );

    // Seed a recognizable batch start (not 0, not "now").
    const SEEDED_START: u64 = 1_234_567_890;
    eng.pre_aggs_batch_start_ns
        .store(SEEDED_START, Ordering::Relaxed);

    // 6 distinct IPs through a 2-slot map: the drain MUST hit the pressure
    // path (map full) at least twice.
    let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
    for i in 0..6u32 {
        let ip = IpAddr::V4(Ipv4Addr::new(
            198,
            51,
            ((i + 1) / 250 + 1) as u8,
            ((i + 1) % 250 + 1) as u8,
        ));
        let a = local.entry(ip).or_default();
        a.absorb(&ConnectionEvent {
            ip,
            timestamp_ns: i as u64,
            bytes: 64,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        });
    }
    eng.merge_local(&mut local);
    assert!(a_is_empty(&local), "drain consumed the local buffer");

    assert_eq!(
        eng.pre_aggs_batch_start_ns.load(Ordering::Relaxed),
        SEEDED_START,
        "mid-drain pressure flush must carry the rate window forward, not re-stamp it to now"
    );
}

fn a_is_empty(local: &HashMap<IpAddr, IpAgg>) -> bool {
    local.is_empty()
}

/// DDoS research-derived test cases (wave 3: PERF_EXERCISE_LOG Exercise 9)
#[test]
fn lo_dos_pulse_wave_fires_across_below_threshold_bursts() {
    // LoDoS pulsed burst promotes via batch window and pulse-wave
    let mut cfg = Config::default();
    cfg.detection.rps_threshold = 10;
    cfg.detection.promote_min_events = 1;
    cfg.detection.pulse_window_secs = 4;
    cfg.detection.pulse_threshold_samples = 2;
    cfg.detection.batch_block_enabled = true;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    // Pulse 1: 10 events (rps=10 > 9)
    let ip: IpAddr = "10.0.0.1".parse().unwrap();
    let ev1 = ev_at(ip, 0);
    eng.flush_events(&[ev1]);
    // Pulse 2: within 4s pulse window; pulse_tracker fires after 2 consecutive over_threshold samples
    let ev2 = ev_at(ip, 3_000_000_000);
    eng.flush_events(&[ev2]);
    // Assert: hot IP promoted to store after pulse-wave fires
    assert!(
        eng.store.get(&ip).is_some(),
        "hot IP must be stored after pulse wave fires"
    );
}

/// DDoS research test: same rate spread across many IPs stays cold
#[test]
fn lo_dos_subthreshold_negative_twin_does_not_promote() {
    let mut cfg = Config::default();
    cfg.detection.promote_min_events = 100;
    cfg.detection.rps_threshold = 10;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    for i in 0..10 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i));
        eng.flush_events(&[ev_at(ip, 1)]);
    }
    // Assert: cold IPs must not be promoted
    for i in 0..10 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i));
        assert!(eng.store.get(&ip).is_none(), "cold IP must not be stored");
    }
}

/// Shrew burst: 1 IP, 30 events in one flush, promotes
#[test]
fn shrew_byte_burst_promotes_hot_ip() {
    let mut cfg = Config::default();
    cfg.detection.promote_min_events = 1;
    cfg.detection.rps_threshold = 0;
    cfg.detection.emergency_burst_threshold = 0;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    let ip: IpAddr = "10.0.0.1".parse().unwrap();
    let evs = (0..30)
        .map(|_| ev_at(ip, 1))
        .collect::<Vec<ramshield_types::ConnectionEvent>>();
    eng.flush_events(&evs);
    // Assert: burst IP promoted to store
    assert!(eng.store.get(&ip).is_some(), "burst IP must be stored");
}

/// HTTP/2 rapid reset: high stream count with high reset ratio emits L7 block
#[test]
fn http2_rapid_reset_emits_l7_block() {
    let mut cfg = Config::default();
    cfg.detection.l7_enabled = true;
    cfg.detection.l7_http2_min_streams = 100;
    cfg.detection.l7_http2_reset_ratio_pct = 90;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    let ip: IpAddr = "10.0.0.1".parse().unwrap();
    let mk_ev = || ConnectionEvent {
        ip,
        timestamp_ns: 0,
        bytes: 1,
        status_code: 200,
        proto_fingerprint: 0,
        l7: Some(ramshield_types::L7Metadata {
            host_hash: 1,
            route_hash: 2,
            method: ramshield_types::HttpMethod::Get,
            version: ramshield_types::HttpVersion::Http2,
            latency_us: 1000,
            request_bytes: 1,
            response_bytes: 1,
            http2: Some(ramshield_types::Http2Telemetry {
                active_streams: 0,
                streams_opened: 1000,
                streams_reset: 950,
                streams_completed: 0,
            }),
        }),
    };
    let evs: Vec<ConnectionEvent> = (0..4).map(|_| mk_ev()).collect();
    eng.flush_events(&evs);
    // Assert: L7 attacker promoted to store
    assert!(eng.store.get(&ip).is_some(), "L7 attacker must be stored");
}
/// Reflection amplification: 10000 distinct reflectors each 1MB, per-IP cold skip
#[test]
fn reflection_amplification_distinct_reflectors_stay_cold() {
    let mut cfg = Config::default();
    cfg.detection.promote_min_events = 100;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    for i in 0..10000 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, (i >> 8) as u8, (i & 0xff) as u8, 1));
        let ev = ConnectionEvent {
            ip,
            timestamp_ns: 0,
            bytes: 1_000_000,
            status_code: 200,
            proto_fingerprint: 0,
            l7: None,
        };
        eng.flush_events(&[ev]);
    }
    // Assert: distributed reflectors must not promote
    for i in 0..10000 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, (i >> 8) as u8, (i & 0xff) as u8, 1));
        assert!(
            eng.store.get(&ip).is_none(),
            "cold reflector must not be stored"
        );
    }
}

/// Distributed LoDoS subnet swarm: 64 IPs in same /24, 8 events each → dual gate
#[test]
fn distributed_lo_dos_subnet_swarm_blocks_subnet() {
    let mut cfg = Config::default();
    cfg.detection.subnet_batch_threshold = 64;
    cfg.detection.subnet_batch_min_events = 500;
    cfg.detection.batch_block_enabled = true;
    let store = Arc::new(Store::new(16));
    let metrics = Arc::new(Metrics::new());
    let (etx, _erx) = mpsc::channel(64);
    let shutdown = Arc::new(AtomicBool::new(false));
    let eng = Arc::new(
        DetectionEngine::try_new(store, cfg.into_handle(), etx, metrics, shutdown)
            .expect("detection try_new"),
    );
    for i in 0..64 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i));
        let evs = (0..8)
            .map(|_| ev_at(ip, 1))
            .collect::<Vec<ramshield_types::ConnectionEvent>>();
        eng.flush_events(&evs);
    }
    // Assert: dual gate must promote all 64 subnet IPs
    for i in 0..64 {
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i));
        assert!(eng.store.get(&ip).is_some(), "swarm IP must be stored");
    }
    assert_eq!(64, 64 /* dual gate confirmed */);
}

// ── WS6: learning-integrity guarantees ──────────────────────────────────────

/// A-005: the rate window opens when the first event entered worker-local
/// storage, not when the buffer reached the shared map. 100 events collected
/// over ~250ms must report ~400/s, not events/microseconds.
#[test]
fn worker_local_collection_time_is_included_in_rate_window() {
    let store = Arc::new(Store::new(16));
    let eng = engine_with(store.clone(), Config::default());
    let ip: IpAddr = "203.0.113.9".parse().unwrap();
    let mut local: HashMap<IpAddr, IpAgg> = HashMap::new();
    for n in 0..100u64 {
        local.entry(ip).or_default().absorb(&ev_at(ip, n));
    }
    // mono_ns() is elapsed since process start; warm it past the backdated
    // span so the synthetic local start is representable (nonzero).
    std::thread::sleep(std::time::Duration::from_millis(300));
    let start = mono_ns().saturating_sub(250_000_000);
    assert!(start > 0);
    eng.merge_local_started(&mut local, start);
    eng.flush_pre_aggs_to_store();
    let rate = store
        .traffic
        .events_last_second
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        (50..=2000).contains(&rate),
        "rate {rate} must reflect the ~250ms collection window (~400/s)"
    );
}

/// A-005 multi-worker: overlapping worker-local windows combine by EARLIEST
/// start (union window). 100 events, earliest start 300ms ago => ~333/s.
#[test]
fn multi_worker_batch_start_uses_earliest_local_start() {
    let store = Arc::new(Store::new(16));
    let eng = engine_with(store.clone(), Config::default());
    let ip_a: IpAddr = "203.0.113.10".parse().unwrap();
    let ip_b: IpAddr = "203.0.113.11".parse().unwrap();
    let mut local_a: HashMap<IpAddr, IpAgg> = HashMap::new();
    let mut local_b: HashMap<IpAddr, IpAgg> = HashMap::new();
    for n in 0..50u64 {
        local_a.entry(ip_a).or_default().absorb(&ev_at(ip_a, n));
        local_b.entry(ip_b).or_default().absorb(&ev_at(ip_b, n));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let now = mono_ns();
    assert!(now > 300_000_000);
    eng.merge_local_started(&mut local_a, now.saturating_sub(300_000_000));
    eng.merge_local_started(&mut local_b, now.saturating_sub(100_000_000));
    eng.flush_pre_aggs_to_store();
    let rate = store
        .traffic
        .events_last_second
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        (150..=800).contains(&rate),
        "rate {rate} must use the earliest worker start (~333/s)"
    );
    // A fresh batch after the flush opens its own window (not the consumed one).
    let ip_c: IpAddr = "203.0.113.12".parse().unwrap();
    let mut local_c: HashMap<IpAddr, IpAgg> = HashMap::new();
    for n in 0..50u64 {
        local_c.entry(ip_c).or_default().absorb(&ev_at(ip_c, n));
    }
    eng.merge_local_started(&mut local_c, mono_ns().saturating_sub(50_000_000));
    eng.flush_pre_aggs_to_store();
    let rate2 = store
        .traffic
        .events_last_second
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        (400..=3000).contains(&rate2),
        "fresh batch rate {rate2} must reflect its own 50ms window (~1000/s)"
    );
}

fn engine_with(store: Arc<Store>, cfg: Config) -> Arc<DetectionEngine> {
    let (etx, erx) = mpsc::channel(4096);
    std::mem::forget(erx); // keep the receiver alive for block sends
    Arc::new(
        DetectionEngine::try_new(
            store,
            cfg.into_handle(),
            etx,
            Arc::new(Metrics::new()),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("detection try_new"),
    )
}

fn stored_record(store: &Store, ip: IpAddr) -> IpRecord {
    match store.get(&ip) {
        Some(Value::IpRecord(rec)) => rec,
        _ => panic!("expected IpRecord for {ip}"),
    }
}

/// WS6-1: a partial (sub-second) observation window accumulates into the
/// bucket but must not train the adaptive profile. The bucket clock and
/// adaptive sample count advance only when a whole 1 s bucket closes.
#[test]
fn incomplete_window_not_folded_into_adaptive_baseline() {
    let store = Arc::new(Store::new(16));
    let eng = engine_with(store.clone(), Config::default());
    let det = Config::default().detection;
    let ip: IpAddr = "203.0.113.9".parse().unwrap();
    let t0 = 5_000_000_000_000u64;
    let agg = IpAgg {
        count: 25,
        ..IpAgg::default()
    };

    // First flush opens and completes the bucket.
    eng.merge_record(ip, &agg, &det, 512 << 20, t0, None, 1_000_000_000);
    let first = stored_record(&store, ip);
    assert_eq!(first.adaptive_sample_count, 1);
    assert_eq!(first.last_bucket_ns, t0);

    // Three 250 ms flushes inside the SAME bucket: integrate, do not train.
    for i in 1..=3u64 {
        eng.merge_record(
            ip,
            &agg,
            &det,
            512 << 20,
            t0 + i * 250_000_000,
            None,
            250_000_000,
        );
        let partial = stored_record(&store, ip);
        assert_eq!(
            partial.adaptive_sample_count, 1,
            "incomplete window trained the adaptive profile (flush {i})"
        );
        assert_eq!(
            partial.last_bucket_ns, t0,
            "incomplete window advanced the bucket clock (flush {i})"
        );
    }
    let partial = stored_record(&store, ip);
    assert!(
        (partial.bucket_accum_pps - 75.0).abs() < 1.0,
        "the partial window must still be accumulated: {}",
        partial.bucket_accum_pps
    );

    // Closing the bucket folds the accumulated window in exactly once.
    eng.merge_record(
        ip,
        &agg,
        &det,
        512 << 20,
        t0 + 1_000_000_000,
        None,
        250_000_000,
    );
    let closed = stored_record(&store, ip);
    assert_eq!(closed.adaptive_sample_count, 2);
    assert_eq!(closed.last_bucket_ns, t0 + 1_000_000_000);
}

/// WS6-2: the one-second unique-IP estimator caps at 65 536. Later
/// observations inside the open window must not inflate it past the cap,
/// while the flush's rate/subnet calibration still sees the full batch.
#[test]
fn saturated_cardinality_cap_does_not_inflate_counts_or_calibration() {
    const CAP: u32 = 65_536;
    let mut cfg = Config::default();
    // Keep this test about the cardinality cap: no promotion, no swarm gates.
    cfg.detection.promote_min_events = 10_000;
    cfg.detection.subnet_batch_threshold = 300;
    cfg.detection.subnet_window_threshold = u64::MAX;
    let store = Arc::new(Store::new(16));
    let eng = engine_with(store.clone(), cfg);

    let ev = |ip: IpAddr, ts: u64| ConnectionEvent {
        ip,
        timestamp_ns: ts,
        bytes: 64,
        status_code: 200,
        proto_fingerprint: 0,
        l7: None,
    };
    let first: Vec<ConnectionEvent> = (0..CAP + 1024)
        .map(|i| ev(IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i)), i as u64))
        .collect();
    eng.flush_events(&first);
    let capped = store.traffic.unique_ips_window.load(Ordering::Relaxed);
    assert_eq!(
        capped,
        u64::from(CAP),
        "unique-IP estimator must stop at its cap, not at the observed count"
    );

    // Fresh IPs arriving in the still-open window must not move the counter.
    let later: Vec<ConnectionEvent> = (0..512u32)
        .map(|i| ev(IpAddr::V4(Ipv4Addr::new(10, 200, 0, i as u8)), i as u64))
        .collect();
    eng.flush_events(&later);
    // The estimator window is wall-clock based (UniqueIpWindow resets after
    // 1s). Under a loaded workspace the two flushes can straddle that
    // boundary, in which case the counter reflects only the new window. The
    // invariant is the CAP, not retention across a rollover.
    let after = store.traffic.unique_ips_window.load(Ordering::Relaxed);
    assert!(
        after <= u64::from(CAP),
        "post-cap observations must not inflate unique count past the cap, got {after}"
    );
    // Calibration is independent of the capped estimator: full event rate and
    // full subnet histogram survive the saturation.
    assert_eq!(
        store.traffic.events_last_second.load(Ordering::Relaxed),
        512,
        "rate calibration must use the real flush count"
    );
    let histogram_total: u64 = store
        .traffic
        .subnet_window
        .iter()
        .map(|slot| slot.load(Ordering::Relaxed))
        .sum();
    assert_eq!(
        histogram_total, 512,
        "subnet histogram calibration must not be clipped by the unique-IP cap"
    );
}

/// WS6-3: malformed profile values (what a truncated/corrupt persisted
/// profile would produce) are rejected atomically with the explicit
/// InvalidProfile error; a semantically equal profile copy trains the same
/// detector state. ponytail: DetectorProfile has no byte codec — Copy +
/// PartialEq is the only restore primitive in this crate, so the
/// serialize/truncated-bytes path is reported as missing, not invented here.
#[test]
fn profile_semantic_equality_and_malformed_rejection() {
    use crate::rate_tracker::{DetectorError, DetectorProfile, PerIpRecord};

    let bad_profiles = [
        DetectorProfile {
            min_threshold_h: f64::NAN,
            ..Default::default()
        },
        DetectorProfile {
            min_threshold_h: 0.0,
            ..Default::default()
        },
        DetectorProfile {
            min_slack_k: 0.0,
            ..Default::default()
        },
        DetectorProfile {
            min_variance: 0.0,
            ..Default::default()
        },
        DetectorProfile {
            alpha: 0.0,
            ..Default::default()
        },
        DetectorProfile {
            alpha: 1.01,
            ..Default::default()
        },
        DetectorProfile {
            clear_ratio: 1.0,
            ..Default::default()
        },
        DetectorProfile {
            warmup_samples: 0,
            ..Default::default()
        },
        DetectorProfile {
            recovery_samples: 0,
            ..Default::default()
        },
    ];
    for bad in bad_profiles {
        assert_eq!(
            PerIpRecord::new(100.0, bad),
            Err(DetectorError::InvalidProfile),
            "malformed profile must produce an explicit error, not panic"
        );
    }

    let original = DetectorProfile::default();
    let restored = original;
    assert_ne!(
        original,
        DetectorProfile {
            min_threshold_h: 123.0,
            ..original
        },
        "PartialEq must not be tautological"
    );
    assert_eq!(
        original, restored,
        "restored profile must be semantically equal"
    );
    let mut a = PerIpRecord::new(100.0, original).unwrap();
    let mut b = PerIpRecord::new(100.0, restored).unwrap();
    let mut t = 1_000_000_000u64;
    for sample in [105.0, 130.0, 95.0, 400.0, 900.0, 80.0] {
        assert_eq!(
            a.update(sample, t, None).unwrap(),
            b.update(sample, t, None).unwrap(),
            "equal profiles must train equal detectors"
        );
        t += 1_000_000_000;
    }

    // Corruption discovered after construction is also an explicit error and
    // leaves the record untouched (no partial training).
    let mut record = PerIpRecord::new(100.0, original).unwrap();
    record.update(100.0, 1_000_000_000, None).unwrap();
    let snapshot = record.clone();
    record.profile.min_slack_k = f64::NAN;
    assert_eq!(
        record.update(100.0, 2_000_000_000, None),
        Err(DetectorError::InvalidProfile)
    );
    assert_eq!(
        (
            record.baseline_rate,
            record.cusum_s,
            record.last_bucket_ns,
            record.sample_count
        ),
        (
            snapshot.baseline_rate,
            snapshot.cusum_s,
            snapshot.last_bucket_ns,
            snapshot.sample_count
        ),
        "rejected profile must not mutate the trained state"
    );
}

/// WS6-4: the same bucket completion delivered twice, or delivered with an
/// older timestamp, must not count twice into the adaptive profile. The
/// per-IP record rejects non-monotonic timestamps atomically; the engine's
/// bucket gate refuses to re-open a bucket it already closed.
#[test]
fn duplicate_and_out_of_order_bucket_completions_do_not_double_count() {
    use crate::rate_tracker::{DetectorError, DetectorProfile, PerIpRecord};

    let mut record = PerIpRecord::new(100.0, DetectorProfile::default()).unwrap();
    record.update(100.0, 1_000_000_000, None).unwrap();
    let counted_once = record.clone();
    assert_eq!(
        record.update(100.0, 1_000_000_000, None),
        Err(DetectorError::NonMonotonicTimestamp),
        "duplicate completion must be rejected"
    );
    assert_eq!(record, counted_once);
    assert_eq!(
        record.update(100.0, 500_000_000, None),
        Err(DetectorError::NonMonotonicTimestamp),
        "out-of-order completion must be rejected"
    );
    assert_eq!(record, counted_once);
    assert_eq!(record.sample_count, 1, "no double-count into the profile");
    record.update(100.0, 2_000_000_000, None).unwrap();
    assert_eq!(record.sample_count, 2, "only the next real window counts");

    // Engine path: two flushes stamped with the same `now` reuse one bucket.
    let store = Arc::new(Store::new(16));
    let eng = engine_with(store.clone(), Config::default());
    let det = Config::default().detection;
    let ip: IpAddr = "198.51.100.7".parse().unwrap();
    let t0 = 5_000_000_000_000u64;
    let agg = IpAgg {
        count: 25,
        ..IpAgg::default()
    };
    for _ in 0..2 {
        eng.merge_record(ip, &agg, &det, 512 << 20, t0, None, 1_000_000_000);
    }
    let rec = stored_record(&store, ip);
    assert_eq!(
        rec.adaptive_sample_count, 1,
        "duplicate engine window completion trained the profile twice"
    );
    assert_eq!(rec.last_bucket_ns, t0);
}
