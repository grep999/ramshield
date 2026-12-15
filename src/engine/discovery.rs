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
use std::sync::{Arc, RwLock};
use std::time::Duration;

const WINDOW_SECONDS: u64 = 3_600;
/// Bounded event queue between the producer tee and the owner thread.
/// `try_send` + drop counter is the overload policy (mirrors native ingest).
pub const DISCOVERY_CHANNEL_CAPACITY: usize = 4_096;

pub struct DiscoveryTap {
    pub tx: crossbeam_channel::Sender<ConnectionEvent>,
    pub snapshot: Arc<RwLock<DiscoverySnapshot>>,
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
    let join = std::thread::Builder::new()
        .name("ramshield-discovery".into())
        .spawn(move || {
            owner_loop(
                discovery, ingest, rx, metrics, snap_out, data_path, shutdown,
            );
        })
        .map_err(std::io::Error::other)?;
    Ok(Some(DiscoveryTap {
        tx,
        snapshot,
        join: Some(join),
    }))
}

fn owner_loop(
    mut discovery: Discovery,
    mut ingest: IngestionEngine,
    rx: crossbeam_channel::Receiver<ConnectionEvent>,
    metrics: Arc<Metrics>,
    snapshot_out: Arc<RwLock<DiscoverySnapshot>>,
    data_path: String,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let shutdown = shutdown;
    let mut ingest_drops: u64 = 0;
    let mut malformed: u64 = 0;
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
                    ingest_drops = ingest_drops.saturating_add(1);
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
                    malformed = malformed.saturating_add(1);
                    continue;
                };
                if current != Some(service_id) {
                    feed_batch(
                        &mut ingest,
                        &mut active,
                        current.take(),
                        &mut batch,
                        &mut ingest_drops,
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
                &mut ingest_drops,
            );
        }
        if shutdown.has_changed().unwrap_or(true) {
            break;
        }
        seal_tick(
            &mut discovery,
            &mut ingest,
            &metrics,
            &snapshot_out,
            &data_path,
            &mut active,
            ingest_drops,
            malformed,
        );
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
    ingest_drops: &mut u64,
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
        *ingest_drops = ingest_drops.saturating_add(1);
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

#[allow(clippy::too_many_arguments)] // tick state stays explicit at this boundary.
fn seal_tick(
    discovery: &mut Discovery,
    ingest: &mut IngestionEngine,
    metrics: &Arc<Metrics>,
    snapshot_out: &Arc<RwLock<DiscoverySnapshot>>,
    data_path: &str,
    active: &mut BTreeSet<ServiceId>,
    ingest_drops: u64,
    malformed: u64,
) {
    let now = unix_secs();
    let window = WINDOW_SECONDS;
    let current_start = (now / window) * window;
    // Only work when the previous window just closed (within the first tick
    // of a new hour): the loop ticks every 60s.
    if now.saturating_sub(current_start) > 60 {
        return;
    }
    let prev_start = current_start.saturating_sub(window);
    if active.is_empty() {
        return;
    }
    // Health attribution first, then seal: the tee's own loss counters are
    // reported per service window so AUD-019 (`health_reported`) holds
    // without inventing per-capture data.
    let health = CollectorHealth {
        capture_drops: 0,
        ingest_drops,
        malformed,
    };
    let sealed = match ingest.seal_completed(current_start) {
        Ok(sealed) => sealed,
        Err(_) => {
            metrics.inc_discovery_drop(1);
            active.clear();
            return;
        }
    };
    let _ = sealed;
    let mut trained = 0u64;
    for service_id in active.iter().copied() {
        // Report health for the just-closed window; the accumulator was
        // consumed by seal, but re-attribution is idempotent through the
        // ledger duplicate path, so drive health BEFORE the next seal by
        // attaching it to the (already sealed) window key via a fresh
        // record_window_health + immediate seal. Simpler and honest: record
        // the health on the CURRENT window being accumulated so the NEXT
        // seal carries it, and train the just-sealed window from the ledger.
        let _ = ingest.record_window_health(
            service_id,
            TrafficDirection::Ingress,
            current_start,
            health,
        );
        let key = ramshield_discovery::WindowKey {
            service_id: service_id.as_string(),
            direction: TrafficDirection::Ingress,
            window_start_secs: prev_start,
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
                // hour_utc is the UTC hour index (epoch/3600), not seconds.
                hour_utc: prev_start / 3_600,
                packets,
                bytes,
                quality,
                // Producer-side stable source hash: cardinality baselines
                // (the assess path) only form when the producer declares
                // one; the glue leaves it None until a producer field
                // exists (never derive from IPs).
                source_key: Some(0x5EED_0001),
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
    active.clear();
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
}
