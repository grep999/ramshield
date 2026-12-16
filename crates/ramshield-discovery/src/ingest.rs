//! Bounded ingestion bridge from captured packets to completed service windows.
//!
//! Service identity and direction are explicit caller inputs. Source IPs are
//! never promoted to service identity, and incomplete windows are not sealed
//! as clean observations.
use crate::window::{
    MissingReason, RecordOutcome, WindowError, WindowKey, WindowLedger, WindowObservation,
    WindowState,
};
use crate::{ServiceId, TrafficDirection};
use ramshield_types::ConnectionEvent;
use std::collections::{BTreeMap, BTreeSet};

/// Default completed-window size (one hour).
const DEFAULT_WINDOW_SECONDS: u32 = 3_600;

#[derive(Debug, Clone, Copy)]
pub struct IngestConfig {
    pub window_seconds: u32,
    pub max_services: usize,
    pub max_pending_windows: usize,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            window_seconds: DEFAULT_WINDOW_SECONDS,
            max_services: 64,
            max_pending_windows: 4_096,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CollectorHealth {
    pub capture_drops: u64,
    pub ingest_drops: u64,
    pub malformed: u64,
}

impl CollectorHealth {
    fn is_clean(self) -> bool {
        self.capture_drops == 0 && self.ingest_drops == 0 && self.malformed == 0
    }
}

#[derive(Debug, Clone, Default)]
struct WindowAccumulator {
    packets: u64,
    bytes: u64,
    truncated_packets: u64,
    health: CollectorHealth,
    /// AUD-019: whether the collector explicitly reported health for this
    /// window. Zero counters alone do not prove zero loss.
    health_reported: bool,
    zero_traffic_complete: bool,
}

impl WindowAccumulator {
    fn absorb(&mut self, event: &ConnectionEvent) {
        self.packets = self.packets.saturating_add(1);
        self.bytes = self.bytes.saturating_add(event.bytes);
    }

    fn merge(&mut self, other: Self) {
        self.packets = self.packets.saturating_add(other.packets);
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.truncated_packets = self
            .truncated_packets
            .saturating_add(other.truncated_packets);
        self.health.capture_drops = self
            .health
            .capture_drops
            .saturating_add(other.health.capture_drops);
        self.health.ingest_drops = self
            .health
            .ingest_drops
            .saturating_add(other.health.ingest_drops);
        self.health.malformed = self.health.malformed.saturating_add(other.health.malformed);
        self.health_reported |= other.health_reported;
        self.zero_traffic_complete |= other.zero_traffic_complete;
    }
}

/// In-memory, bounded accumulator backed by an idempotent persistent ledger.
pub struct IngestionEngine {
    config: IngestConfig,
    ledger: WindowLedger,
    pending: BTreeMap<(ServiceId, TrafficDirection, u64), WindowAccumulator>,
}

impl IngestionEngine {
    pub fn new(ledger_max_entries: usize, config: IngestConfig) -> Result<Self, WindowError> {
        if config.window_seconds == 0 || config.window_seconds > 86_400 {
            return Err(WindowError::InvalidWindow);
        }
        if config.max_services == 0 || config.max_pending_windows == 0 {
            return Err(WindowError::InvalidCapacity);
        }
        Ok(Self {
            config,
            ledger: WindowLedger::new(ledger_max_entries)?,
            pending: BTreeMap::new(),
        })
    }

    /// Wall-clock seconds since the Unix epoch (0 if the clock predates it).
    fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Shared admission policy for every window entry point (invariant 4):
    /// the start must be aligned and no further than one window ahead.
    /// A window past the next boundary cannot be sealed until it ends, so
    /// admitting it would squat on the bounded pending set (F-02). Bounding to
    /// `window_seconds` (not a flat 3600) keeps the squat multiplier at 1 for
    /// any configured window size — a flat hour lets ~60 windows through when
    /// `window_seconds == 60`.
    /// `now_secs` is passed in so a batch reads the clock once (no per-event
    /// syscall, no mid-batch step divergence).
    fn validate_window(&self, window_start_secs: u64, now_secs: u64) -> Result<(), WindowError> {
        if !window_start_secs.is_multiple_of(u64::from(self.config.window_seconds)) {
            return Err(WindowError::InvalidWindow);
        }
        if window_start_secs > now_secs.saturating_add(u64::from(self.config.window_seconds)) {
            return Err(WindowError::InvalidObservation);
        }
        Ok(())
    }

    /// Add packet events to an explicitly identified service and direction.
    /// The batch is admitted atomically with respect to pending-capacity limits.
    pub fn record_batch(
        &mut self,
        service_id: ServiceId,
        direction: TrafficDirection,
        events: &[ConnectionEvent],
    ) -> Result<(), WindowError> {
        let mut staged: BTreeMap<(ServiceId, TrafficDirection, u64), WindowAccumulator> =
            BTreeMap::new();
        let window_seconds = u64::from(self.config.window_seconds);
        let now_secs = Self::now_secs();
        for event in events {
            let timestamp_secs = event.timestamp_ns / 1_000_000_000;
            // Reject the raw event time too, not just its window start: a ts
            // just under the next window boundary rounds down to a permitted
            // window_start while the event itself is up to one window ahead
            // (F-02 regression guard). Bound matches validate_window's
            // `now+window_seconds` so the two stay consistent for any ws.
            if timestamp_secs > now_secs.saturating_add(window_seconds) {
                return Err(WindowError::InvalidObservation);
            }
            let window_start = (timestamp_secs / window_seconds) * window_seconds;
            self.validate_window(window_start, now_secs)?;
            staged
                .entry((service_id, direction, window_start))
                .or_default()
                .absorb(event);
        }
        self.check_capacity(staged.keys())?;
        if staged.keys().any(|key| {
            self.pending
                .get(key)
                .is_some_and(|pending| pending.zero_traffic_complete)
        }) {
            return Err(WindowError::InvalidObservation);
        }
        for (key, accumulator) in staged {
            self.pending.entry(key).or_default().merge(accumulator);
        }
        Ok(())
    }

    /// Attach loss/parser counters to one specific service-direction window.
    /// Global lifetime counters must not contaminate every future window.
    pub fn record_window_health(
        &mut self,
        service_id: ServiceId,
        direction: TrafficDirection,
        window_start_secs: u64,
        health: CollectorHealth,
    ) -> Result<(), WindowError> {
        self.validate_window(window_start_secs, Self::now_secs())?;
        let key = (service_id, direction, window_start_secs);
        self.check_capacity(std::iter::once(&key))?;
        let accumulator = self.pending.entry(key).or_default();
        accumulator.health.capture_drops = accumulator
            .health
            .capture_drops
            .saturating_add(health.capture_drops);
        accumulator.health.ingest_drops = accumulator
            .health
            .ingest_drops
            .saturating_add(health.ingest_drops);
        accumulator.health.malformed = accumulator
            .health
            .malformed
            .saturating_add(health.malformed);
        accumulator.health_reported = true;
        Ok(())
    }

    /// Mark a service-direction window as completely observed with zero traffic.
    /// This is distinct from an absent window, which remains Missing.
    pub fn record_empty_window(
        &mut self,
        service_id: ServiceId,
        direction: TrafficDirection,
        window_start_secs: u64,
    ) -> Result<(), WindowError> {
        self.validate_window(window_start_secs, Self::now_secs())?;
        let key = (service_id, direction, window_start_secs);
        self.check_capacity(std::iter::once(&key))?;
        let accumulator = self.pending.entry(key).or_default();
        if accumulator.packets > 0 {
            return Err(WindowError::InvalidObservation);
        }
        accumulator.zero_traffic_complete = true;
        Ok(())
    }

    fn check_capacity<'a>(
        &self,
        incoming: impl Iterator<Item = &'a (ServiceId, TrafficDirection, u64)>,
    ) -> Result<(), WindowError> {
        let mut new_keys = BTreeSet::new();
        let mut services: BTreeSet<ServiceId> = self.pending.keys().map(|(id, _, _)| *id).collect();
        for key in incoming {
            services.insert(key.0);
            if !self.pending.contains_key(key) {
                new_keys.insert(*key);
            }
        }
        if services.len() > self.config.max_services
            || self.pending.len().saturating_add(new_keys.len()) > self.config.max_pending_windows
        {
            return Err(WindowError::InvalidCapacity);
        }
        Ok(())
    }

    /// Seal only windows whose end time is at or before now_secs.
    pub fn seal_completed(&mut self, now_secs: u64) -> Result<Vec<RecordOutcome>, WindowError> {
        let duration = u64::from(self.config.window_seconds);
        let completed: Vec<_> = self
            .pending
            .keys()
            .filter(|(_, _, start)| {
                start
                    .checked_add(duration)
                    .is_some_and(|end| end <= now_secs)
            })
            .copied()
            .collect();
        let mut outcomes = Vec::with_capacity(completed.len());
        for (service_id, direction, window_start_secs) in completed {
            let Some(accumulator) =
                self.pending
                    .remove(&(service_id, direction, window_start_secs))
            else {
                continue;
            };
            let key = WindowKey {
                service_id: service_id.as_string(),
                direction,
                window_start_secs,
                window_seconds: self.config.window_seconds,
            };
            let state = if accumulator.health_reported && !accumulator.health.is_clean() {
                WindowState::Degraded {
                    packets: accumulator.packets,
                    captured_bytes: accumulator.bytes,
                    wire_bytes: accumulator.bytes,
                    truncated_packets: 0,
                    capture_drops: accumulator.health.capture_drops,
                    ingest_drops: accumulator.health.ingest_drops,
                    malformed: accumulator.health.malformed,
                }
            } else if accumulator.packets == 0 && !accumulator.zero_traffic_complete {
                WindowState::Missing {
                    reason: MissingReason::NoTelemetry,
                }
            } else if !accumulator.health_reported {
                // AUD-019: traffic observed but the collector never reported
                // loss counters. Unknown health is not verified zero loss, so
                // this window must never be classified as clean.
                WindowState::Degraded {
                    packets: accumulator.packets,
                    captured_bytes: accumulator.bytes,
                    wire_bytes: accumulator.bytes,
                    truncated_packets: 0,
                    capture_drops: 0,
                    ingest_drops: 0,
                    malformed: 0,
                }
            } else {
                WindowState::Observed {
                    packets: accumulator.packets,
                    captured_bytes: accumulator.bytes,
                    wire_bytes: accumulator.bytes,
                }
            };
            outcomes.push(self.ledger.record(WindowObservation { key, state })?);
        }
        Ok(outcomes)
    }

    /// Refuse to persist while unsealed windows remain, rather than silently
    /// discarding them across restart.
    pub fn persist(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        if !self.pending.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "cannot persist with unsealed windows pending",
            ));
        }
        self.ledger.flush(path)
    }

    pub fn reopen(
        path: impl AsRef<std::path::Path>,
        max_entries: usize,
        config: IngestConfig,
    ) -> Result<Self, WindowError> {
        if config.window_seconds == 0 || config.window_seconds > 86_400 {
            return Err(WindowError::InvalidWindow);
        }
        if config.max_services == 0 || config.max_pending_windows == 0 {
            return Err(WindowError::InvalidCapacity);
        }
        Ok(Self {
            config,
            ledger: WindowLedger::reopen(path, max_entries)?,
            pending: BTreeMap::new(),
        })
    }

    pub fn ledger(&self) -> &WindowLedger {
        &self.ledger
    }

    pub fn ledger_mut(&mut self) -> &mut WindowLedger {
        &mut self.ledger
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::cloned_ref_to_slice_refs)]
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use tempfile::tempdir;

    fn sample_event(ip: IpAddr, ts_ns: u64, bytes: u64) -> ConnectionEvent {
        ConnectionEvent {
            ip,
            timestamp_ns: ts_ns,
            bytes,
            status_code: 200,
            proto_fingerprint: 1,
            l7: None,
        }
    }

    fn engine(config: IngestConfig) -> IngestionEngine {
        IngestionEngine::new(100, config).unwrap()
    }

    fn key(service_id: ServiceId, direction: TrafficDirection) -> WindowKey {
        WindowKey {
            service_id: service_id.as_string(),
            direction,
            window_start_secs: 0,
            window_seconds: 3_600,
        }
    }

    #[test]
    fn explicit_service_and_direction_are_the_window_identity() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(7);
        let event = sample_event(Ipv4Addr::new(10, 0, 0, 1).into(), 1_000_000_000, 150);
        eng.record_batch(service, TrafficDirection::Ingress, &[event.clone()])
            .unwrap();
        eng.record_batch(service, TrafficDirection::Egress, &[event])
            .unwrap();
        // The collector must report health before a window may be clean.
        eng.record_window_health(
            service,
            TrafficDirection::Ingress,
            0,
            CollectorHealth::default(),
        )
        .unwrap();
        eng.record_window_health(
            service,
            TrafficDirection::Egress,
            0,
            CollectorHealth::default(),
        )
        .unwrap();
        assert_eq!(eng.seal_completed(3_600).unwrap().len(), 2);
        assert!(matches!(
            eng.ledger().get(&key(service, TrafficDirection::Ingress)),
            Some(WindowState::Observed {
                packets: 1,
                captured_bytes: 150,
                wire_bytes: 150,
            })
        ));
        assert!(matches!(
            eng.ledger().get(&key(service, TrafficDirection::Egress)),
            Some(WindowState::Observed { packets: 1, .. })
        ));
    }

    #[test]
    fn future_timestamp_rejected() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(7);
        // Record a valid event first
        let valid_event = sample_event(Ipv4Addr::new(10, 0, 0, 1).into(), 1_000_000_000, 150);
        eng.record_batch(service, TrafficDirection::Ingress, &[valid_event])
            .unwrap();
        // Now reject an event with a timestamp beyond the 1-hour tolerance
        let far_future_event = sample_event(
            Ipv4Addr::new(10, 0, 0, 1).into(),
            u64::MAX, // far beyond any plausible wall time
            150,
        );
        // Chat-audit batch 4: bare is_err() lets a wrong error kind pass.
        // The contract is the typed InvalidObservation variant.
        assert_eq!(
            eng.record_batch(service, TrafficDirection::Ingress, &[far_future_event]),
            Err(WindowError::InvalidObservation),
            "a far-future timestamp must be typed InvalidObservation"
        );
    }

    /// F-02 regression: an event whose raw timestamp is just under the next
    /// window boundary rounds DOWN to a permitted `window_start`, so checking
    /// only the window start would admit an event up to one full window ahead
    /// of the 1-hour bound. The raw timestamp must be rejected directly.
    /// Deterministic: `now+3601s` always floors to a `window_start` <= now+3600
    /// (a legal window), so only the raw-timestamp guard can reject it — no
    /// dependence on where in the current window the clock happens to sit.
    #[test]
    fn raw_future_timestamp_within_next_window_is_rejected() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(9);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // +60s margin: the engine re-reads the clock after this samples it, so
        // pin the event well past the bound to avoid a 1s-skew flake where the
        // later read makes it look admissible.
        let event = sample_event(
            Ipv4Addr::new(10, 0, 0, 9).into(),
            (now_secs + 3_601 + 60) * 1_000_000_000,
            150,
        );
        assert!(
            eng.record_batch(service, TrafficDirection::Ingress, &[event])
                .is_err(),
            "raw timestamp beyond the 1-hour bound must be rejected"
        );
    }

    /// F-02 residual: the window-start bound must scale with `window_seconds`,
    /// not a flat hour. With 60s windows, a window 5 minutes ahead is aligned
    /// and well under an hour — a flat 3600 bound would admit it (squatting
    /// ~5 unsealable windows); the per-window bound rejects it.
    #[test]
    fn window_start_bound_scales_with_window_seconds() {
        let mut eng = engine(IngestConfig {
            window_seconds: 60,
            ..IngestConfig::default()
        });
        let service = ServiceId::new(11);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // Align 5 minutes ahead to a 60s boundary (still far under an hour).
        let future_start = ((now_secs + 300) / 60) * 60;
        assert_eq!(
            eng.record_empty_window(service, TrafficDirection::Ingress, future_start),
            Err(WindowError::InvalidObservation),
            "a window more than one window_seconds ahead must be rejected"
        );
    }

    /// A window start aligned but astronomically ahead: it cannot be sealed.
    fn far_future_window_start() -> u64 {
        // Align to the default config's window so this stays a valid boundary
        // if DEFAULT_WINDOW_SECONDS ever changes.
        let ws = u64::from(DEFAULT_WINDOW_SECONDS);
        (u64::MAX / ws) * ws
    }

    #[test]
    fn future_window_health_is_rejected_without_mutating_pending() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(20);
        assert_eq!(
            eng.record_window_health(
                service,
                TrafficDirection::Ingress,
                far_future_window_start(),
                CollectorHealth {
                    capture_drops: 7,
                    ..CollectorHealth::default()
                },
            ),
            Err(WindowError::InvalidObservation)
        );
        assert_eq!(eng.pending_count(), 0);
    }

    #[test]
    fn future_empty_window_is_rejected_without_mutating_pending() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(21);
        assert_eq!(
            eng.record_empty_window(
                service,
                TrafficDirection::Ingress,
                far_future_window_start()
            ),
            Err(WindowError::InvalidObservation)
        );
        assert_eq!(eng.pending_count(), 0);
    }

    #[test]
    fn partial_windows_are_not_sealed_as_clean() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(8);
        let event = sample_event(Ipv4Addr::new(10, 0, 0, 2).into(), 1_000_000_000, 100);
        eng.record_batch(service, TrafficDirection::Unknown, &[event])
            .unwrap();
        assert!(eng.seal_completed(3_599).unwrap().is_empty());
        assert_eq!(eng.pending_count(), 1);
        assert_eq!(
            eng.seal_completed(3_600).unwrap(),
            vec![RecordOutcome::Inserted]
        );
    }

    #[test]
    fn explicit_zero_traffic_is_observed_not_missing() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(15);
        eng.record_empty_window(service, TrafficDirection::Ingress, 0)
            .unwrap();
        eng.record_window_health(
            service,
            TrafficDirection::Ingress,
            0,
            CollectorHealth::default(),
        )
        .unwrap();
        assert_eq!(
            eng.seal_completed(3_600).unwrap(),
            vec![RecordOutcome::Inserted]
        );
        assert!(matches!(
            eng.ledger().get(&key(service, TrafficDirection::Ingress)),
            Some(WindowState::Observed {
                packets: 0,
                captured_bytes: 0,
                wire_bytes: 0,
            })
        ));
    }

    #[test]
    fn collector_health_is_scoped_to_one_service_window() {
        let mut eng = engine(IngestConfig::default());
        let a = ServiceId::new(10);
        let b = ServiceId::new(11);
        let event = sample_event(Ipv4Addr::new(10, 0, 0, 4).into(), 1_000_000_000, 100);
        eng.record_window_health(
            a,
            TrafficDirection::Ingress,
            0,
            CollectorHealth {
                capture_drops: 5,
                ingest_drops: 3,
                malformed: 2,
            },
        )
        .unwrap();
        eng.record_batch(a, TrafficDirection::Ingress, &[event.clone()])
            .unwrap();
        eng.record_batch(b, TrafficDirection::Ingress, &[event])
            .unwrap();
        eng.seal_completed(3_600).unwrap();
        assert!(matches!(
            eng.ledger().get(&key(a, TrafficDirection::Ingress)),
            Some(WindowState::Degraded {
                capture_drops: 5,
                ingest_drops: 3,
                malformed: 2,
                ..
            })
        ));
        // Service B never reported health: unknown health must not become a
        // clean observation even with all-zero implicit counters (AUD-019).
        assert!(matches!(
            eng.ledger().get(&key(b, TrafficDirection::Ingress)),
            Some(WindowState::Degraded { packets: 1, .. })
        ));
    }

    #[test]
    fn unknown_health_is_never_clean() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(16);
        let event = sample_event(Ipv4Addr::new(10, 0, 0, 8).into(), 1_000_000_000, 120);
        eng.record_batch(service, TrafficDirection::Ingress, &[event])
            .unwrap();
        eng.seal_completed(3_600).unwrap();
        // Acceptance criterion: packets without a health report cannot be clean.
        assert!(matches!(
            eng.ledger().get(&key(service, TrafficDirection::Ingress)),
            Some(WindowState::Degraded { .. })
        ));
    }

    #[test]
    fn duplicate_and_conflicting_completed_windows_are_reported() {
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(12);
        let ip = Ipv4Addr::new(10, 0, 0, 5).into();
        let event = sample_event(ip, 1_000_000_000, 100);
        eng.record_batch(service, TrafficDirection::Ingress, &[event.clone()])
            .unwrap();
        assert_eq!(
            eng.seal_completed(3_600).unwrap(),
            vec![RecordOutcome::Inserted]
        );
        eng.record_batch(service, TrafficDirection::Ingress, &[event])
            .unwrap();
        assert_eq!(
            eng.seal_completed(3_600).unwrap(),
            vec![RecordOutcome::Duplicate]
        );
        let conflict = sample_event(ip, 1_000_000_000, 200);
        eng.record_batch(service, TrafficDirection::Ingress, &[conflict])
            .unwrap();
        assert_eq!(
            eng.seal_completed(3_600).unwrap(),
            vec![RecordOutcome::ConflictingDuplicate]
        );
    }

    #[test]
    fn pending_capacity_is_bounded_and_batch_admission_is_atomic() {
        let config = IngestConfig {
            max_pending_windows: 1,
            ..IngestConfig::default()
        };
        let mut eng = engine(config);
        let service = ServiceId::new(13);
        let events = [
            sample_event(Ipv4Addr::new(10, 0, 0, 6).into(), 1_000_000_000, 10),
            sample_event(Ipv4Addr::new(10, 0, 0, 6).into(), 4_000_000_000_000, 10),
        ];
        assert_eq!(
            eng.record_batch(service, TrafficDirection::Ingress, &events),
            Err(WindowError::InvalidCapacity)
        );
        assert_eq!(eng.pending_count(), 0);
    }

    #[test]
    fn persistence_refuses_unsealed_data_and_recovers_sealed_ledger() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("ledger.json");
        let mut eng = engine(IngestConfig::default());
        let service = ServiceId::new(14);
        let event = sample_event(Ipv4Addr::new(10, 0, 0, 7).into(), 1_000_000_000, 120);
        eng.record_batch(service, TrafficDirection::Ingress, &[event])
            .unwrap();
        eng.record_window_health(
            service,
            TrafficDirection::Ingress,
            0,
            CollectorHealth::default(),
        )
        .unwrap();
        assert_eq!(
            eng.persist(&path).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        eng.seal_completed(3_600).unwrap();
        eng.persist(&path).unwrap();
        let recovered = IngestionEngine::reopen(&path, 100, IngestConfig::default()).unwrap();
        assert!(matches!(
            recovered
                .ledger()
                .get(&key(service, TrafficDirection::Ingress)),
            Some(WindowState::Observed {
                captured_bytes: 120,
                wire_bytes: 120,
                ..
            })
        ));
    }
}
