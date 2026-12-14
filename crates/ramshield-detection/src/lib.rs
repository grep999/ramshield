//! Detection engine — batch-first, subnet-scale diagnosis.
//! Unified: engine pipeline from src (BloomFilter, pre-aggs, workers) +
//! crate batch.rs aggregation (IPv6 /64 keys, IpNetwork metadata).

pub mod batch;
pub mod rate_tracker;

mod bloom;
mod flush;
mod merge;
mod mitigation;
mod pre_aggs;
mod subnet_scan;
mod workers;

pub use ramshield_types::set_protected_floor;

use ahash::AHashMap as HashMap;
use arc_swap::ArcSwap;
use batch::{IpAgg, aggregate};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use dashmap::DashMap;
use ramshield_config::{ConfigHandle, DetectionConfig};
use ramshield_metrics::Metrics;
use ramshield_storage::{
    BlockState, IpRecord, SUBNET_WINDOW_NS, Store, SubnetKey, subnet_key_u128,
};
use ramshield_types::BlockReason;
use ramshield_types::{ConnectionEvent, EnforceAction, EnforceCommand, IpNetwork};
use rate_tracker::{CUSUM_WARMUP_SAMPLES, ewma, ewma_alpha_slow, is_exceeded, pulse_tracker_step};
use std::hash::{Hash, Hasher};
use std::net::IpAddr;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tracing::{debug, error, info, trace, warn};
use uuid::Uuid;

// ── Bloom filter — 2-hash, no false negatives for inserted IPs ───────────────
// No Clone: atomic words are mutated in place through the shared Arc.
pub struct BloomFilter {
    // Atomic words: insert runs through the SHARED Arc (flush thread) while
    // the 8 s epoch clear (subnet_batch_loop thread) swaps the Arc. No
    // clone + store per flush; a write racing a clear lands in the
    // discarded generation = one missed revisit = the gate opens once more.
    // Advisory, so that is the intended failure mode.
    bits: Vec<AtomicU64>,
    size: usize,
}

// ── Status-code → bucket table (600 B, L1-resident; kills per-event /100) ──────
/// ponytail: derive /24 counts from already-aggregated IpAggs instead of re-scanning
/// raw events. One pass, no second HashMap allocation.
/// Events + distinct member IPs per /24 (aggs are already per-IP-distinct).
fn subnet_counts_of(aggs: &[(IpAddr, IpAgg)]) -> HashMap<SubnetKey, (u32, Vec<IpAddr>)> {
    let mut subnets: HashMap<SubnetKey, (u32, Vec<IpAddr>)> =
        HashMap::with_capacity(aggs.len().min(512));
    for (ip, agg) in aggs {
        // CF-01: 0.0.0.0 and :: both key to 0; unspecified is never a real
        // scanner host, keep it out of subnet aggregates entirely.
        if ip.is_unspecified() {
            continue;
        }
        if let Some(sk) = subnet_key_u128(*ip) {
            let e = subnets.entry(sk).or_insert((0, Vec::new()));
            // Per-IP counts already saturate at u32::MAX, so the sum of two
            // IPs can exceed it. Overflow checks + panic=abort in release make
            // an unchecked `+=` a remotely triggerable daemon abort.
            e.0 = e.0.saturating_add(agg.count);
            e.1.push(*ip);
        }
    }
    subnets
}

/// ponytail: status → bucket helper kept here because the const
/// table lives next to its only consumer. Single L1 lookup; replaces per-event /100.
pub(crate) const fn status_bucket(code: u16) -> u8 {
    if code >= 100 && code < 600 {
        (code / 100 - 1) as u8
    } else {
        255 // invalid
    }
}
// ponytail: const-eval'd table, upgrade path = none needed (600 B, one lookup).
#[rustfmt::skip]
const STATUS_BUCKET: [u8; 600] = {
    let mut t = [255u8; 600];
    let mut i = 0;
    while i < 600 {
        t[i] = status_bucket(i as u16);
        i += 1;
    }
    t
};

// ── Detection engine ─────────────────────────────────────────────────────────

/// Capacity of the ingest channel. IPC telemetry imports this — do not
/// duplicate the number elsewhere.
pub const CHANNEL_CAPACITY: u64 = 64_000;

// Bound distinct pending mitigation keys at admission time, not only after
// a flush. The lock makes the check/evict/insert sequence atomic across the
// normal, L7, and emergency emission paths.
#[cfg(not(test))]
pub(crate) const PENDING_MITIGATION_CAP: usize = 1_048_576;
#[cfg(test)]
pub(crate) const PENDING_MITIGATION_CAP: usize = 64;

/// Item 3: worker-local buffers merge into shared pre_aggs at least this
/// often even if neither time nor shared-size triggers fire — bounds the
/// per-worker head-of-line to ~8k uniques (~600KB) during an
/// extreme IP-fanout burst.
const LOCAL_MERGE_SOFT_CAP: usize = 8_192;

pub struct DetectionEngine {
    store: Arc<Store>,
    config: ConfigHandle,
    metrics: Arc<Metrics>,
    event_tx: Sender<ConnectionEvent>,
    event_rx: Arc<Receiver<ConnectionEvent>>,
    enforcement_tx: mpsc::Sender<EnforceCommand>,
    bloom: ArcSwap<BloomFilter>,
    shutdown: Arc<AtomicBool>,
    /// Pre-aggregation buffer — DashMap is internally thread-safe, no Arc needed.
    /// ahash (item 1): every event hashes its IP here under attacker volume.
    pre_aggs: DashMap<IpAddr, IpAgg, ahash::RandomState>,
    /// Serializes production merges with flush drains so the configured
    /// pre-aggregation entry limit is a hard bound, not a racy trigger.
    pre_aggs_merge_lock: std::sync::Mutex<()>,
    last_pre_aggs_flush_ns: AtomicU64,
    /// Rate observation window: ns timestamp of the FIRST event inserted into
    /// the (previously empty) shared pre-agg map. 0 = no open batch. The rate
    /// passed to flush_batch is measured from this instant, NOT from the last
    /// flush attempt — empty flush attempts only advance the timeout scheduler
    /// (`last_pre_aggs_flush_ns`), never the measurement window.
    pre_aggs_batch_start_ns: AtomicU64,
    /// F9: batch/subnet threads, joined at shutdown (was: detached + blind
    /// 5s sleep in main). Each does a final flush before exit.
    worker_handles: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// P2: CGNAT graduated mitigation guard, clamped tier dispatch.
    cgnat_guard: ramshield_cgnat::CgnatGuard,
    /// P2: Shared memory rule table for proxy lookups.
    ///
    /// The old comment here claimed "<15ns". That figure was not backed by
    /// a measurement, and the measured cost is higher: see
    /// `scripts/shm_lookup_bench.c`, which puts a lookup at roughly 26 ns
    /// for a rule in the primary slot and 36 ns for one at the far end of
    /// the probe window, on the host it was measured on. A cost figure may
    /// only be published with the workload and the machine recorded, which
    /// is what the performance-claims finding (F7) requires.
    shm_table: Arc<ramshield_cgnat::ShmTableManager>,
    /// (ip, reason) admission gate: key -> last-admitted wall-clock ns.
    /// A re-emit for a key inside its cooldown (ttl/2, or 30s for permanent
    /// blocks) is suppressed: the enforcement layer keeps the block alive
    /// and re-admission at the cooldown boundary is the TTL refresh — the
    /// same mitigation no longer re-does WAL append + store write + XDP
    /// apply every flush window. Queue rejection removes the key so the
    /// next window retries instead of suppressing forever.
    pending_mitigations: DashMap<(IpAddr, BlockReason), u64, ahash::RandomState>,
    /// Serializes capacity check/evict/insert so concurrent detector paths
    /// cannot exceed PENDING_MITIGATION_CAP between a len() check and insert.
    pending_mitigation_lock: std::sync::Mutex<()>,
    /// MEM-03: clock gate for the pending-mitigation sweep (ns of the last
    /// sweep). Keeps the O(n) retain off the flush path except once per 30s.
    last_mitigation_sweep: std::sync::atomic::AtomicU64,
    /// Captured at engine startup: whether the forecasting worker will run.
    /// Remains fixed for the engine's lifetime; does not follow hot config
    /// reloads unless the worker is restarted accordingly.
    #[allow(dead_code)]
    forecasting_worker_enabled: bool,
}

impl DetectionEngine {
    /// Compatibility constructor for tests and legacy callers.
    ///
    /// Prefer [`Self::try_new`]: this panics if SHM initialization fails and
    /// must not be used on production boot paths.
    #[deprecated(
        since = "0.6.0",
        note = "use DetectionEngine::try_new; new() panics on SHM init failure"
    )]
    pub fn new(
        store: Arc<Store>,
        config: ConfigHandle,
        enforcement_tx: mpsc::Sender<EnforceCommand>,
        metrics: Arc<Metrics>,
        shutdown: Arc<AtomicBool>,
    ) -> Self {
        match Self::try_new(store, config, enforcement_tx, metrics, shutdown) {
            Ok(engine) => engine,
            Err(error) => panic!("detection SHM initialization failed: {error}"),
        }
    }

    /// Fallible constructor used by production boot and tests.
    ///
    /// SHM open failures surface as `Err` so callers can fail closed without a panic.
    pub fn try_new(
        store: Arc<Store>,
        config: ConfigHandle,
        enforcement_tx: mpsc::Sender<EnforceCommand>,
        metrics: Arc<Metrics>,
        shutdown: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        Self::try_new_with_shm_path(
            store,
            config,
            enforcement_tx,
            metrics,
            shutdown,
            &ramshield_cgnat::ShmTableManager::default_path(),
        )
    }

    /// Like [`Self::try_new`] but opens the SHM table at `shm_path`.
    ///
    /// Used by tests to prove initialization failures propagate as `Err`.
    pub fn try_new_with_shm_path(
        store: Arc<Store>,
        config: ConfigHandle,
        enforcement_tx: mpsc::Sender<EnforceCommand>,
        metrics: Arc<Metrics>,
        shutdown: Arc<AtomicBool>,
        shm_path: &std::path::Path,
    ) -> std::io::Result<Self> {
        let cfg = config.load();
        let bloom_bits = cfg.detection.bloom_bits;
        let forecasting_worker_enabled = cfg.forecasting.enabled;
        // Patch A: publish capacity up front so bloom_fp_ppm has a
        // denominator before the first flush (otherwise the gauge reads 0
        // and the FP estimate is silently disabled).
        metrics.set_bloom_bits(bloom_bits as u64);
        // 64k cap ≈ 4MB RSS, fills in ~64ms at 1M eps — keeps the batch
        // processor honest without megabytes of dead head-of-line buffer.
        // Exported so IPC telemetry can't drift from the real size (F3).
        // Use detection's runtime channel capacity from config, not hardcoded constant.
        // ponytail: lift to Config.detection.batch_channel_capacity when traffic profiles diverge.
        let channel_cap = config.load().detection.batch_channel_capacity;
        let (tx, rx) = bounded::<ConnectionEvent>(channel_cap);
        let shm_table = Arc::new(ramshield_cgnat::ShmTableManager::open_or_create(shm_path)?);
        // pre_aggs writers = batch workers (≤ cores), so 64 shards removes
        // every realistic cross-thread collision. The old derivation
        // (bloom_bits/1024) sized the shard array off an UNRELATED
        // structure: prod 1M-bit bloom -> 1024 shards, stress 8M -> 8192 —
        // every shard lookup chased a huge array of cache lines it could
        // never reuse (TLB tax per event). Shards should track worker
        // count, not bloom size. ponytail: revisit if workers ever > 64.
        Ok(Self {
            store,
            config,
            metrics,
            event_tx: tx,
            event_rx: Arc::new(rx),
            enforcement_tx,
            bloom: ArcSwap::from_pointee(BloomFilter::new(bloom_bits)),
            shutdown,
            pre_aggs: DashMap::with_hasher_and_shard_amount(ahash::RandomState::new(), 64),
            pre_aggs_merge_lock: std::sync::Mutex::new(()),
            last_pre_aggs_flush_ns: AtomicU64::new(mono_ns()),
            pre_aggs_batch_start_ns: AtomicU64::new(0),
            worker_handles: std::sync::Mutex::new(Vec::new()),
            // P2: one SHM open shared by proxy and CGNAT guard.
            shm_table: shm_table.clone(),
            cgnat_guard: ramshield_cgnat::CgnatGuard::new(),
            pending_mitigations: DashMap::with_hasher_and_shard_amount(
                ahash::RandomState::new(),
                32,
            ),
            pending_mitigation_lock: std::sync::Mutex::new(()),
            last_mitigation_sweep: std::sync::atomic::AtomicU64::new(0),
            forecasting_worker_enabled,
        })
    }

    pub fn event_sender(&self) -> Sender<ConnectionEvent> {
        self.event_tx.clone()
    }

    /// P1-8: real ingest-channel depth for the dashboard/healthz backpressure
    /// signal (was a hardcoded 0 stub). tokio mpsc len() is O(1) atomic.
    pub fn event_queue_depth(&self) -> usize {
        self.event_rx.len()
    }

    /// F9: returns the capacity of the channel this DetectionEngine actually
    /// allocated (`detection.batch_channel_capacity` at engine startup, e.g.
    /// via RAMSHIELD_DETECTION__BATCH_CHANNEL_CAPACITY).
    ///
    /// Read from the live bounded channel so it can never drift from the
    /// allocation. `Engine::set_detection()` returns `Err` when this differs
    /// from the startup-configured capacity (F-06: it used to `assert_eq!`,
    /// which aborted the daemon under `panic = "abort"`); returning the
    /// compile-time default here aborted startup for any valid non-default
    /// configuration.
    pub fn event_channel_capacity(&self) -> usize {
        self.event_tx
            .capacity()
            .unwrap_or(CHANNEL_CAPACITY as usize)
    }
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

/// Monotonic nanoseconds since process start — elapsed intervals only.
/// Persisted event timestamps stay on the wall clock (`now_ns`).
fn mono_ns() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

#[cfg(test)]
mod tests;
