//! Unified RamShield storage: sharded in-memory Store (from src, perf-tuned)
//! + WAL / BlobStore durability modules (from crate).
//!
//! Types: `Value::IpRecord` is the canonical per-IP entry; subnet keys are
//! `u128` (IPv4 packed low-32, IPv6 full address) with `IpNetwork` metadata.

pub mod checkpoint_shared;
pub mod subnet;
pub mod wal;

pub use subnet::{SUBNET_KEY_V4_TAG, subnet_key, subnet_key_u128, subnet_key_v4, subnet_key_v6};

mod record;
mod store;

pub use record::{BlockState, Entry, IpRecord, SubnetRecord, TrafficCounters, Value};

use crossbeam_queue::ArrayQueue;
use dashmap::DashMap;
use ramshield_types::{BlockReason, IpNetwork, Result, RsError};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

/// Count of gauge decrements that would have wrapped below zero. Non-zero means
/// an accounting bug elsewhere; the gauge is clamped at zero instead of
/// wrapping to ~2^64 (which would make capacity checks refuse every insert).
static ACCOUNTING_UNDERFLOWS: AtomicU64 = AtomicU64::new(0);

/// Number of clamped (would-have-wrapped) gauge decrements since process start.
pub fn accounting_underflows() -> u64 {
    ACCOUNTING_UNDERFLOWS.load(Ordering::Relaxed)
}

/// Decrement a `u64` gauge without wrapping below zero.
pub(crate) fn sub_saturating_u64(counter: &AtomicU64, by: u64) {
    let prev = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
        Some(v.saturating_sub(by))
    });
    if let Ok(p) = prev
        && p < by
    {
        ACCOUNTING_UNDERFLOWS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Decrement a `usize` gauge without wrapping below zero.
pub(crate) fn sub_saturating_usize(counter: &AtomicUsize, by: usize) {
    let prev = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
        Some(v.saturating_sub(by))
    });
    if let Ok(p) = prev
        && p < by
    {
        ACCOUNTING_UNDERFLOWS.fetch_add(1, Ordering::Relaxed);
    }
}

pub const INLINE_MAX: usize = 64;

/// Maximum number of pending high-threat samples retained for forecasting.
pub const THREAT_SAMPLE_CAPACITY: usize = 1_024;

/// Patch B: subnet dual-gate accumulation window (ns).
///
/// One owner for a value three modules must agree on: the merge reset in
/// `merge_subnet_window` and both windowed-cardinality legs of the dual gate
/// in `ramshield-detection`. The defect this closes: at 2s, a swarm pacing
/// its pulses just past the flush cadence never held the dual gate (at least
/// `subnet_batch_threshold` hosts AND `subnet_batch_min_events` events)
/// across a boundary, because each merge landed after the previous window
/// had already been zeroed — so the detector saw only the current pulse,
/// never the aggregate.
///
/// 4s = 2x the 2s flush cadence, giving every pulse at least one full
/// window to accumulate against. Watch the upper bound when raising this:
/// the prune policy evicts on staleness (see `subnet_batch_scan`), and the
/// gate must stay comfortably shorter than that or live swarms get pruned
/// mid-attack. ponytail: fixed const, not per-subnet config — plumb to
/// Config.detection only if traffic profiles actually diverge.
pub const SUBNET_WINDOW_NS: u64 = 4 * 1_000_000_000;

/// Subnet key: IPv4 packed into low 32 bits, IPv6 full 128 bits.
pub type SubnetKey = u128;
/// ahash everywhere IPs/subnets are keys (RAM-for-CPU item 1): attacker
/// volume multiplies every SipHash. RandomState seeds per-process from the
/// OS — collision-DoS resistant, unlike fixed seeds.
type SubnetTable = DashMap<SubnetKey, SubnetRecord, ahash::RandomState>;
type IpEntryMap = DashMap<IpAddr, Entry, ahash::RandomState>;
// ponytail: plain HashSet, not the local DashSet alias — the inner set is
// only ever touched under the outer entry's shard lock, so DashMap's 32-64
// shards bought zero concurrency and cost ~3 KB per discovered subnet (the
// 2.2 state-DoS arithmetic: 100k rotated subnets ≈ 300 MB of locks for
// nothing). Same publication protocol, ~30x less memory per subnet.
type SubnetIndex =
    DashMap<SubnetKey, std::collections::HashSet<IpAddr, ahash::RandomState>, ahash::RandomState>;

pub struct Store {
    inner: Arc<IpEntryMap>,
    subnet_table: Arc<SubnetTable>,
    /// Reverse index: subnet key -> list of IPs for efficient subnet-based lookups.
    /// Maintained during batch flush to avoid O(store_size) scans.
    subnet_index: Arc<SubnetIndex>,
    /// F-19: exact key count for the cardinality ceiling (the DashMap len()
    /// scan cannot be called while holding a shard lock).
    subnet_index_len: Arc<AtomicUsize>,
    /// B2-10: count of subnet-index insertions refused because the cardinality
    /// ceiling was reached. The refusal is the fail-safe (detection keeps
    /// running), but a full index is a blind spot for new subnets — surface it
    /// instead of dropping the key silently.
    pub subnet_index_ceiling_hits: Arc<AtomicU64>,
    /// B2-1: hard admission ceiling for active CIDR blocks. Without it a flood
    /// of distinct prefixes grows `active_cidrs` without bound (memory DoS).
    pub active_cidrs_len: Arc<AtomicUsize>,
    /// B2-1: count of CIDR admissions refused at the ceiling (surfaced, not
    /// silent — a full table is a blind spot for new prefixes).
    pub active_cidrs_ceiling_hits: Arc<AtomicU64>,
    /// Hard admission ceiling for the subnet aggregate table (F-021).
    subnet_table_len: Arc<AtomicUsize>,
    /// P0 index: currently-blocked IPs. Maintained during insert/remove/evict
    /// to make `get_all_blocked_ips` O(B) instead of O(N) on XDP reconcile.
    /// B = number of blocked IPs (typically 50-200), N = total store size (100k+).
    blocked_set: Arc<DashSet<IpAddr>>,
    /// Active CIDR blocks (network prefixes enforced at the prefix level).
    /// Written ONLY by the enforcement actor — the single owner of block
    /// state. Read by `check_ip` and the dashboard so a query never reports
    /// `blocked:false` for an IP the dataplane is dropping: a member of a
    /// blocked /24 has no `IpRecord.block_state` of its own (the CIDR is the
    /// decision; members are views of it), so per-IP state alone lies.
    pub active_cidrs: Arc<DashSet<IpNetwork>>,
    ram_bytes: Arc<AtomicUsize>,
    /// O(1) blocked count — updated on BlockState transitions in insert().
    /// ponytail: does not track pre-existing blocked IPs from WAL replay unless
    /// replay calls insert() with a Blocked state (it does). add scan at boot
    /// if needed.
    blocked_count: Arc<AtomicU64>,
    /// PERF-02: O(1) entry count for dashboard/metrics readers. `DashMap::len`
    /// walks every shard while taking read locks; this counter is updated at
    /// the same points that mutate `inner` (insert / remove / evict).
    pub(crate) entry_count: Arc<AtomicUsize>,
    pub traffic: Arc<TrafficCounters>,
    pub total_inserts: Arc<AtomicU64>,
    pub total_evictions: Arc<AtomicU64>,
    /// Count of live entries with `expires_at: Some(_)`. RAM-for-CPU item 14:
    /// production inserts pass ttl=None (block TTL lives in the enforcement
    /// actor), so the 60s `evict_expired` janitor walked the whole store to
    /// find zero. This gate makes the no-TTL case O(1). Bookkeeping is
    /// conservative by construction: increments only after a ttl-bearing
    /// insert sticks; every destroy path decrements on an observed Some.
    /// A missed decrement over-counts (scan still runs = old behavior);
    /// an over-decrement is impossible while the invariant holds.
    ttl_entries: Arc<AtomicU64>,
}

/// Minimal single-value set over DashMap (avoids pulling dashmap-set feature).
/// ahash: keys are attacker-controlled IPs/subnets — SipHash (DashMap's
/// RandomState default) burns ~20-30 cycles/hash on the per-event path and
/// invites collision probing. ahash's RandomState seeds from the OS at
/// startup (not fixed), so no key-recovery attack on the seed.
type DashSet<T> = DashMap<T, (), ahash::RandomState>;

// ponytail: `active_cidrs_len` exists only for the lock-free ceiling CAS —
// reading `active_cidrs.len()` inside `entry()` would deadlock on shard locks.
// Treat `active_cidrs` as replay truth; rebuild the counter from set len at
// startup/reconcile before consolidating further.

/// Outcome of `Store::reserve_active_cidr`. `Reserved` means this call created
/// the entry; `AlreadyActive` means it was present and nothing was allocated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CidrReservation {
    Reserved,
    AlreadyActive,
    Full,
}

impl Store {
    /// Admission counter for the subnet aggregate table.
    pub fn subnet_table_counter(&self) -> &AtomicUsize {
        &self.subnet_table_len
    }

    /// B2-1: admit an active CIDR block under a hard ceiling. Returns false
    /// (and counts the refusal) when the table is full — the caller keeps
    /// enforcing other prefixes; a full table is surfaced, not silent.
    pub fn insert_active_cidr(&self, network: IpNetwork) -> bool {
        !matches!(self.reserve_active_cidr(network), CidrReservation::Full)
    }

    /// Reserve a NEW CIDR slot, distinguishing "I created it" from "it was
    /// already active". A caller that arms a rollback on WAL failure must only
    /// do so for `Reserved` — rolling back an `AlreadyActive` entry would delete
    /// another owner's committed block (F-05/F1).
    pub fn reserve_active_cidr(&self, network: IpNetwork) -> CidrReservation {
        use dashmap::mapref::entry::Entry;
        match self.active_cidrs.entry(network) {
            Entry::Occupied(_) => CidrReservation::AlreadyActive,
            Entry::Vacant(v) => {
                if self
                    .active_cidrs_len
                    .try_update(
                        std::sync::atomic::Ordering::SeqCst,
                        std::sync::atomic::Ordering::SeqCst,
                        |n| (n < Self::MAX_ACTIVE_CIDRS).then_some(n + 1),
                    )
                    .is_err()
                {
                    self.active_cidrs_ceiling_hits
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return CidrReservation::Full;
                }
                v.insert(());
                CidrReservation::Reserved
            }
        }
    }

    /// B2-1: drop an active CIDR block, keeping the ceiling counter in step.
    pub fn remove_active_cidr(&self, network: &IpNetwork) {
        if self.active_cidrs.remove(network).is_some() {
            let _ = self.active_cidrs_len.try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |n| Some(n.saturating_sub(1)),
            );
        }
    }

    /// B2-1: hard ceiling on concurrently active CIDR blocks.
    pub const MAX_ACTIVE_CIDRS: usize = 65_536;

    /// B2-25: coarse RAM-budget check used to preflight a block BEFORE it is
    /// journalled, so a capacity failure does not leave a durable WAL record
    /// with no matching store mutation. The precise check still runs at
    /// commit; this only closes the common case without an abort protocol.
    pub fn block_capacity_exceeded(&self) -> bool {
        let limit = self
            .traffic
            .ram_limit_mb
            .load(std::sync::atomic::Ordering::Relaxed)
            .saturating_mul(1024 * 1024);
        self.ram_bytes.load(std::sync::atomic::Ordering::Relaxed) >= limit
    }

    pub fn new(shard_count: usize) -> Self {
        let shards = shard_count.next_power_of_two();
        tracing::debug!("Store::new - Initializing store with {} shards", shards);
        Self {
            inner: Arc::new(IpEntryMap::with_hasher_and_shard_amount(
                ahash::RandomState::new(),
                shards,
            )),
            subnet_table: Arc::new(SubnetTable::with_hasher_and_shard_amount(
                ahash::RandomState::new(),
                32,
            )),
            subnet_index: Arc::new(SubnetIndex::with_hasher_and_shard_amount(
                ahash::RandomState::new(),
                32,
            )),
            subnet_index_len: Arc::new(AtomicUsize::new(0)),
            subnet_index_ceiling_hits: Arc::new(AtomicU64::new(0)),
            active_cidrs_len: Arc::new(AtomicUsize::new(0)),
            active_cidrs_ceiling_hits: Arc::new(AtomicU64::new(0)),
            subnet_table_len: Arc::new(AtomicUsize::new(0)),
            blocked_set: Arc::new(DashSet::with_hasher_and_shard_amount(
                ahash::RandomState::new(),
                32,
            )),
            active_cidrs: Arc::new(DashSet::with_hasher_and_shard_amount(
                ahash::RandomState::new(),
                32,
            )),
            ram_bytes: Arc::new(AtomicUsize::new(0)),
            blocked_count: Arc::new(AtomicU64::new(0)),
            entry_count: Arc::new(AtomicUsize::new(0)),
            traffic: Arc::new(TrafficCounters::new()),
            total_inserts: Arc::new(AtomicU64::new(0)),
            total_evictions: Arc::new(AtomicU64::new(0)),
            ttl_entries: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[derive(Debug)]
pub struct StoreStats {
    pub ips_tracked: usize,
    pub blocked: u64,
    pub ram_bytes: usize,
    pub ram_limit_mb: usize,
    pub uptime_secs: u64,
    pub evictions: u64,
}

#[cfg(test)]
mod tests;
