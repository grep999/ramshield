//! Hybrid Logical Clock (HLC) with burst-safe 32-bit logical counter
//!
//! 64-bit wall-clock milliseconds + 32-bit logical counter.
//! 32-bit counter avoids the 3.6-year wrap that a 16-bit counter would hit
//! under sustained burst traffic.

use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Hlc {
    state: Mutex<(u64, u32)>,
    tick_count: AtomicU64,
}

impl Hlc {
    pub fn new() -> Self {
        Self {
            state: Mutex::new((0, 0)),
            tick_count: AtomicU64::new(0),
        }
    }

    /// Merge-and-tick: advance past local wall clock and received remote
    /// timestamp, bump the logical counter when physical time is tied.
    /// The mutex makes the physical/logical pair one atomic state transition
    /// under concurrent callers.
    pub fn tick(&self, remote_ms: u64, remote_seq: u32) -> (u64, u32) {
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (cur_phys, cur_seq) = *state;
        // F-23: a remote timestamp beyond the 30 s skew window must not pin the
        // physical component at u64::MAX forever.
        let remote_ms = remote_ms.min(wall_ms.saturating_add(30_000));
        let next_phys = wall_ms.max(remote_ms).max(cur_phys);
        let next_seq = if next_phys == cur_phys && next_phys == remote_ms {
            cur_seq.max(remote_seq).saturating_add(1)
        } else if next_phys == cur_phys {
            cur_seq.saturating_add(1)
        } else {
            0
        };
        *state = (next_phys, next_seq);
        self.tick_count.fetch_add(1, Ordering::Relaxed);
        (next_phys, next_seq)
    }

    pub fn tick_count(&self) -> u64 {
        self.tick_count.load(Ordering::Relaxed)
    }

    /// Local-only tick: advance past the wall clock, zero the counter when
    /// physical time moves, else bump it.
    pub fn now(&self) -> u128 {
        let (phys, seq) = self.tick(0, 0);
        ((phys as u128) << 32) | (seq as u128)
    }
}

impl Default for Hlc {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonicity() {
        let hlc = Hlc::new();
        let t1 = hlc.now();
        let t2 = hlc.now();
        assert!(t2 >= t1);
        assert_eq!(hlc.tick_count(), 2);
    }

    // Chat-audit batch 3 (hlc.rs WEAK): `t2 >= t1` allows equality, so a
    // broken seq bump under burst would pass. The stamp must be strictly
    // increasing and unique across a same-millisecond burst — that is the
    // property the 32-bit counter exists to provide.
    #[test]
    fn burst_ticks_are_strictly_increasing_and_unique() {
        let hlc = Hlc::new();
        let mut prev = 0u128;
        let mut seen = std::collections::HashSet::new();
        for i in 0..1_000 {
            let t = hlc.now();
            assert!(
                t > prev || i == 0,
                "stamp {i} must strictly increase within a burst: {t} <= {prev}"
            );
            assert!(seen.insert(t), "duplicate stamp within a burst: {t}");
            prev = t;
        }
        assert_eq!(seen.len(), 1_000);
        assert_eq!(hlc.tick_count(), 1_000);
    }

    // Concurrent callers must never mint the same stamp: the mutex makes the
    // (phys, seq) pair one transition, so every racing tick gets its own seq.
    #[test]
    fn concurrent_ticks_never_collide() {
        let hlc = std::sync::Arc::new(Hlc::new());
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let h = std::sync::Arc::clone(&hlc);
                std::thread::spawn(move || (0..250).map(|_| h.now()).collect::<Vec<_>>())
            })
            .collect();
        let mut all = Vec::with_capacity(8 * 250);
        for h in handles {
            all.extend(h.join().expect("tick thread must not panic"));
        }
        let unique: std::collections::HashSet<_> = all.iter().copied().collect();
        assert_eq!(
            unique.len(),
            all.len(),
            "racing ticks minted duplicate stamps: {} unique of {}",
            unique.len(),
            all.len()
        );
        assert_eq!(hlc.tick_count(), 2_000);
    }

    #[test]
    fn remote_timestamp_wins() {
        let hlc = Hlc::new();
        // F-23: a remote stamp beyond the 30 s skew window is clamped — it must
        // not pin the physical component at u64::MAX forever.
        let (phys, seq) = hlc.tick(u64::MAX, 7);
        assert!(phys < u64::MAX, "remote stamp must be clamped: {phys}");
        assert!(
            phys > 1_600_000_000_000,
            "physical stays at wall clock: {phys}"
        );
        assert!(seq == 0, "clamped remote ahead → seq reset, got {seq}");
        let (_, seq2) = hlc.tick(0, 0);
        assert!(seq2 >= 1, "tie on physical → seq bumps, got {seq2}");
    }
}
