//! Shared checkpoint coordination between the enforcement actor and the
//! engine's periodic checkpoint loop.
//!
//! Owns two things:
//! * `barrier` — serializes enforcement durable mutations (WAL append +
//!   store mutation) against checkpoint boundary capture. Held briefly, never
//!   across an await, never around XDP/background work.
//! * `state` — a mirror of the enforcement expiration schedules (absolute
//!   Unix-ns deadlines), refreshed by the enforcement tick and consumed by
//!   `build_snapshot()` so checkpoints carry real TTLs instead of `None`.
//!
//! Lives in ramshield-storage so both the engine (which depends on storage)
//! and the enforcement actor (same) can share it without a cycle.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use ramshield_types::IpNetwork;
use tokio::sync::Mutex as TokioMutex;

/// CIDR block state carried in a checkpoint / shared mirror.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CidrSnapshot {
    pub network: IpNetwork,
    pub expires_at_ns: Option<u64>,
}

/// Explicit checkpoint state passed to `build_snapshot` — makes an
/// accidentally-empty checkpoint impossible (a defaulted struct is still
/// explicit at the call site, unlike a HashMap::new()).
#[derive(Debug, Clone, Default)]
pub struct CheckpointState {
    /// ip → absolute Unix-ns deadline (None semantic: absent = permanent).
    pub ip_expirations: std::collections::HashMap<IpAddr, u64>,
    /// Authoritative active CIDRs with their deadlines.
    pub cidrs: Vec<CidrSnapshot>,
}

/// Absolute deadline mirror + checkpoint barrier.
#[derive(Default)]
pub struct CheckpointShared {
    /// See module docs. Lock order: barrier → state (never the reverse).
    pub barrier: TokioMutex<()>,
    state: Mutex<SharedState>,
}

/// Snapshot of expiration deadlines, keyed by absolute Unix-ns.
/// `None`-expiry (permanent) entries are absent by construction: only
/// temporary blocks appear here.
#[derive(Debug, Clone, Default)]
pub struct SharedState {
    pub ip_expirations: HashMap<IpAddr, u64>,
    pub cidr_expirations: HashMap<IpNetwork, u64>,
}

impl SharedState {
    /// Move all entries from `other` into self (replace semantics).
    pub fn copy_from(&mut self, other: SharedState) {
        self.ip_expirations = other.ip_expirations;
        self.cidr_expirations = other.cidr_expirations;
    }
}

impl CheckpointShared {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the mirror wholesale (enforcement tick rebuilds it from its
    /// authoritative maps — bounded by pending expirations, small).
    pub fn publish(&self, state: SharedState) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .copy_from(state);
    }

    /// Point read for the checkpoint builder.
    pub fn state(&self) -> SharedState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Publish one IP expiration immediately. The periodic enforcement tick
    /// still refreshes the complete mirror, but checkpoint creation must not
    /// wait up to one tick to observe a newly scheduled TTL.
    pub fn set_ip_expiration(&self, ip: IpAddr, deadline_ns: u64) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ip_expirations
            .insert(ip, deadline_ns);
    }

    /// Remove one IP expiration immediately.
    pub fn remove_ip_expiration(&self, ip: &IpAddr) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ip_expirations
            .remove(ip);
    }

    /// Publish one CIDR expiration immediately.
    pub fn set_cidr_expiration(&self, network: IpNetwork, deadline_ns: u64) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cidr_expirations
            .insert(network, deadline_ns);
    }

    /// Remove one CIDR expiration immediately.
    pub fn remove_cidr_expiration(&self, network: &IpNetwork) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cidr_expirations
            .remove(network);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn publish_then_state_returns_mirror() {
        let shared = CheckpointShared::new();
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 8, 7));
        let net = IpNetwork::new(ip, 24).unwrap();
        shared.publish(SharedState {
            ip_expirations: [(ip, 123u64)].into(),
            cidr_expirations: [(net, 456u64)].into(),
        });
        let st = shared.state();
        assert_eq!(st.ip_expirations.get(&ip), Some(&123));
        assert_eq!(st.cidr_expirations.get(&net), Some(&456));
        // Empty publish clears.
        shared.publish(SharedState::default());
        assert!(shared.state().ip_expirations.is_empty());
    }

    #[test]
    fn barrier_is_exclusive() {
        let shared = std::sync::Arc::new(CheckpointShared::new());
        let g = shared.barrier.try_lock().unwrap();
        // A second thread must be the one that contends — a same-thread
        // try_lock only proves the lock is not re-entrant. Held across
        // threads is the actual exclusion invariant.
        let s2 = std::sync::Arc::clone(&shared);
        let contended = std::thread::spawn(move || s2.barrier.try_lock().is_err())
            .join()
            .unwrap();
        assert!(contended, "barrier must exclude another thread while held");
        drop(g);
        assert!(shared.barrier.try_lock().is_ok());
    }
}
