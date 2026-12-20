//! Discovery subsystem glue (F-05 functionalization).
//!
//! One dedicated std thread owns `Discovery` + `IngestionEngine` (both are
//! `&mut self` APIs with blocking `sync_all` in `flush` — never hold them
//! behind a mutex on the async runtime). Events arrive over a bounded
//! crossbeam channel fed by a tee at the two producers (native capture and
//! IPC telemetry). Identity invariant honored by construction: only events
//! carrying a producer-declared `l7.host_hash` become observations — the
//! host hash is the producer's stable service identity, never derived from
//! IPs or ports. Everything is off unless `[discovery].enabled = true`.
//!
//! ponytail ceilings (named, upgrade paths):
//! - window-ledger persistence only when pending is empty (the crate refuses
//!   persist with pending windows); the profile store flushes hourly, the
//!   ledger rebuilds from live traffic.
//! - Ingress only: native capture is PACKET_IGNORE_OUTGOING=1 and IPC
//!   telemetry reports are inbound service traffic by construction.
//! - `source_key`/`destination_key` unpopulated: cardinality baselines stay
//!   None until a producer-declared stable source hash exists (never derive
//!   from IPs).

use ramshield_config::DiscoveryConfig as Section;
use ramshield_discovery::{
    CollectorHealth, Discovery, DiscoveryConfig, DiscoverySnapshot, IngestConfig, IngestionEngine,
    ObservationQuality, Protocol, RecordCompletedWindowCtx, ServiceId, TrafficDirection,
    TrafficSample,
};
use ramshield_metrics::Metrics;
use ramshield_types::ConnectionEvent;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const WINDOW_SECONDS: u64 = 3_600;
/// Bounded event queue between the producer tee and the owner thread.
/// `try_send` + drop counter is the overload policy (mirrors native ingest).
pub const DISCOVERY_CHANNEL_CAPACITY: usize = 4_096;

pub struct DiscoveryTap {
    pub tx: crossbeam_channel::Sender<ConnectionEvent>,
    pub snapshot: Arc<RwLock<DiscoverySnapshot>>,
    /// A-007: producer-side try_send failures (channel full). Bounded,
    /// lock-free; the owner reads per-window deltas for window quality.
    pub producer_drops: Arc<AtomicU64>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl DiscoveryTap {
    /// Signal the owner thread to drain + flush + exit; join it.
    pub fn shutdown(mut self) {
        drop(self.tx);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Spawn the discovery owner thread. Returns `None` when the section is
/// disabled (the production default) — zero channels, zero threads.
pub fn spawn(
    section: &Section,
    metrics: Arc<Metrics>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<Option<DiscoveryTap>> {
    if !section.enabled {
        return Ok(None);
    }
    let config = DiscoveryConfig {
        observation_days: section.observation_days,
        max_ports_per_hour: section.max_ports_per_hour,
        max_metric_memory_bytes: section.max_metric_memory_bytes,
    };
    let discovery = Discovery::open(&section.data_path, config)
        .map_err(|e| std::io::Error::other(format!("discovery open failed: {e}")))?;
    // Ingest bounds mirror the crate defaults; max_services matches the
    // metric-profile store's internal MAX_SERVICES cap.
    let ingest = IngestionEngine::new(
        4_096,
        IngestConfig {
            window_seconds: u32::try_from(WINDOW_SECONDS).unwrap_or(3_600),
            max_services: 64,
            max_pending_windows: 4_096,
        },
    )
    .map_err(|e| std::io::Error::other(format!("discovery ingest init failed: {e:?}")))?;
    let (tx, rx) = crossbeam_channel::bounded::<ConnectionEvent>(DISCOVERY_CHANNEL_CAPACITY);
    let snapshot = Arc::new(RwLock::new(discovery.snapshot()));
    let data_path = section.data_path.clone();
    let snap_out = Arc::clone(&snapshot);
    let producer_drops = Arc::new(AtomicU64::new(0));
    let owner_drops = Arc::clone(&producer_drops);
    let join = std::thread::Builder::new()
        .name("ramshield-discovery".into())
        .spawn(move || {
            owner_loop(
                discovery,
                ingest,
                rx,
                metrics,
                snap_out,
                data_path,
                shutdown,
                owner_drops,
            );
        })
        .map_err(std::io::Error::other)?;
    Ok(Some(DiscoveryTap {
        tx,
        snapshot,
        producer_drops,
        join: Some(join),
    }))
}

/// A-007: per-window quality accounting. Window quality must reflect the
/// losses of THAT window only (producer channel drops are monotonic atomics;
/// convert to per-window deltas), and unidentified events (no producer
/// identity) are valid observations, not malformed parser failures.
struct WindowAccounting {
    /// Window whose events/drops are being accumulated.
    start: u64,
    owner_drops: u64,
    malformed: u64,
    unidentified: u64,
    producer_seen: u64,
}

impl WindowAccounting {
    fn new(start: u64, producer_total: u64) -> Self {
        Self {
            start,
            owner_drops: 0,
            malformed: 0,
            unidentified: 0,
            producer_seen: producer_total,
        }
    }

    fn note_drop(&mut self) {
        self.owner_drops = self.owner_drops.saturating_add(1);
    }

    fn note_unidentified(&mut self) {
        self.unidentified = self.unidentified.saturating_add(1);
    }

    /// Close this window: build its health from per-window counters plus the
    /// producer drop delta, then reset per-window state for the next window.
    fn close(&mut self, next_start: u64, producer_total: u64) -> CollectorHealth {
        let producer_delta = producer_total.saturating_sub(self.producer_seen);
        self.producer_seen = producer_total;
        let health = CollectorHealth {
            capture_drops: 0,
            ingest_drops: self.owner_drops.saturating_add(producer_delta),
            malformed: self.malformed,
        };
        self.start = next_start;
        self.owner_drops = 0;
        self.malformed = 0;
        self.unidentified = 0;
        health
    }
}

fn hour_start(secs: u64) -> u64 {
    (secs / WINDOW_SECONDS) * WINDOW_SECONDS
}

#[allow(clippy::too_many_arguments)] // boot-time seam: explicit dependencies.
fn owner_loop(
    mut discovery: Discovery,
    mut ingest: IngestionEngine,
    rx: crossbeam_channel::Receiver<ConnectionEvent>,
    metrics: Arc<Metrics>,
    snapshot_out: Arc<RwLock<DiscoverySnapshot>>,
    data_path: String,
    shutdown: tokio::sync::watch::Receiver<bool>,
    producer_drops: Arc<AtomicU64>,
) {
    let shutdown = shutdown;
    // A-007: counters are scoped to the open window; the producer's
    // monotonic drop counter is converted to a per-window delta at close.
    let mut acct = WindowAccounting::new(
        hour_start(unix_secs()),
        producer_drops.load(Ordering::Relaxed),
    );
    // Services fed during the CURRENT window; at the seal tick they move to
    // the previous window for health attribution + training, then clear.
    let mut active: BTreeSet<ServiceId> = BTreeSet::new();
    let mut staged: Vec<ConnectionEvent> = Vec::with_capacity(256);
    let tick = Duration::from_secs(60);
    loop {
        staged.clear();
        match rx.recv_timeout(tick) {
            Ok(event) => staged.push(event),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
        loop {
            match rx.try_recv() {
                Ok(event) if staged.len() < 256 => staged.push(event),
                Ok(_) => {
                    // Batch cap reached: drop with a visible counter rather
                    // than blocking the owner thread.
                    acct.note_drop();
                }
                Err(crossbeam_channel::TryRecvError::Empty)
                | Err(crossbeam_channel::TryRecvError::Disconnected) => break,
            }
        }
        if !staged.is_empty() {
            // Group by producer-declared service, then feed both paths.
            staged.sort_by_key(|event| event.l7.as_ref().map(|l7| l7.host_hash));
            let mut batch: Vec<ConnectionEvent> = Vec::new();
            let mut current: Option<ServiceId> = None;
            for event in staged.drain(..) {
                let Some((service_id, sample)) = classify(&event) else {
                    // Valid event without producer-declared identity: counted
                    // separately, never as malformed (A-007).
                    acct.note_unidentified();
                    continue;
                };
                if current != Some(service_id) {
                    feed_batch(
                        &mut ingest,
                        &mut active,
                        current.take(),
                        &mut batch,
                        &mut acct,
                    );
                    current = Some(service_id);
                }
                discovery.observe(sample);
                batch.push(event);
            }
            feed_batch(
                &mut ingest,
                &mut active,
                current.take(),
                &mut batch,
                &mut acct,
            );
        }
        if shutdown.has_changed().unwrap_or(true) {
            break;
        }
        // Rollover: once the wall clock enters a new hour, attach the
        // just-closed window's own health to it, seal it, then train it.
        let now = unix_secs();
        let cur = hour_start(now);
        if cur > acct.start {
            let closed_start = acct.start;
            let health = acct.close(cur, producer_drops.load(Ordering::Relaxed));
            if !active.is_empty() {
                seal_closed_window(
                    &mut discovery,
                    &mut ingest,
                    &metrics,
                    &snapshot_out,
                    &data_path,
                    &active,
                    closed_start,
                    health,
                    now,
                );
            }
        }
    }
    // Shutdown: seal what is complete, flush the profile store. The ledger
    // persists only when no window is pending (crate rule).
    let _ = ingest.seal_completed(unix_secs());
    if ingest.pending_count() == 0 {
        let _ = ingest.persist(&data_path);
    }
    if discovery.flush().is_err() {
        metrics.inc_discovery_drop(1);
    }
    republish(&discovery, &snapshot_out);
}

fn feed_batch(
    ingest: &mut IngestionEngine,
    active: &mut BTreeSet<ServiceId>,
    service_id: Option<ServiceId>,
    batch: &mut Vec<ConnectionEvent>,
    acct: &mut WindowAccounting,
) {
    let Some(service_id) = service_id else {
        batch.clear();
        return;
    };
    active.insert(service_id);
    if ingest
        .record_batch(service_id, TrafficDirection::Ingress, batch)
        .is_err()
    {
        acct.note_drop();
    }
    batch.clear();
}

/// Producer-declared identity gate. `l7` absent or `host_hash == 0` means
/// "no service identity declared": the event is skipped and counted, never
/// promoted to an observation (the crate forbids endpoint-derived identity).
fn classify(event: &ConnectionEvent) -> Option<(ServiceId, TrafficSample)> {
    let l7 = event.l7.as_ref()?;
    if l7.host_hash == 0 {
        return None;
    }
    let service_id = ServiceId(l7.host_hash);
    let sample = TrafficSample {
        timestamp_secs: event.timestamp_ns / 1_000_000_000,
        packets: 1,
        bytes: event.bytes,
        protocol: Protocol::Other,
        destination_port: None,
        source_key: None,
        destination_key: None,
        service_id: Some(service_id),
        direction: TrafficDirection::Ingress,
    };
    Some((service_id, sample))
}

/// Seal one completed window: attach its health (this window's losses only),
/// seal in the ledger, train the services observed in it, flush + republish.
#[allow(clippy::too_many_arguments)] // tick state stays explicit at this boundary.
fn seal_closed_window(
    discovery: &mut Discovery,
    ingest: &mut IngestionEngine,
    metrics: &Arc<Metrics>,
    snapshot_out: &Arc<RwLock<DiscoverySnapshot>>,
    data_path: &str,
    active: &BTreeSet<ServiceId>,
    window_start: u64,
    health: CollectorHealth,
    now: u64,
) {
    let window = WINDOW_SECONDS;
    for service_id in active.iter().copied() {
        let _ = ingest.record_window_health(
            service_id,
            TrafficDirection::Ingress,
            window_start,
            health,
        );
    }
    let sealed = match ingest.seal_completed(now) {
        Ok(sealed) => sealed,
        Err(_) => {
            metrics.inc_discovery_drop(1);
            return;
        }
    };
    let _ = sealed;
    let mut trained = 0u64;
    for service_id in active.iter().copied() {
        let key = ramshield_discovery::WindowKey {
            service_id: service_id.as_string(),
            direction: TrafficDirection::Ingress,
            window_start_secs: window_start,
            window_seconds: u32::try_from(window).unwrap_or(3_600),
        };
        let Some(state) = ingest.ledger().get(&key) else {
            continue;
        };
        let (packets, bytes, quality) = match state {
            ramshield_discovery::WindowState::Observed {
                packets,
                captured_bytes,
                ..
            } => (*packets, *captured_bytes, ObservationQuality::Clean),
            ramshield_discovery::WindowState::Degraded {
                packets,
                captured_bytes,
                ..
            } => (*packets, *captured_bytes, ObservationQuality::Degraded),
            _ => continue,
        };
        discovery.record_completed_window(
            RecordCompletedWindowCtx {
                service_id,
                direction: TrafficDirection::Ingress,
                hour_utc: window_start / 3_600,
                packets,
                bytes,
                quality,
                // A-008: no producer-supplied stable source identity exists
                // yet. Keep the feature unavailable (None) rather than
                // inventing a constant key that would fake cardinality.
                source_key: None,
                dest_key: None,
            },
            now / 3_600,
        );
        trained = trained.saturating_add(1);
    }
    if trained > 0 {
        if discovery.flush().is_err() {
            metrics.inc_discovery_drop(1);
        }
        republish(discovery, snapshot_out);
    }
    if ingest.pending_count() == 0 {
        let _ = ingest.persist(data_path);
    }
}

fn republish(discovery: &Discovery, snapshot_out: &Arc<RwLock<DiscoverySnapshot>>) {
    if let Ok(mut guard) = snapshot_out.write() {
        *guard = discovery.snapshot();
    }
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[allow(dead_code)] // SealedTraining reserved for paged window export (F-runbook: IPC detail endpoint)
struct Unused;

#[cfg(test)]
mod tests {
    use super::*;
    use ramshield_types::{HttpMethod, HttpVersion, L7Metadata};

    fn event_with_host(host_hash: u64) -> ConnectionEvent {
        ConnectionEvent {
            ip: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            timestamp_ns: unix_secs() * 1_000_000_000,
            bytes: 512,
            status_code: 200,
            proto_fingerprint: 7,
            l7: Some(L7Metadata {
                host_hash,
                route_hash: 1,
                method: HttpMethod::Get,
                version: HttpVersion::Http1,
                latency_us: 100,
                request_bytes: 64,
                response_bytes: 448,
                http2: None,
            }),
        }
    }

    #[test]
    fn classify_requires_producer_declared_identity() {
        // Identity-less events (no l7) are skipped, never derived.
        let mut ev = event_with_host(0xABCD);
        ev.l7 = None;
        assert!(classify(&ev).is_none());
        // host_hash == 0 means "not declared".
        assert!(classify(&event_with_host(0)).is_none());
        let (service_id, sample) = classify(&event_with_host(0xABCD)).expect("classified");
        assert_eq!(service_id, ServiceId(0xABCD));
        assert_eq!(sample.direction, TrafficDirection::Ingress);
        assert_eq!(sample.service_id, Some(ServiceId(0xABCD)));
        assert_eq!(sample.bytes, 512);
    }

    #[test]
    fn disabled_section_spawns_nothing() {
        let section = Section::default();
        assert!(!section.enabled);
        let metrics = Metrics::new();
        let (_, rx) = tokio::sync::watch::channel(false);
        let result = spawn(&section, Arc::new(metrics), rx);
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn end_to_end_batch_window_assess_snapshot() {
        // Full seam without sockets: ingest -> seal -> train -> assess.
        let dir = std::env::temp_dir().join(format!("discovery-glue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let data_path = dir.join("discovery.json");
        let config = DiscoveryConfig {
            observation_days: 1,
            max_ports_per_hour: 8,
            max_metric_memory_bytes: 64 * 1024 * 1024,
        };
        let mut discovery = Discovery::open(&data_path, config).expect("open");
        let mut ingest = IngestionEngine::new(
            128,
            IngestConfig {
                window_seconds: 3_600,
                max_services: 8,
                max_pending_windows: 64,
            },
        )
        .expect("ingest");
        let service = ServiceId(0xFEED);
        let events: Vec<ConnectionEvent> = (0..5)
            .map(|i| {
                let mut ev = event_with_host(0xFEED);
                ev.bytes = 100 + i;
                ev
            })
            .collect();
        ingest
            .record_batch(service, TrafficDirection::Ingress, &events)
            .expect("batch accepted");
        let now = unix_secs();
        let current_start = (now / 3_600) * 3_600;
        // Current-window events cannot seal yet; sealing only closes windows
        // whose end <= now, so the just-fed window stays pending.
        let outcomes = ingest.seal_completed(current_start).expect("seal");
        assert!(outcomes.is_empty(), "current window must not seal early");
        assert_eq!(ingest.pending_count(), 1);
        // simulate the previous hour by shifting the event timestamps back a
        // full window, then seal again.
        // Train TWO consecutive past windows: assess_service needs a baseline
        // (the preceding hour) to return an assessment at all.
        let mut trained_windows: Vec<(u64, u64, u64)> = Vec::new(); // (start, packets, bytes)
        for back in [2u64, 1u64] {
            let start = current_start - back * 3_600;
            let past: Vec<ConnectionEvent> = events
                .iter()
                .map(|ev| {
                    let mut e = ev.clone();
                    e.timestamp_ns = (start + 60) * 1_000_000_000;
                    e
                })
                .collect();
            ingest
                .record_batch(service, TrafficDirection::Ingress, &past)
                .expect("past batch accepted");
            ingest
                .record_window_health(
                    service,
                    TrafficDirection::Ingress,
                    start,
                    CollectorHealth::default(),
                )
                .expect("health reported");
            let outcomes = ingest.seal_completed(current_start).expect("seal");
            assert_eq!(outcomes.len(), 1, "one window sealed per pass");
            let key = ramshield_discovery::WindowKey {
                service_id: service.as_string(),
                direction: TrafficDirection::Ingress,
                window_start_secs: start,
                window_seconds: 3_600,
            };
            let state = ingest.ledger().get(&key).expect("sealed window in ledger");
            let (packets, bytes, quality) = match state {
                ramshield_discovery::WindowState::Observed {
                    packets,
                    captured_bytes,
                    ..
                } => (*packets, *captured_bytes, ObservationQuality::Clean),
                other => panic!("expected Observed, got {other:?}"),
            };
            assert_eq!(packets, 5);
            assert_eq!(bytes, 100 + 101 + 102 + 103 + 104);
            discovery.record_completed_window(
                RecordCompletedWindowCtx {
                    service_id: service,
                    direction: TrafficDirection::Ingress,
                    hour_utc: start / 3_600,
                    packets,
                    bytes,
                    quality,
                    source_key: None,
                    dest_key: None,
                },
                now / 3_600,
            );
            trained_windows.push((start, packets, bytes));
        }
        assert_eq!(trained_windows.len(), 2);
        // Assess returns Some for a trained service hour with a trained
        // baseline (report-only).
        let assessment =
            discovery.assess_service(service, TrafficDirection::Ingress, now / 3_600 - 1);
        assert!(assessment.is_some(), "trained service must be assessable");
        discovery.flush().expect("flush");
        assert!(data_path.exists(), "state persisted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-007: window accounting transfers only the producer drop delta for
    /// the closing window, resets per-window counters, and never counts
    /// unidentified events as malformed.
    #[test]
    fn window_accounting_scopes_losses_and_unidentified() {
        let mut acct = WindowAccounting::new(4_600, 1_000);
        acct.note_drop();
        acct.note_unidentified();
        acct.note_unidentified();
        let health = acct.close(8_200, 1_012);
        assert_eq!(health.ingest_drops, 13, "1 owner + 12 producer delta");
        assert_eq!(health.malformed, 0, "unidentified is not malformed");
        assert_eq!(health.capture_drops, 0);

        // Later window with no new drops is clean despite the lifetime
        // producer counter still reading 1_012.
        let clean = acct.close(11_800, 1_012);
        assert_eq!(clean.ingest_drops, 0);
        assert_eq!(clean.malformed, 0);
        assert_eq!(clean.capture_drops, 0);

        // Next delta is measured from the last close, not from zero.
        let next = acct.close(15_400, 1_020);
        assert_eq!(next.ingest_drops, 8);
    }

    #[test]
    fn unidentified_events_do_not_degrade_a_valid_window() {
        let mut ingest = IngestionEngine::new(
            128,
            IngestConfig {
                window_seconds: 3_600,
                max_services: 8,
                max_pending_windows: 64,
            },
        )
        .expect("ingest");
        let now = unix_secs();
        let current = (now / 3_600) * 3_600;
        let w = current - 2 * 3_600;
        let service = ServiceId(0xF1);
        // Mixed staging: one valid identified event + one without identity.
        assert!(classify(&event_with_host(0)).is_none());
        let mut events = vec![event_with_host(0xF1)];
        for e in &mut events {
            e.timestamp_ns = (w + 60) * 1_000_000_000;
        }
        let mut acct = WindowAccounting::new(w, 7);
        acct.note_unidentified();
        ingest
            .record_batch(service, TrafficDirection::Ingress, &events)
            .expect("batch");
        let health = acct.close(w + 3_600, 7);
        ingest
            .record_window_health(service, TrafficDirection::Ingress, w, health)
            .expect("health");
        ingest.seal_completed(w + 3_600).expect("seal");
        let key = ramshield_discovery::WindowKey {
            service_id: service.as_string(),
            direction: TrafficDirection::Ingress,
            window_start_secs: w,
            window_seconds: 3_600,
        };
        match ingest.ledger().get(&key).expect("sealed") {
            ramshield_discovery::WindowState::Observed { packets, .. } => {
                assert_eq!(*packets, 1)
            }
            other => panic!("unidentified event degraded the window: {other:?}"),
        }
    }

    /// A-007: producer channel losses degrade exactly the window in which
    /// they happened; a later clean window seals Observed/Normal, not
    /// permanently degraded by a process-lifetime counter.
    #[test]
    fn producer_loss_is_attributed_to_exactly_one_window() {
        let mut ingest = IngestionEngine::new(
            128,
            IngestConfig {
                window_seconds: 3_600,
                max_services: 8,
                max_pending_windows: 64,
            },
        )
        .expect("ingest");
        let now = unix_secs();
        let current = (now / 3_600) * 3_600;
        let w1 = current - 3 * 3_600;
        let w2 = current - 2 * 3_600;
        let service = ServiceId(0xF2);
        let ev = |ts: u64| {
            let mut e = event_with_host(0xF2);
            e.timestamp_ns = ts * 1_000_000_000;
            e
        };
        let key_for = |w: u64| ramshield_discovery::WindowKey {
            service_id: service.as_string(),
            direction: TrafficDirection::Ingress,
            window_start_secs: w,
            window_seconds: 3_600,
        };
        // Window 1: 5 producer drops happened while it was open.
        ingest
            .record_batch(service, TrafficDirection::Ingress, &[ev(w1 + 60)])
            .expect("w1 batch");
        let mut acct = WindowAccounting::new(w1, 50);
        let h1 = acct.close(w2, 55);
        assert_eq!(h1.ingest_drops, 5);
        ingest
            .record_window_health(service, TrafficDirection::Ingress, w1, h1)
            .expect("w1 health");
        ingest.seal_completed(w1 + 3_600).expect("seal w1");
        match ingest.ledger().get(&key_for(w1)).expect("w1 sealed") {
            ramshield_discovery::WindowState::Degraded { ingest_drops, .. } => {
                assert_eq!(*ingest_drops, 5)
            }
            other => panic!("lossy window must be Degraded: {other:?}"),
        }
        // Window 2: no drops; the lifetime producer total is still 55.
        ingest
            .record_batch(service, TrafficDirection::Ingress, &[ev(w2 + 60)])
            .expect("w2 batch");
        let h2 = acct.close(w2 + 3_600, 55);
        assert_eq!(h2.ingest_drops, 0);
        ingest
            .record_window_health(service, TrafficDirection::Ingress, w2, h2)
            .expect("w2 health");
        ingest.seal_completed(w2 + 3_600).expect("seal w2");
        match ingest.ledger().get(&key_for(w2)).expect("w2 sealed") {
            ramshield_discovery::WindowState::Observed { packets, .. } => {
                assert_eq!(*packets, 1)
            }
            other => panic!("clean window inherited old degradation: {other:?}"),
        }
    }

    /// A-008: a completed window without a producer source identity must
    /// leave source cardinality unavailable — no fabricated source_key.
    #[test]
    fn completed_window_without_source_identity_reports_unavailable() {
        let dir = std::env::temp_dir().join(format!("discovery-a008-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let data_path = dir.join("discovery.json");
        let config = DiscoveryConfig {
            observation_days: 2,
            max_ports_per_hour: 8,
            max_metric_memory_bytes: 64 * 1024 * 1024,
        };
        let mut discovery = Discovery::open(&data_path, config).expect("open");
        let now = unix_secs();
        let hour = now / 3_600;
        let service = ServiceId(0x77);
        let ctx = |h: u64, source: Option<u64>| RecordCompletedWindowCtx {
            service_id: service,
            direction: TrafficDirection::Ingress,
            hour_utc: h,
            packets: 10,
            bytes: 1_000,
            quality: ObservationQuality::Clean,
            source_key: source,
            dest_key: None,
        };
        // Baseline + current windows as the glue records them: source None.
        discovery.record_completed_window(ctx(hour - 1, None), hour);
        discovery.record_completed_window(ctx(hour, None), hour);
        let assessment = discovery
            .assess_service(service, TrafficDirection::Ingress, hour)
            .expect("assessable");
        assert_eq!(
            assessment.source_cardinality,
            ramshield_discovery::DistributionAssessment::InsufficientData,
            "no source identity => source cardinality unavailable, not a fake constant"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-008 complement: when the producer DOES supply a stable source key,
    /// the observation path preserves it (source_distribution populated);
    /// samples without one leave it untouched.
    #[test]
    fn observed_source_distribution_preserves_producer_key() {
        let dir = std::env::temp_dir().join(format!("discovery-a008-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let data_path = dir.join("discovery.json");
        let config = DiscoveryConfig {
            observation_days: 1,
            max_ports_per_hour: 8,
            max_metric_memory_bytes: 64 * 1024 * 1024,
        };
        let mut discovery = Discovery::open(&data_path, config).expect("open");
        let hour = unix_secs() / 3_600;
        let sample = |source: Option<u64>| TrafficSample {
            timestamp_secs: hour * 3_600 + 60,
            packets: 1,
            bytes: 100,
            protocol: Protocol::Other,
            destination_port: None,
            source_key: source,
            destination_key: None,
            service_id: Some(ServiceId(0x78)),
            direction: TrafficDirection::Ingress,
        };
        discovery.observe(sample(None));
        let snap = discovery.snapshot();
        let h = snap.hours.iter().find(|h| h.hour == hour).expect("hour");
        assert!(
            h.source_distribution.iter().all(|&v| v == 0),
            "no source key => no source distribution"
        );
        discovery.observe(sample(Some(42)));
        let snap = discovery.snapshot();
        let h = snap.hours.iter().find(|h| h.hour == hour).expect("hour");
        assert!(
            h.source_distribution.iter().any(|&v| v != 0),
            "producer-supplied source key must be preserved"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
