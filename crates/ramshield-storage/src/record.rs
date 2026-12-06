use super::*;

/// Incremental traffic counters — updated on batch flush, read by forecasting
/// without scanning the full store (Kafka-style consumer lag / Prometheus counters).
#[derive(Debug)]
pub struct TrafficCounters {
    pub events_last_second: AtomicU64,
    pub unique_ips_window: AtomicU64,
    pub promoted_ips: AtomicU64,
    /// Subnet event counts from the latest flush window (for entropy at scale).
    /// Lock-free atomic array for concurrent reads/writes from detection and forecasting.
    pub subnet_window: [AtomicU64; 256],
    /// High-threat IPs from latest flush (bounded sample for preemptive block).
    /// Fixed-capacity MPMC queue. The capacity is enforced by the queue itself,
    /// not by a racy `len()` check performed by concurrent producers.
    pub threat_sample: ArrayQueue<(IpAddr, f32)>,
    /// Monotonic count of samples evicted or rejected at queue capacity.
    pub threat_samples_dropped: AtomicU64,
    /// RAM limit in MB from config.
    pub ram_limit_mb: AtomicUsize,
    /// Byte-precise usage tracking (crate port — complements ram_bytes estimate).
    pub used_bytes: AtomicU64,
    /// Count of insertions rejected due to RAM limit exceeded.
    pub capacity_exceeded_ips: AtomicU64,
    /// Process uptime in seconds.
    pub uptime_secs: AtomicU64,
    /// One-second distinct-IP window for the forecasting action gate.
    /// Bounded: a source-diversity storm can at most lower-bound the count.
    unique_window: std::sync::Mutex<UniqueIpWindow>,
    /// One-second event-rate window (B2-11). record_flush runs every
    /// pre-aggregation interval (~250 ms), so events_last_second must be a
    /// genuine 1 s count, not the last flush's sub-second count.
    rate_window: std::sync::Mutex<RateWindow>,
}

#[derive(Debug)]
struct RateWindow {
    started_at: std::time::Instant,
    events: u64,
}

#[derive(Debug)]
struct UniqueIpWindow {
    started_at: std::time::Instant,
    ips: std::collections::HashSet<IpAddr>,
}

impl UniqueIpWindow {
    const MAX_IPS: usize = 65_536;
}

impl TrafficCounters {
    pub fn new() -> Self {
        Self {
            events_last_second: AtomicU64::new(0),
            unique_ips_window: AtomicU64::new(0),
            promoted_ips: AtomicU64::new(0),
            subnet_window: std::array::from_fn(|_| AtomicU64::new(0)),
            threat_sample: ArrayQueue::new(THREAT_SAMPLE_CAPACITY),
            threat_samples_dropped: AtomicU64::new(0),
            ram_limit_mb: AtomicUsize::new(0),
            used_bytes: AtomicU64::new(0),
            capacity_exceeded_ips: AtomicU64::new(0),
            uptime_secs: AtomicU64::new(0),
            unique_window: std::sync::Mutex::new(UniqueIpWindow {
                started_at: std::time::Instant::now(),
                ips: std::collections::HashSet::new(),
            }),
            rate_window: std::sync::Mutex::new(RateWindow {
                started_at: std::time::Instant::now(),
                events: 0,
            }),
        }
    }

    pub fn record_flush(&self, total_events: u64, subnet_counts: &[u64], ips: &[IpAddr]) {
        // B2-11: accumulate into a genuine 1 s window. record_flush runs
        // every pre-aggregation interval (~250 ms), so publishing the raw
        // per-flush count as "events_last_second" understated the rate ~4x.
        {
            let mut rw = self.rate_window.lock().unwrap_or_else(|e| e.into_inner());
            if rw.started_at.elapsed() >= std::time::Duration::from_secs(1) {
                self.events_last_second.store(rw.events, Ordering::Relaxed);
                rw.events = 0;
                rw.started_at = std::time::Instant::now();
            }
            rw.events = rw.events.saturating_add(total_events);
        }
        // Distinct IPs across the last one-second window, not the last flush
        // (F-024). The gate must see the union over the forecasting interval.
        {
            let mut window = self.unique_window.lock().unwrap_or_else(|e| e.into_inner());
            if window.started_at.elapsed() >= std::time::Duration::from_secs(1) {
                window.ips.clear();
                window.started_at = std::time::Instant::now();
            }
            for ip in ips {
                if window.ips.len() >= UniqueIpWindow::MAX_IPS {
                    break;
                }
                window.ips.insert(*ip);
            }
            self.unique_ips_window
                .store(window.ips.len() as u64, Ordering::Relaxed);
        }
        // Snapshot semantics: this flush's counts fully replace the previous
        // window. Only zero the slots BEYOND the incoming range — slots
        // inside the range are about to be overwritten with the new value
        // anyway. Saves ~256 atomic stores on every flush when the
        // subnet count is well under 256.
        let n = subnet_counts.len().min(256);
        for slot in &self.subnet_window[n..] {
            slot.store(0, Ordering::Relaxed);
        }
        for (i, count) in subnet_counts.iter().take(256).enumerate() {
            self.subnet_window[i].store(*count, Ordering::Relaxed);
        }
    }

    /// Push multiple threat samples into the queue.
    pub fn push_threat_samples(&self, samples: Vec<(IpAddr, f32)>) {
        for item in samples {
            // F-018: no racy len() precheck — push() is the authority.
            match self.threat_sample.push(item) {
                Ok(()) => {}
                Err(_) => {
                    self.threat_samples_dropped.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            }
        }
    }
    /// Atomically drain the threat sample queue.
    pub fn drain_threat_sample(&self) -> Vec<(IpAddr, f32)> {
        let mut sample = Vec::with_capacity(self.threat_sample.len());
        while let Some(item) = self.threat_sample.pop() {
            sample.push(item);
        }
        sample
    }
}

impl Default for TrafficCounters {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Value {
    Counter(u64),
    /// Small payloads stored as Vec<u8>.
    /// Note: we intentionally avoid [u8; 64] because serde only auto-derives
    /// fixed arrays up to [T; 32]. Vec<u8> is serde-compatible at any size.
    Inline(Vec<u8>),
    Blob(Vec<u8>),
    IpRecord(IpRecord),
    SubnetRecord(SubnetRecord),
}

impl Value {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        if bytes.len() <= INLINE_MAX {
            Value::Inline(bytes.to_vec())
        } else {
            Value::Blob(bytes.to_vec())
        }
    }

    pub fn heap_bytes(&self) -> usize {
        match self {
            Value::Inline(v) => v.len(),
            Value::Blob(v) => v.len(),
            // P1 fix: IpRecord/SubnetRecord live INSIDE the enum variant —
            // size_of::<Entry>() already accounts for them. Returning
            // size_of::<IpRecord>() here double-counted ~136 B per blocked
            // IP, starving the RAM budget to roughly half its real size.
            // Both structs are pure-value ([u32; 5], [u64; 4], fieldless
            // enums) — zero heap side-allocation, so 0 is exact.
            Value::IpRecord(_) => 0,
            Value::SubnetRecord(_) => 0,
            _ => 0,
        }
    }

    pub fn is_blocked(&self) -> bool {
        matches!(self, Value::IpRecord(rec) if rec.block_state != BlockState::Clean)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpRecord {
    pub ip: IpAddr,
    pub request_count: u64,
    pub ewma_rps: f64,
    /// P1 CUSUM accumulator (Page 1954) — sustained sub-threshold drift.
    #[serde(default)]
    pub cusum_s: f64,
    /// Slow-EWMA baseline the CUSUM measures deviation from.
    #[serde(default)]
    pub baseline_rps: f64,
    /// Debounce latch: previous sample was over threshold.
    #[serde(default)]
    pub prev_sample_hot: bool,
    /// Flush samples observed (saturating) — gates CUSUM warm-up. u8 is plenty:
    /// 6 samples to arm, saturates long before overflow matters.
    #[serde(default)]
    pub sample_count: u8,
    /// Consecutive samples breaching the opt-in relative detector.
    /// Persisted with the record so detector state does not live in a side map.
    #[serde(default)]
    pub relative_breach_streak: u8,
    /// Sliding-window count of distinct over-threshold batch samples.
    /// Resets on window expiry or block. ponytail: u8 caps at 255.
    #[serde(default)]
    pub pulse_samples_in_window: u8,
    /// Earliest pulse-sample timestamp in the current sliding window (ns).
    /// 0 = window not yet opened. Resets on expiry or block.
    #[serde(default)]
    pub pulse_window_start_ns: u64,
    pub first_seen_ns: u64,
    pub last_seen_ns: u64,
    pub bytes_in: u64,
    pub status_dist: [u32; 5],
    pub proto_fingerprint: u32,
    pub threat_score: f32,
    pub block_state: BlockState,
    /// Adaptive CUSUM variance — baseline for serde default to 0.1 (positive floor).
    #[serde(default = "default_variance")]
    pub variance: f64,
    /// Last completed 1-second bucket timestamp (ns).
    #[serde(default)]
    pub last_bucket_ns: u64,
    /// Adaptive sample count (full u64 — storage keeps legacy u8 sample_count).
    #[serde(default)]
    pub adaptive_sample_count: u64,
    /// Consecutive clean-tick recovery counter while breached.
    #[serde(default)]
    pub recovery_count: u64,
    /// Sub-second bucket accumulator (pps) — flushed at 1s boundary.
    #[serde(default)]
    pub bucket_accum_pps: f64,
    /// Detector mode: 0=WarmingUp, 1=Monitoring, 2=Breached.
    #[serde(default)]
    pub detector_mode: u8,
}

/// Default variance for serde deserialization of legacy IpRecord checkpoints.
#[inline]
pub fn default_variance() -> f64 {
    0.1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum BlockState {
    Clean,
    Suspicious,
    Blocked { reason: BlockReason, since_ns: u64 },
}

/// Subnet aggregate. `network` carries family-complete CIDR metadata
/// (v4 /24, v6 /64) — the single source for display (Task 1: replaces the
/// old v4-shaped `prefix: [u8;3]` that rendered v6 as garbage).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubnetRecord {
    pub network: IpNetwork,
    pub total_rps: u64,
    /// Distinct-source signal for the current window (v4 only): 256-bit map of
    /// seen host octets, 32 B flat. The real swarm signal — one abuser at 500
    /// events is a single offender; 40 distinct IPs × 12 events is an attack.
    /// v6 /64s are too large to bitmap; the batch gate reads exact
    /// `subnet_index` cardinality for them instead (IPv6 plan D1), so
    /// `unique_ips()` returning 0 only means "not the v4 fast path".
    pub host_bitmap: [u64; 4],
    pub last_updated_ns: u64,
    /// F-016: start of the current fixed window. The old code reset only
    /// after an INACTIVITY gap, so continuous traffic kept one accumulator
    /// alive forever and the gate treated it as windowed evidence.
    pub window_start_ns: u64,
}

impl SubnetRecord {
    #[inline]
    pub fn unique_ips(&self) -> u64 {
        self.host_bitmap.iter().map(|w| w.count_ones() as u64).sum()
    }

    #[inline]
    pub(crate) fn mark_host_v4(&mut self, ip: std::net::IpAddr) {
        if let std::net::IpAddr::V4(v4) = ip {
            let o = v4.octets()[3] as usize;
            self.host_bitmap[o / 64] |= 1 << (o % 64);
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub value: Value,
    pub expires_at: Option<Instant>,
}

impl Entry {
    pub fn is_expired(&self) -> bool {
        self.expires_at.is_some_and(|e| Instant::now() > e)
    }
}

#[cfg(test)]
mod threat_queue_tests {
    use super::*;

    /// F-018: push() is the only authority; a full queue drops per item.
    #[test]
    fn full_queue_drops_without_a_racy_precheck() {
        let t = TrafficCounters::new();
        for i in 0..THREAT_SAMPLE_CAPACITY as u32 {
            t.push_threat_samples(vec![("1.2.3.4".parse().unwrap(), i as f32)]);
        }
        let before = t.threat_samples_dropped.load(Ordering::Relaxed);
        t.push_threat_samples(vec![("1.2.3.5".parse().unwrap(), 1.0)]);
        assert_eq!(t.threat_samples_dropped.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn unique_ip_window_unions_multiple_subsecond_flushes() {
        let t = TrafficCounters::new();
        for flush in 0..4u32 {
            let ips: Vec<IpAddr> = (0..5)
                .map(|i| std::net::Ipv4Addr::new(10, flush as u8, 0, i as u8 + 1).into())
                .collect();
            t.record_flush(1, &[], &ips);
        }
        assert_eq!(
            t.unique_ips_window.load(Ordering::Relaxed),
            20,
            "four flushes of five distinct IPs are twenty sources over one second"
        );
    }

    /// B2-11: events_last_second is a genuine 1 s count, not the last
    /// sub-second flush's count. Four 250 ms flushes of 100 events each
    /// accumulate to 400, published on the first flush after the 1 s boundary.
    #[test]
    fn event_rate_accumulates_over_one_second() {
        let t = TrafficCounters::new();
        for _ in 0..4 {
            t.record_flush(100, &[], &[]);
        }
        assert_eq!(
            t.events_last_second.load(Ordering::Relaxed),
            0,
            "sub-second flushes must not publish a partial count"
        );
        std::thread::sleep(std::time::Duration::from_millis(1100));
        t.record_flush(0, &[], &[]);
        assert_eq!(
            t.events_last_second.load(Ordering::Relaxed),
            400,
            "the completed 1 s window publishes the accumulated count"
        );
    }
}
