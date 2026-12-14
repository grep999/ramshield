use super::*;

impl PeakReservoir {
    pub(crate) const WARM_TICKS: u64 = 60;

    pub(crate) fn new(cap: usize) -> Self {
        Self {
            vals: Vec::with_capacity(cap),
            cap,
            ticks: 0,
            seen: 0,
            // Non-zero seed: xorshift64 with state 0 is stuck at 0.
            rng: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub(crate) fn push(&mut self, dev: f64) -> bool {
        self.ticks += 1;
        if dev <= 0.0 {
            return false;
        }
        // F-026: true reservoir sampling (Algorithm R). The draw range is the
        // count of CANDIDATE peaks seen so far (`seen`), not all observations
        // (`ticks`, which advances on every sample for the warmup clock) —
        // counting non-positive ticks would widen the range and under-sample
        // candidates, biasing the reservoir toward recent residuals.
        self.seen += 1;
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let idx = (self.rng as usize) % self.seen as usize;
        if idx < self.cap {
            if self.vals.len() == self.cap {
                self.vals[idx] = dev;
            } else {
                self.vals.push(dev);
            }
            true
        } else {
            false
        }
    }

    /// Empirical (1 − tail) quantile of observed peaks, e.g. tail=0.001 → q99.9.
    pub(crate) fn extreme_quantile(&mut self, tail: f64) -> Option<f64> {
        if self.ticks < Self::WARM_TICKS || self.vals.len() < 10 {
            return None;
        }
        // ponytail: sort in-place, O(n) allocation saved per tick
        self.vals
            .sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx =
            ((self.vals.len() as f64) * (1.0 - tail)).clamp(0.0, (self.vals.len() - 1) as f64);
        Some(self.vals[idx as usize])
    }

    #[cfg(test)]
    pub(crate) fn warm(&self) -> bool {
        self.ticks >= Self::WARM_TICKS
    }
}

impl Forecaster {
    /// ARCH-01 test hook: the config the next tick would read.
    #[cfg(test)]
    pub(crate) fn current_config(&self) -> ramshield_config::ForecastingConfig {
        self.config.load().forecasting.clone()
    }

    pub fn new(
        store: Arc<Store>,
        config: ConfigHandle,
        enforcement_tx: mpsc::Sender<EnforceCommand>,
        metrics: Arc<Metrics>,
    ) -> Self {
        // Seed the Holt-Winters tunables from the boot-time config. ARCH-01
        // only makes min_entropy / anomaly_zscore live (re-read per tick below):
        // re-seeding alpha/beta/gamma/seasonality mid-stream invalidates the
        // fitted filter state and needs a deliberate reset path.
        // ponytail: extend to live HW tunables when such a reset path exists.
        let fc = config.load().forecasting.clone();
        let hw = HoltWinters::new(
            fc.ewma_alpha,
            fc.hw_beta,
            fc.hw_gamma,
            fc.seasonality_period,
        );
        Self {
            store,
            config,
            enforcement_tx,
            metrics,
            hw: tokio::sync::Mutex::new(hw),
            ewma_var: tokio::sync::Mutex::new(EwmAVar::new(120)),
            cusum: tokio::sync::Mutex::new(CusumState::new(0.5, 4.0)),
            peaks: tokio::sync::Mutex::new(PeakReservoir::new(512)),
            bayesian: tokio::sync::Mutex::new(HypothesisTracker::new()),
            prev_entropy: tokio::sync::Mutex::new(0.0),
            last_slow_ramp_warn_ms: std::sync::atomic::AtomicU64::new(0),
            last_forecast_block_ms: tokio::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    pub async fn run(self: Arc<Self>, shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let mut t1 = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
            _ = t1.tick() => {
                if shutdown.load(std::sync::atomic::Ordering::Relaxed) { return; }
                self.tick_hw().await;
            }
            }
        }
    }

    pub(crate) async fn tick_hw(&self) {
        let traffic = &self.store.traffic;
        let rps = traffic.events_last_second.load(Ordering::Relaxed) as f64;
        let n = traffic.unique_ips_window.load(Ordering::Relaxed);

        // B2-20: idle guard. record_flush only runs on a non-empty detection
        // flush, so a stale last_flush_ns means traffic has stopped — do NOT
        // feed the last non-zero RPS into the model as a fresh observation.
        let last_flush = traffic.last_flush_ns.load(Ordering::Relaxed);
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        if last_flush == 0 || now_ns.saturating_sub(last_flush) > 2_000_000_000 {
            return;
        }

        // ── Signal extraction ────────────────────────────────────────────────
        let (z_signed, f) = {
            let mut hw = self.hw.lock().await;
            // Score the current observation against the PRIOR forecast, then
            // update the model — `update()` returns the forecast for the tick
            // after the one it consumed, so `rps - update(rps)` would leak the
            // sample into its own baseline.
            let f = hw.forecast();
            let residual = rps - f;
            hw.update(rps);
            let z = self.ewma_var.lock().await.update(residual);
            // feed abs residual into PeakReservoir for self-calibrated extremes
            let dev = residual.abs();
            let evicted = self.peaks.lock().await.push(dev);
            if evicted {
                self.metrics.inc_forecast_samples_dropped();
            }
            self.metrics.set_forecast_hw(rps, z.abs(), f);
            (z, f)
        };
        // CUSUM is two-sided: it needs the signed residual. Magnitude-based
        // consumers (metrics, Bayesian likelihoods, spot alarms) use abs.
        // F-027: keep the SIGNED z for the directional likelihoods (H1/H3 have
        // negative-z branches); only magnitude-based consumers take abs.
        let z = z_signed.abs();
        let _ = z;

        let cusum_alarm = self.cusum.lock().await.update(z_signed);

        // ── Threat: drain sample + aggregate ─────────────────────────────────
        // P0 fix: the drained sample is passed to preemptive_block below.
        // Draining here AND again inside preemptive_block meant the second
        // drain always saw an empty queue — forecast-driven blocking was
        // dead code. The sample lives for the whole tick now.
        let threat_sample = self.store.traffic.drain_threat_sample(2_000_000_000);
        let threat = {
            let sample = &threat_sample;
            if sample.is_empty() {
                0.0
            } else {
                let mut m = 0.0f32;
                for (_, t) in sample {
                    if *t > m {
                        m = *t;
                    }
                }
                m as f64
            }
        };

        // ── Entropy delta: current Shannon entropy minus baseline ────────────
        let (delta_h, h) = {
            // ponytail: stack array, no heap alloc per tick
            let mut counts = [0u64; 256];
            let mut total = 0u64;
            for (i, slot) in self.store.traffic.subnet_window.iter().enumerate() {
                let v = slot.load(Ordering::Relaxed);
                counts[i] = v;
                total += v;
            }
            let h = if total > 100 {
                shannon_entropy(&counts, total)
            } else {
                0.0
            };
            let mut prev = self.prev_entropy.lock().await;
            let dh = if *prev == 0.0 { 0.0 } else { h - *prev };
            *prev = h;
            self.metrics.set_entropy(h);
            (dh, h)
        };
        // The entropy floor. Below it the traffic is concentrated on a
        // few subnets, so an entropy DROP is not a flash crowd (a
        // legitimate spread-out surge) but a narrowing - the anomaly the
        // forecaster exists to see. The knob was validated and
        // documented and never read (F-23).
        let concentrated = h < self.config.load().forecasting.min_entropy;

        // ── Bayesian update ──────────────────────────────────────────────────
        let hypothesis = {
            let mut bt = self.bayesian.lock().await;
            let p = bt.bayesian_update(z_signed, delta_h, threat, cusum_alarm);
            let priors = p;
            let decision = bt.best_above_threshold();

            let priors_str = format!(
                "H0={:.3} H1={:.3} H2={:.3} H3={:.3}",
                priors[0], priors[1], priors[2], priors[3]
            );
            debug!(
                "Bayesian rps={:.1} z={:.2} ΔH(1t)={:.2} threat={:.2} cusum={} | {}",
                rps, z, delta_h, threat, cusum_alarm, priors_str
            );
            decision
        };

        // ── Type-specific response ───────────────────────────────────────────
        if n < 10 {
            trace!(
                n,
                rps = %format!("{:.1}", rps),
                z = %format!("{:.2}", z),
                delta_h = %format!("{:.2}", delta_h),
                "forecast tick: skipped, insufficient samples"
            );
            return; // not enough data for any decision
        }
        match hypothesis {
            Some((Hypothesis::VolumetricDoS, conf)) => {
                warn!(
                    "BAYESIAN H1 VOLUMETRIC conf={:.2} z={:.2} threat={:.2} rps={:.1}",
                    conf, z, threat, rps
                );
                self.preemptive_block(&threat_sample).await;
            }
            Some((Hypothesis::SlowRampDoS, conf)) => {
                // H2 persists across ticks once Bayesian confidence locks in;
                // WARN at most once per 30s, debug ticks in between (log-flood
                // fix: 1 Hz WARN spam while a low-z ramp cools down).
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let last = self
                    .last_slow_ramp_warn_ms
                    .load(std::sync::atomic::Ordering::Relaxed);
                if now_ms.saturating_sub(last) >= 30_000 {
                    warn!(
                        "BAYESIAN H2 SLOW-RAMP conf={:.2} z={:.2} cusum rps={:.1}",
                        conf, z, rps
                    );
                    self.last_slow_ramp_warn_ms
                        .store(now_ms, std::sync::atomic::Ordering::Relaxed);
                } else {
                    debug!(
                        "BAYESIAN H2 SLOW-RAMP (cooldown) conf={:.2} z={:.2} cusum rps={:.1}",
                        conf, z, rps
                    );
                }
                self.preemptive_block(&threat_sample).await;
                self.cusum.lock().await.reset();
            }
            Some((Hypothesis::FlashCrowd, conf)) => {
                if concentrated {
                    // The traffic was already concentrated when the
                    // entropy fell, so this is not a legitimate surge
                    // spreading out - it is a narrowing.
                    warn!(
                        "BAYESIAN H3 ENTROPY-ANOMALY conf={:.2} ΔH(1t)={:.2} entropy={:.2} < min_entropy={:.2} rps={:.1} — no block",
                        conf,
                        delta_h,
                        h,
                        self.config.load().forecasting.min_entropy,
                        rps
                    );
                } else {
                    info!(
                        "BAYESIAN H3 FLASH-CROWD conf={:.2} ΔH(1t)={:.2} rps={:.1} — no block",
                        conf, delta_h, rps
                    );
                }
                // intentional: flash crowd = legitimate traffic surge, no blocking
            }
            _ => {
                trace!(
                    n,
                    rps = %format!("{:.1}", rps),
                    z = %format!("{:.2}", z),
                    delta_h = %format!("{:.2}", delta_h),
                    threat = %format!("{:.2}", threat),
                    cusum_alarm,
                    "forecast tick: below all hypothesis gates"
                );
            }
        }

        // ── Legacy fallback: EWMA peak alarm (transitional, remove in v0.4) ─
        // ARCH-01: single load per tick — two loads could straddle a config
        // swap and suppress an already-computed alarm.
        let anomaly_zscore = self.config.load().forecasting.anomaly_zscore;
        let spot_alarm =
            self.peaks
                .lock()
                .await
                .extreme_quantile(0.001)
                .map_or(z > anomaly_zscore, |q| {
                    let dev = (rps - f).abs();
                    dev > q
                });
        if spot_alarm && z > anomaly_zscore && hypothesis.is_none() {
            warn!("LEGACY SPOT z={:.2} rps={:.1}", z, rps);
            self.preemptive_block(&threat_sample).await;
        }
    }

    pub(crate) async fn preemptive_block(&self, sample: &[(std::net::IpAddr, f32)]) {
        // P0 fix: sample is passed in (drained once per tick by tick_hw).
        // The old double-drain made this a no-op every time.
        if sample.is_empty() {
            return;
        }

        let mut n = 0usize;
        let mut rejected_q = 0u32;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut cooldown = self.last_forecast_block_ms.lock().await;
        for &(ip, threat) in sample {
            if threat <= 0.7 {
                continue;
            }
            // F-55 (infra audit): forecasting must never block the host's own
            // addresses — same protected-set contract as detection's
            // admit_mitigation (INTENT-1): loopback ∪ boot floor ∪ config.
            let ip = ramshield_types::canonical_ip(ip);
            let protected = ip.is_loopback()
                || ramshield_types::in_protected_floor(ip)
                || self
                    .config
                    .load()
                    .engine
                    .protected_ips
                    .iter()
                    .any(|p| ramshield_types::canonical_ip(*p) == ip);
            if protected {
                self.metrics.inc_detection_suppressed_protected();
                continue;
            }
            // F-017: same (ip, reason) admission contract as detection.
            if !forecast_cooldown_allows(
                cooldown.get(&ip).copied(),
                now_ms,
                FORECAST_BLOCK_TTL_SECS,
            ) {
                continue;
            }
            if cooldown.len() >= 4096 && !cooldown.contains_key(&ip) {
                // RS-AUD-022: prune expired cooldowns first instead of clearing
                // all live state; then evict oldest entry to stay bounded.
                cooldown.retain(|_, t| now_ms.saturating_sub(*t) < FORECAST_BLOCK_TTL_SECS * 1000);
                if cooldown.len() >= 4096 {
                    // Extract oldest key first, then drop iterator before removing.
                    let oldest_key = cooldown.iter().min_by_key(|&(_, &t)| t).map(|(k, _)| *k);
                    if let Some(key) = oldest_key {
                        cooldown.remove(&key);
                    }
                }
            }
            let cmd = EnforceCommand {
                decision_id: Uuid::new_v4(),
                policy_version: 1,
                source: "forecasting".into(),
                actor: "system".into(),
                timestamp_utc: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0),
                ttl_seconds: FORECAST_BLOCK_TTL_SECS,
                reason: "forecast_anomaly".into(),
                ip,
                cidr: None,
                action: EnforceAction::Block,
                evidence_source: ramshield_types::EvidenceSource::LocalSignals,
            };
            let sent = self.enforcement_tx.try_send(cmd).is_ok();
            if !sent {
                // Sampled: queue-full fires per IP in a burst.
                rejected_q += 1;
                if rejected_q & 0x3FF == 1 {
                    warn!(
                        ip = %ip,
                        rejected_q,
                        "enforcement queue full; forecast block rejected (sampled 1/1024)"
                    );
                }
                self.metrics.inc_forecast_block_rejected();
            } else {
                // F-42: count only commands enforcement actually accepted. The
                // old code counted every attempt, so channel saturation (the
                // moment an operator is deciding whether the flood is handled)
                // over-reported mitigation. Readers: prometheus
                // `blocks_forecast`, dashboard SSE `forecast_blocks`, engine
                // totals (engine/mod.rs:225).
                // RS-AUD-021: insert cooldown only after successful queue
                // admission. If the queue is full, don't suppress retries for
                // the full TTL.
                // Accounting lives here and ONLY here: a second success branch
                // double-counted every accepted forecast block (RS-CUR-03).
                cooldown.insert(ip, now_ms);
                self.metrics.blocks_forecast.fetch_add(1, Ordering::Relaxed);
                self.metrics
                    .record_block_ip(&ip, "forecast_anomaly", "forecasting");
                n += 1;
            }
        }
        if n > 0 {
            info!("pre-emptive blocks: {}", n);
        }
    }
}

#[cfg(test)]
mod reservoir_tests {
    use super::PeakReservoir;

    /// F-026: after the reservoir fills, the sample must still be uniform —
    /// a filled reservoir's quantile is not the newest value.
    #[test]
    fn filled_reservoir_keeps_early_values() {
        let mut r = PeakReservoir::new(16);
        for _ in 0..16 {
            r.push(1.0);
        }
        for _ in 0..2000 {
            r.push(2.0);
        }
        // One late outlier: true reservoir keeps it with p = 16/2001; the
        // biased replace-one-slot version keeps it with certainty.
        r.push(9999.0);
        // The biased version replaces a slot on EVERY observation, so the
        // outlier is always retained; true reservoir keeps it with p=16/2017.
        assert!(
            !r.vals.contains(&9999.0),
            "reservoir is biased to the newest value"
        );
    }
}

#[cfg(test)]
mod cooldown_tests {
    use super::forecast_cooldown_allows;

    /// F-017: a second forecast block for the same IP is suppressed inside the TTL.
    #[test]
    fn second_block_inside_ttl_is_suppressed() {
        assert!(forecast_cooldown_allows(None, 0, 60));
        assert!(!forecast_cooldown_allows(Some(1_000), 2_000, 60));
        assert!(forecast_cooldown_allows(Some(1_000), 61_000, 60));
    }
}
