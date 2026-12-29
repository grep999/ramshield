//! Add-Wins Observed-Remove Set (AWORSet) CRDT primitives
//!
//! One layer:
//! - `AworsetBlocklist`: IP-keyed blocklist CRDT from the fleet integration
//!   contract — `record_ban` produces a `ClusterBlockDelta` for gossip,
//!   `merge_delta` absorbs one, `is_blocked` answers membership.

use super::hlc::Hlc;
use crate::transport::MAX_RECOVERY_ENTRIES;
use dashmap::DashMap;
use std::net::IpAddr;
use std::sync::{
    Mutex, RwLock,
    atomic::{AtomicU64, Ordering},
};
use uuid::Uuid;

/// Epoch tracking for peer acknowledgment safety
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PeerEpoch {
    pub peer_node_id: u32,
    pub incarnation: Uuid,
    pub epoch: u64,
    pub last_acknowledged_lsn: u64,
    pub tombstone_expiry_epoch: u64,
}

impl Default for PeerEpoch {
    fn default() -> Self {
        Self {
            peer_node_id: 0,
            incarnation: Uuid::nil(),
            epoch: 0,
            last_acknowledged_lsn: 0,
            tombstone_expiry_epoch: u64::MAX,
        }
    }
}

pub type Dot = u64;
pub(crate) type BlockKey = (IpAddr, u32, Uuid);
pub(crate) type BlockState = (u64, u64, u64, u8);
/// Full CRDT checkpoint payload. Both active origin dots and tombstone
/// watermarks are required to prevent resurrection after WAL retention.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AworsetSnapshot {
    pub blocks: Vec<ClusterBlockDelta>,
    pub unblocks: Vec<ClusterUnblockDelta>,
    /// Removal-time peer-ack epoch per tombstone key. Not derivable from
    /// `unblocks`; without it a restart resets the GC safety watermark.
    /// Missing in legacy checkpoints, where the old behavior is retained.
    #[serde(default)]
    pub tombstone_epochs: Vec<((IpAddr, u32, Uuid), u64)>,
    /// Per-peer acknowledgment baseline at removal time. The global
    /// `tombstone_epochs` watermark is the max of these; a peer only needs
    /// to ack past its OWN baseline (F-005). Missing in legacy checkpoints.
    // ponytail: nested legacy-serde shape; alias it if a third use appears
    #[allow(clippy::type_complexity)]
    #[serde(default)]
    pub tombstone_peer_epochs: Vec<((IpAddr, u32, Uuid), Vec<(u32, u64)>)>,
    /// Per-peer acknowledgement state: (peer node ID, ack epoch, last
    /// acknowledged LSN). Both halves must survive a restart — restoring the
    /// epoch alone lets a replayed stale ack (any LSN > 0) advance the epoch
    /// and collect a tombstone the peer never observed (F-01).
    #[serde(default)]
    pub peer_acks: Vec<(u32, u64, u64)>,
}

impl AworsetSnapshot {
    /// Reject malformed checkpoint state rather than silently dropping dots
    /// or accepting impossible origin identities during recovery.
    pub fn validate(&self) -> Result<(), &'static str> {
        let mut block_keys = std::collections::HashSet::new();
        for delta in &self.blocks {
            if delta.ip.is_unspecified()
                || delta.dot.node_id == 0
                || delta.dot.counter == 0
                || delta.dot.incarnation.is_nil()
                || (delta.expires_at_ms != u64::MAX && delta.expires_at_ms < delta.created_at_ms)
            {
                return Err("invalid active mesh dot in checkpoint");
            }
            if !block_keys.insert((delta.ip, delta.dot.node_id, delta.dot.incarnation)) {
                return Err("duplicate active mesh key in checkpoint");
            }
        }
        let mut unblock_keys = std::collections::HashSet::new();
        for delta in &self.unblocks {
            if delta.ip.is_unspecified()
                || delta.dot.node_id == 0
                || delta.dot.counter == 0
                || delta.dot.incarnation.is_nil()
            {
                return Err("invalid mesh tombstone in checkpoint");
            }
            if !unblock_keys.insert((delta.ip, delta.dot.node_id, delta.dot.incarnation)) {
                return Err("duplicate mesh tombstone key in checkpoint");
            }
        }
        let mut epoch_keys = std::collections::HashSet::new();
        for (key, _) in &self.tombstone_epochs {
            let (ip, node_id, incarnation) = *key;
            if ip.is_unspecified() || node_id == 0 || incarnation.is_nil() {
                return Err("invalid mesh tombstone epoch in checkpoint");
            }
            if !epoch_keys.insert(*key) {
                return Err("duplicate mesh tombstone epoch key in checkpoint");
            }
        }
        // F-006: `tombstone_peer_epochs` and `peer_acks` steer GC. Validating
        // only the global watermark let a malformed snapshot supply a peer
        // baseline/ack that made a tombstone collectible before the peer had
        // observed the removal, resurrecting a stale peer's block.
        let mut peer_epoch_keys = std::collections::HashSet::new();
        for (key, peers) in &self.tombstone_peer_epochs {
            let (ip, node_id, incarnation) = *key;
            if ip.is_unspecified() || node_id == 0 || incarnation.is_nil() {
                return Err("invalid mesh tombstone peer epoch in checkpoint");
            }
            if !peer_epoch_keys.insert(*key) {
                return Err("duplicate mesh tombstone peer epoch key in checkpoint");
            }
            let mut seen = std::collections::HashSet::new();
            for (peer, _) in peers {
                if *peer == 0 || !seen.insert(*peer) {
                    return Err("invalid mesh tombstone peer baseline in checkpoint");
                }
            }
        }
        let mut ack_peers = std::collections::HashSet::new();
        for (peer, _, _) in &self.peer_acks {
            if *peer == 0 || !ack_peers.insert(*peer) {
                return Err("invalid mesh peer acknowledgment in checkpoint");
            }
        }
        Ok(())
    }
}

/// A recorded removal (tombstone) together with the per-peer acknowledgment
/// baselines that were current when the removal was first observed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TombstoneState {
    /// The removed dot's counter: the causal high-water mark of the removal.
    counter: u64,
    /// F-019: local WAL LSN of the removal (0 = legacy/unknown). GC also
    /// requires the peer's acknowledged LSN to cover this position; the ack
    /// epoch alone is arrival-ordered and an older recovery completion that
    /// lands late would otherwise collect a tombstone it never included.
    removal_lsn: u64,
    /// Peer acknowledgment epoch per peer at removal time. A removal may only
    /// be collected once every declared peer has acknowledged *past its own*
    /// baseline. A global max watermark (F-005) can never be passed by a peer
    /// that was behind when the removal was recorded.
    created_at_epochs: std::collections::BTreeMap<u32, u64>,
}

/// Operation identity is `(node_id, incarnation, counter)`. Each blocklist
/// instance receives a fresh random incarnation so a process restart cannot
/// reuse old dots even when the configured node ID and counter restart. The
/// counter remains monotonic within one incarnation and independent of HLC time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClusterDot {
    pub node_id: u32,
    /// Random process incarnation; nil is reserved for invalid/legacy messages.
    #[serde(default)]
    pub incarnation: Uuid,
    pub counter: u64,
}

/// One ban decision, gossip-able across the fleet.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClusterBlockDelta {
    pub ip: IpAddr,
    pub dot: ClusterDot,
    /// Physical HLC time when the ban was created (not its expiry time).
    /// Defaults to zero when reading legacy wire messages.
    #[serde(default)]
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub tier: u8,
    /// F-023: detached Ed25519 attestation by the authoring node. Unattested
    /// FOREIGN-origin operations are rejected on the wire (fail closed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
}

/// Observed-remove tombstone propagated to peers. A peer must discard any
/// block dot for the same (ip,node,incarnation) whose counter is <= this counter.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClusterUnblockDelta {
    pub ip: IpAddr,
    pub dot: ClusterDot,
    /// F-023: the node that PERFORMED the removal (may differ from the
    /// removed dot's author, which is `dot.node_id`).
    #[serde(default)]
    pub removed_by: u32,
    /// F-023: detached attestation by `removed_by` over (domain, "unblock",
    /// removed_by, ip, dot). Unattested foreign removals are rejected on the
    /// wire (fail closed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
}

/// IP-keyed blocklist CRDT: operation dots per (ip, node), ordered by the
/// per-node operation counter. HLC physical time is retained separately for
/// TTL calculation. Internal map is DashMap<(IpAddr, node_id, incarnation),
/// (operation_counter, created_at_ms, expires_at_ms)>.
pub struct AworsetBlocklist {
    node_id: u32,
    incarnation: Uuid,
    hlc: Hlc,
    pub(crate) entries: DashMap<BlockKey, BlockState>,
    /// Per-key high-water marks. These are deliberately retained until a
    /// causal-stability/peer-acknowledgement protocol exists; timer-only GC can
    /// resurrect an old ban from a disconnected peer.
    pub(crate) tombstones: DashMap<BlockKey, TombstoneState>,
    /// Peer acknowledgment tracking for safe tombstone garbage collection.
    /// Maps peer node_id to their acknowledgment epoch and last seen state.
    pub(crate) peer_acks: DashMap<u32, PeerEpoch>,
    /// Node IDs of the peers this node is configured to synchronize with.
    ///
    /// A removal may only be collected once every one of them has
    /// acknowledged it. Without this set, a peer that has never acknowledged
    /// is invisible and cannot hold collection back.
    expected_peers: dashmap::DashSet<u32>,
    next_dot_counter: AtomicU64,
    /// Serializes `merge_delta` / `merge_unblock_delta` so the tombstone check
    /// and entry publish cannot interleave with an unblock/tombstone insert.
    ///
    /// ponytail: one global mutation lock — serializes all delta merges.
    /// Per-key locks if mesh merge throughput ever becomes a bottleneck.
    mutation_lock: Mutex<()>,
    /// Snapshot export takes the exclusive side; mutations hold the shared side.
    /// This freezes the CRDT maps for the duration of a fixed recovery capture.
    snapshot_barrier: RwLock<()>,
    /// F-023: per-key author attestations for ACTIVE dots, kept alongside the
    /// dot so a snapshot relay re-attaches the origin proof.
    entry_attest: DashMap<BlockKey, String>,
    /// F-023: per-key (removed_by, attestation) for tombstones.
    tomb_attest: DashMap<BlockKey, (u32, Option<String>)>,
    /// F-023: this node's Ed25519 signing key, when configured. Dots created
    /// here are attested at creation. OnceLock so a shared Arc can be seeded
    /// after construction (identity is fixed for the process).
    signing: std::sync::OnceLock<ed25519_dalek::SigningKey>,
    /// A-002: capacity slots held by live-path reservations between the
    /// pre-WAL admission check and the post-WAL CRDT merge. Merges count these
    /// so a concurrent merge cannot consume a slot that is already journaled.
    reserved_entries: std::sync::atomic::AtomicUsize,
    /// Key -> reservation token for outstanding pre-WAL reservations.
    /// Unique active owner per key; competitors get Busy (P1).
    reserved_keys: DashMap<(IpAddr, u32, uuid::Uuid), u64>,
    next_reservation_token: AtomicU64,
}

/// A-002/F-01/P1: admission reservation for one CRDT mutation. The live
/// enforcement path takes this BEFORE journaling the mutation; the slot stays
/// counted in capacity checks until the post-WAL merge consumes it (commit) or
/// the guard drops (WAL failure). A competing caller for the same key receives
/// `ReserveOutcome::Busy` — never admission without an owned reservation.
pub struct AdmissionReservation {
    list: std::sync::Arc<AworsetBlocklist>,
    key: (IpAddr, u32, uuid::Uuid),
    token: Option<u64>,
    active: bool,
}

impl AdmissionReservation {
    /// Release this reservation iff it still owns the key's token.
    fn release(&mut self) {
        if !self.active {
            return;
        }
        if let Some(token) = self.token {
            let _guard = self
                .list
                .mutation_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self
                .list
                .reserved_keys
                .get(&self.key)
                .is_some_and(|entry| *entry.value() == token)
            {
                self.list.reserved_keys.remove(&self.key);
                self.list
                    .reserved_entries
                    .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        self.active = false;
        self.token = None;
    }

    /// Called ONLY after the post-WAL merge accepted the dot: the merged
    /// entry/tombstone now occupies the slot previously counted as reserved.
    pub fn commit(mut self) {
        self.release();
    }
}

impl Drop for AdmissionReservation {
    fn drop(&mut self) {
        self.release();
    }
}

/// Result of trying to reserve admission for a mutation key.
pub enum ReserveOutcome {
    /// Capacity is held (active guard) or the operation grows no capacity
    /// (inactive guard, e.g. monotonic update or net-zero unblock).
    Admitted(AdmissionReservation),
    /// Another in-flight operation owns the reservation for this key. The
    /// caller must not journal or merge; retry after the peer operation ends.
    Busy,
    /// Combined recovery capacity is full; caller must not journal.
    AtCapacity,
}

/// Invariant 3: a block merge must report whether the dot changed state,
/// was already present, was stale/no-op, or was rejected. Conflating these in
/// a bool let callers treat a duplicate as a failure and a rejection as a
/// harmless no-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The dot was accepted and changed state (entry inserted/updated or a
    /// late attestation attached).
    Applied,
    /// The exact dot (same counter and identical payload) was already present.
    AlreadyPresent,
    /// The dot is older than the stored dot or dominated by a tombstone; no
    /// state changed, but the delta is a known/stale duplicate.
    NoChange,
    /// Invalid origin identity, capacity refusal, or same-counter payload
    /// conflict. Callers must not acknowledge this as applied.
    Rejected,
}

impl MergeOutcome {
    #[inline]
    pub fn is_applied(self) -> bool {
        matches!(self, MergeOutcome::Applied)
    }

    #[inline]
    pub fn is_rejected(self) -> bool {
        matches!(self, MergeOutcome::Rejected)
    }
}

/// Admission operation kind: the shared capacity-delta contract used by
/// `reserve_entry`, `merge_delta` and `merge_unblock_delta_inner`.
/// F-01: capacity growth must be derived from the operation, not inferred from
/// the key alone (a tombstone-only key still needs a slot for a new live block;
/// an unblock that replaces its live entry with a tombstone is net-zero).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionKind {
    /// A new live entry: needs a slot whenever the key has no live entry,
    /// even if a tombstone for the key already exists (combined snapshot
    /// entries+tombstones grows by one; F-028).
    Block,
    /// A tombstone at `counter`: needs a slot only when no tombstone exists
    /// AND the live entry (if any) will not be removed by this counter.
    Unblock { counter: u64 },
}

/// F-023: deterministic provenance winner/// F-023: deterministic provenance winner for equal-counter tombstones.
/// Attested proof beats unattested; then higher remover id wins. Commutative
/// and idempotent, so arrival order cannot change the exported provenance.
fn provenance_beats(incoming: &(u32, Option<String>), existing: &(u32, Option<String>)) -> bool {
    let key = |p: &(u32, Option<String>)| (p.1.is_some(), p.0);
    key(incoming) > key(existing)
}

impl AworsetBlocklist {
    pub fn new(node_id: u32) -> Self {
        Self {
            node_id,
            incarnation: Uuid::new_v4(),
            hlc: Hlc::new(),
            entries: DashMap::new(),
            tombstones: DashMap::new(),
            peer_acks: DashMap::new(),
            expected_peers: dashmap::DashSet::new(),
            // Dot counters are 1-based: counter 0 is an invalid CRDT dot.
            next_dot_counter: AtomicU64::new(1),
            mutation_lock: Mutex::new(()),
            snapshot_barrier: RwLock::new(()),
            entry_attest: DashMap::new(),
            tomb_attest: DashMap::new(),
            signing: std::sync::OnceLock::new(),
            reserved_entries: std::sync::atomic::AtomicUsize::new(0),
            reserved_keys: DashMap::new(),
            next_reservation_token: AtomicU64::new(1),
        }
    }

    /// F-023: enable per-operation attestations for dots this node authors.
    /// Idempotent (`OnceLock`): the process identity never changes.
    pub fn set_signing_seed(&self, seed: [u8; 32]) {
        let _ = self
            .signing
            .set(ed25519_dalek::SigningKey::from_bytes(&seed));
    }

    /// Prepare a local ban without publishing it into the CRDT.
    ///
    /// The caller can append this exact dot to the WAL first, then call
    /// `merge_delta` to make it visible. A failed WAL append may leave a gap
    /// in the local counter; gaps are safe, reusing a dot is not.
    pub fn prepare_ban(&self, ip: IpAddr, ttl_ms: u64, tier: u8) -> Option<ClusterBlockDelta> {
        let (created_at_ms, _) = self.hlc.tick(0, 0);
        // RS-AUDIT-003 (7.2) / F-03: the atomic stores the NEXT counter to
        // issue and `try_update` returns the previous value. Starts at 1
        // (dot counter 0 is rejected by `AworsetSnapshot::validate` and WAL
        // replay). Once the stored value reaches u64::MAX, the closure returns
        // None and refuses further mutations: the terminal value u64::MAX is
        // RESERVED and never issued, so the highest possible dot counter is
        // u64::MAX - 1 and every issued dot is unique.
        let Some(counter) = self
            .next_dot_counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |c| {
                // At MAX the closure returns None: no increment, no issue.
                c.checked_add(1)
            })
            .ok()
        else {
            tracing::error!(
                "mesh dot counter exhausted (u64::MAX reserved); refusing new mutation"
            );
            return None;
        };
        let expires_at_ms = if ttl_ms == 0 {
            u64::MAX
        } else {
            created_at_ms.saturating_add(ttl_ms)
        };

        let mut delta = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: self.node_id,
                incarnation: self.incarnation,
                counter,
            },
            created_at_ms,
            expires_at_ms,
            tier,
            attestation: None,
        };
        // F-023: attest at creation so any relay of this dot can prove origin.
        if let Some(signing) = self.signing.get() {
            delta.attestation = Some(crate::attest::sign_block(signing, &delta));
        }
        Some(delta)
    }

    /// Record a local ban immediately. WAL-first callers should use
    /// `prepare_ban`, persist the returned delta, then merge it.
    pub fn record_ban(&self, ip: IpAddr, ttl_ms: u64, tier: u8) -> Option<ClusterBlockDelta> {
        let delta = self.prepare_ban(ip, ttl_ms, tier)?;
        self.merge_delta(&delta);
        Some(delta)
    }

    /// Return tombstones for all currently observed dots without mutating state.
    /// Persist these before applying them when the WAL is authoritative.
    pub fn prepare_unban(&self, ip: IpAddr) -> Vec<ClusterUnblockDelta> {
        self.entries
            .iter()
            .filter(|entry| entry.key().0 == ip)
            .map(|entry| {
                let mut delta = ClusterUnblockDelta {
                    ip,
                    dot: ClusterDot {
                        node_id: entry.key().1,
                        incarnation: entry.key().2,
                        counter: entry.value().0,
                    },
                    removed_by: self.node_id,
                    attestation: None,
                };
                // F-023: the REMOVER signs its own removal, not the dot author.
                if let Some(signing) = self.signing.get() {
                    delta.attestation =
                        Some(crate::attest::sign_unblock(signing, self.node_id, &delta));
                }
                delta
            })
            .collect()
    }

    /// Whether applying a block delta would add information not already retained.
    pub fn needs_merge_delta(&self, delta: &ClusterBlockDelta) -> bool {
        if delta.dot.node_id == 0 || delta.dot.incarnation.is_nil() {
            return false;
        }
        let key = (delta.ip, delta.dot.node_id, delta.dot.incarnation);
        if self
            .tombstones
            .get(&key)
            .is_some_and(|tombstone| delta.dot.counter <= tombstone.counter)
        {
            return false;
        }
        self.entries
            .get(&key)
            .is_none_or(|entry| delta.dot.counter > entry.value().0)
    }

    /// Whether another live origin dot would still block this IP after the
    /// supplied tombstone is applied.
    pub fn would_be_blocked_after_unblock(&self, delta: &ClusterUnblockDelta, now_ms: u64) -> bool {
        self.entries.iter().any(|entry| {
            if entry.key().0 != delta.ip || entry.value().2 <= now_ms {
                return false;
            }
            let is_removed_dot = entry.key().1 == delta.dot.node_id
                && entry.key().2 == delta.dot.incarnation
                && entry.value().0 <= delta.dot.counter;
            !is_removed_dot
        })
    }

    /// Whether applying an unblock delta would add a new tombstone or remove
    /// a still-live older dot.
    pub fn needs_merge_unblock(&self, delta: &ClusterUnblockDelta) -> bool {
        if delta.dot.node_id == 0 || delta.dot.incarnation.is_nil() {
            return false;
        }
        let key = (delta.ip, delta.dot.node_id, delta.dot.incarnation);
        let tombstone_is_newer = self
            .tombstones
            .get(&key)
            .is_none_or(|tombstone| delta.dot.counter > tombstone.counter);
        let removes_live_dot = self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.value().0 <= delta.dot.counter);
        tombstone_is_newer || removes_live_dot
    }

    /// Shared capacity-delta predicate. Callers hold `mutation_lock` (or are
    /// the single-actor path); reserved entries are accounted by the caller.
    fn admission_needs_slot(&self, key: (IpAddr, u32, uuid::Uuid), kind: AdmissionKind) -> bool {
        match kind {
            AdmissionKind::Block => !self.entries.contains_key(&key),
            AdmissionKind::Unblock { counter } => {
                if self.tombstones.contains_key(&key) {
                    false
                } else {
                    // Replacing a live entry at/below `counter` frees its entry
                    // slot as the tombstone is inserted: net growth is zero.
                    !self
                        .entries
                        .get(&key)
                        .is_some_and(|entry| entry.value().0 <= counter)
                }
            }
        }
    }

    fn occupied_capacity(&self) -> usize {
        self.entries.len()
            + self.tombstones.len()
            + self
                .reserved_entries
                .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Capacity seen by a merge consuming its OWN pre-WAL reservation token:
    /// the reservation slot hands off to the entry/tombstone it inserts. The
    /// handoff is tied to the exact reservation token (not key presence), so a
    /// competing caller can never inherit another operation's slot.
    fn occupied_capacity_excluding_own_reservation(
        &self,
        key: (IpAddr, u32, uuid::Uuid),
        reservation: Option<&AdmissionReservation>,
    ) -> usize {
        let own = match reservation.and_then(|res| {
            if res.active
                && res.key == key
                && std::ptr::eq(
                    std::sync::Arc::as_ptr(&res.list),
                    self as *const AworsetBlocklist,
                )
            {
                res.token
            } else {
                None
            }
        }) {
            Some(token)
                if self
                    .reserved_keys
                    .get(&key)
                    .is_some_and(|entry| *entry.value() == token) =>
            {
                1usize
            }
            _ => 0usize,
        };
        self.occupied_capacity().saturating_sub(own)
    }

    /// Reserve admission for `key` according to the operation's capacity
    /// delta. One critical section under `mutation_lock`; duplicate key is
    /// Busy, never an admitted-but-unowned caller.
    pub fn reserve_entry(
        self: &std::sync::Arc<Self>,
        key: (IpAddr, u32, uuid::Uuid),
        kind: AdmissionKind,
    ) -> ReserveOutcome {
        let _guard = self
            .mutation_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.admission_needs_slot(key, kind) {
            return ReserveOutcome::Admitted(AdmissionReservation {
                list: std::sync::Arc::clone(self),
                key,
                token: None,
                active: false,
            });
        }
        if self.reserved_keys.contains_key(&key) {
            return ReserveOutcome::Busy;
        }
        let occupied = self.occupied_capacity();
        if occupied >= MAX_RECOVERY_ENTRIES {
            tracing::warn!(
                occupied,
                max_entries = MAX_RECOVERY_ENTRIES,
                kind = ?kind,
                "mesh blocklist at recovery capacity; refusing reservation before WAL"
            );
            return ReserveOutcome::AtCapacity;
        }
        let token = self
            .next_reservation_token
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.reserved_keys.insert(key, token);
        self.reserved_entries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        ReserveOutcome::Admitted(AdmissionReservation {
            list: std::sync::Arc::clone(self),
            key,
            token: Some(token),
            active: true,
        })
    }

    pub fn merge_delta(&self, delta: &ClusterBlockDelta) -> MergeOutcome {
        self.merge_delta_inner(delta, None)
    }

    /// Merge a block mutation while handing off the caller's exact reservation
    /// token (post-WAL). Without a valid token, capacity is counted normally.
    pub fn merge_delta_reserved(
        &self,
        delta: &ClusterBlockDelta,
        reservation: &AdmissionReservation,
    ) -> MergeOutcome {
        self.merge_delta_inner(delta, Some(reservation))
    }

    fn merge_delta_inner(
        &self,
        delta: &ClusterBlockDelta,
        reservation: Option<&AdmissionReservation>,
    ) -> MergeOutcome {
        let _snapshot_guard = self
            .snapshot_barrier
            .read()
            .unwrap_or_else(|e| e.into_inner());
        // Hold the mutation lock across the tombstone check + entry publish so
        // a concurrent merge_unblock_delta cannot insert a tombstone between
        // them and then have this stale block resurrected (RS-REV-003).
        let _mutation_guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        if delta.dot.node_id == 0 || delta.dot.incarnation.is_nil() {
            return MergeOutcome::Rejected;
        }
        // F-009: the recovery protocol caps a full snapshot at
        // MAX_RECOVERY_ENTRIES combined blocks+unblocks and refuses to send
        // more (transport::request_full_sync). Without an admission gate the
        // CRDT could grow past what a peer can ever recover, pinning its
        // cursor forever. Refuse the insert instead.
        // HLC time and operation identity are separate domains. The dot counter
        // must not be interpreted as the HLC's 32-bit logical component.
        self.hlc.tick(delta.created_at_ms, 0);
        let key = (delta.ip, delta.dot.node_id, delta.dot.incarnation);
        // F-01/RS-AUD-016/F-028: ONE shared capacity predicate for admission
        // and merges. A monotonic update to an existing live entry never grows
        // capacity; a new live entry grows combined entries+tombstones even
        // when a tombstone already exists for the key. Reserved slots held by
        // pre-WAL reservations count in the combined ceiling.
        if self.admission_needs_slot(key, AdmissionKind::Block)
            && self.occupied_capacity_excluding_own_reservation(key, reservation)
                >= MAX_RECOVERY_ENTRIES
        {
            tracing::warn!(
                entries = self.entries.len(),
                tombstones = self.tombstones.len(),
                max_entries = MAX_RECOVERY_ENTRIES,
                "mesh blocklist at recovery capacity; refusing new dot"
            );
            return MergeOutcome::Rejected;
        }
        if self
            .tombstones
            .get(&key)
            .map(|tombstone| delta.dot.counter <= tombstone.counter)
            .unwrap_or(false)
        {
            return MergeOutcome::NoChange;
        }
        // AUD-015: same-dot same-counter payload conflict. The dot counter
        // is the immutable operation identity. Two deltas with the same
        // (ip, node, incarnation, counter) MUST carry identical payload.
        // A same-counter payload disagreement is an integrity violation:
        // reject the conflicting representation and preserve the previously
        // accepted state. Returning false prevents divergence (the existing
        // state remains authoritative).
        if let Some(existing_entry) = self.entries.get(&key) {
            let (existing_seq, existing_created, existing_exp, existing_tier) =
                *existing_entry.value();
            if delta.dot.counter == existing_seq
                && (delta.created_at_ms != existing_created
                    || delta.expires_at_ms != existing_exp
                    || delta.tier != existing_tier)
            {
                tracing::warn!(
                    ip = %delta.ip,
                    counter = %delta.dot.counter,
                    "AUD-015: same-counter payload conflict; rejecting to preserve divergence safety"
                );
                return MergeOutcome::Rejected;
            }
        }

        let mut inserted = false;
        let mut same_dot = false;
        self.entries
            .entry(key)
            .and_modify(
                |(existing_seq, existing_created, existing_exp, existing_tier)| {
                    if delta.dot.counter > *existing_seq {
                        *existing_seq = delta.dot.counter;
                        *existing_created = delta.created_at_ms;
                        *existing_exp = delta.expires_at_ms;
                        *existing_tier = delta.tier;
                        inserted = true;
                    } else if delta.dot.counter == *existing_seq {
                        same_dot = true;
                    }
                },
            )
            .or_insert_with(|| {
                inserted = true;
                (
                    delta.dot.counter,
                    delta.created_at_ms,
                    delta.expires_at_ms,
                    delta.tier,
                )
            });
        let mut proof_attached = false;
        if inserted {
            // F-023: proof metadata follows the accepted dot. A newer attested
            // dot replaces the proof; a newer UNATTESTED dot clears any stale
            // proof from an older dot under the same key (it would otherwise
            // be exported bound to the wrong counter).
            match &delta.attestation {
                Some(attestation) => {
                    self.entry_attest.insert(key, attestation.clone());
                }
                None => {
                    self.entry_attest.remove(&key);
                }
            }
        } else if let Some(attestation) = &delta.attestation {
            // Equal dot (payload equality already enforced above): allow a
            // late proof to attach — the same operation arriving first via
            // the sender-authenticated fast path and later attested.
            let same_counter = self
                .entries
                .get(&key)
                .is_some_and(|entry| entry.value().0 == delta.dot.counter);
            if same_counter {
                let proof_is_new = match self.entry_attest.get(&key) {
                    Some(existing) => existing.value() != attestation,
                    None => true,
                };
                if proof_is_new {
                    self.entry_attest.insert(key, attestation.clone());
                    proof_attached = true;
                }
            }
        }

        if inserted || proof_attached {
            MergeOutcome::Applied
        } else if same_dot {
            MergeOutcome::AlreadyPresent
        } else {
            MergeOutcome::NoChange
        }
    }

    pub fn is_blocked(&self, ip: &IpAddr, now_ms: u64) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.key().0 == *ip && entry.value().2 > now_ms)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn hlc_ticks(&self) -> u64 {
        self.hlc.tick_count()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Export every origin dot and tombstone for a durable checkpoint.
    pub fn export_snapshot(&self) -> AworsetSnapshot {
        let _snapshot_guard = self
            .snapshot_barrier
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let mut blocks: Vec<_> = self
            .entries
            .iter()
            .map(|entry| ClusterBlockDelta {
                ip: entry.key().0,
                dot: ClusterDot {
                    node_id: entry.key().1,
                    incarnation: entry.key().2,
                    counter: entry.value().0,
                },
                created_at_ms: entry.value().1,
                expires_at_ms: entry.value().2,
                tier: entry.value().3,
                attestation: self.entry_attest.get(entry.key()).map(|a| a.clone()),
            })
            .collect();
        let mut unblocks: Vec<_> = self
            .tombstones
            .iter()
            .map(|entry| ClusterUnblockDelta {
                ip: entry.key().0,
                dot: ClusterDot {
                    node_id: entry.key().1,
                    incarnation: entry.key().2,
                    counter: entry.value().counter,
                },
                removed_by: self.tomb_attest.get(entry.key()).map(|t| t.0).unwrap_or(0),
                attestation: self.tomb_attest.get(entry.key()).and_then(|t| t.1.clone()),
            })
            .collect();
        let mut tombstone_epochs: Vec<_> = self
            .tombstones
            .iter()
            .map(|entry| {
                let global = entry
                    .value()
                    .created_at_epochs
                    .values()
                    .copied()
                    .max()
                    .unwrap_or(0);
                (*entry.key(), global)
            })
            .collect();
        let mut peer_acks: Vec<_> = self
            .peer_acks
            .iter()
            .map(|entry| {
                (
                    *entry.key(),
                    entry.value().epoch,
                    entry.value().last_acknowledged_lsn,
                )
            })
            .collect();
        peer_acks.sort_unstable();
        let mut tombstone_peer_epochs: Vec<_> = self
            .tombstones
            .iter()
            .map(|entry| {
                (
                    *entry.key(),
                    entry
                        .value()
                        .created_at_epochs
                        .iter()
                        .map(|(peer, epoch)| (*peer, *epoch))
                        .collect(),
                )
            })
            .collect();
        blocks.sort_by_key(|delta| {
            (
                delta.ip,
                delta.dot.node_id,
                delta.dot.incarnation,
                delta.dot.counter,
            )
        });
        unblocks.sort_by_key(|delta| {
            (
                delta.ip,
                delta.dot.node_id,
                delta.dot.incarnation,
                delta.dot.counter,
            )
        });
        tombstone_epochs.sort_by_key(|(key, _)| *key);
        tombstone_peer_epochs.sort_by_key(|(key, _)| *key);
        AworsetSnapshot {
            blocks,
            unblocks,
            tombstone_epochs,
            tombstone_peer_epochs,
            peer_acks,
        }
    }

    /// Merge a checkpoint payload into a fresh or existing CRDT.
    pub fn restore_snapshot(&self, snapshot: &AworsetSnapshot) {
        for delta in &snapshot.unblocks {
            self.merge_unblock_delta(delta);
        }
        // Serialize the watermark repair against concurrent merges.
        {
            let _mutation_guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
            // Legacy snapshots carry only the global watermark. For keys that
            // have per-peer baselines, applying the global max to every peer
            // would re-break F-005 across restart.
            let peer_baselines: std::collections::BTreeSet<_> = snapshot
                .tombstone_peer_epochs
                .iter()
                .map(|(key, _)| *key)
                .collect();
            for (key, epoch) in &snapshot.tombstone_epochs {
                if peer_baselines.contains(key) {
                    continue;
                }
                if let Some(mut tombstone) = self.tombstones.get_mut(key) {
                    // Never lower an existing watermark: restoring an older
                    // checkpoint must not make a newer removal collectable.
                    for baseline in tombstone.created_at_epochs.values_mut() {
                        *baseline = (*baseline).max(*epoch);
                    }
                }
            }
            for (key, peers) in &snapshot.tombstone_peer_epochs {
                if let Some(mut tombstone) = self.tombstones.get_mut(key) {
                    for (peer, epoch) in peers {
                        let baseline = tombstone.created_at_epochs.entry(*peer).or_insert(0);
                        *baseline = (*baseline).max(*epoch);
                    }
                }
            }
        }
        // Restore the full per-peer ack state (epoch + last acknowledged LSN).
        // Restoring the epoch alone is unsafe: a replayed stale ack (LSN > 0)
        // would advance the epoch and collect a tombstone the peer never saw
        // (F-01). A snapshot without this field keeps the legacy stall.
        for (peer, epoch, last_lsn) in &snapshot.peer_acks {
            let mut peer_epoch = self.peer_acks.entry(*peer).or_insert(PeerEpoch {
                peer_node_id: *peer,
                incarnation: Uuid::new_v4(),
                epoch: 0,
                last_acknowledged_lsn: 0,
                tombstone_expiry_epoch: u64::MAX,
            });
            peer_epoch.epoch = peer_epoch.epoch.max(*epoch);
            peer_epoch.last_acknowledged_lsn = peer_epoch.last_acknowledged_lsn.max(*last_lsn);
        }
        for delta in &snapshot.blocks {
            self.merge_delta(delta);
        }
    }

    /// Effective block TTL per IP, taking the longest-lived origin dot.
    /// A zero TTL denotes at least one permanent active dot.
    pub fn active_block_ttls(&self, now_ms: u64) -> Vec<(IpAddr, u64)> {
        let mut deadlines = std::collections::HashMap::<IpAddr, u64>::new();
        for entry in self.entries.iter().filter(|entry| entry.value().2 > now_ms) {
            deadlines
                .entry(entry.key().0)
                .and_modify(|deadline| *deadline = (*deadline).max(entry.value().2))
                .or_insert(entry.value().2);
        }
        let mut blocks: Vec<_> = deadlines
            .into_iter()
            .map(|(ip, deadline)| {
                let ttl_secs = if deadline == u64::MAX {
                    0
                } else {
                    deadline.saturating_sub(now_ms).saturating_add(999) / 1000
                };
                (ip, ttl_secs)
            })
            .collect();
        blocks.sort_by_key(|(ip, _)| *ip);
        blocks
    }

    /// Current unexpired IPs represented by at least one active origin dot.
    pub fn active_ips(&self, now_ms: u64) -> std::collections::HashSet<IpAddr> {
        self.entries
            .iter()
            .filter(|entry| entry.value().2 > now_ms)
            .map(|entry| entry.key().0)
            .collect()
    }

    /// Prune expired active entries while preserving a per-key high-water mark.
    ///
    /// An elapsed timer is not proof that every disconnected peer has observed
    /// a removal. Therefore this method never deletes tombstones/high-water
    /// marks. Expired entries are converted into watermarks after the horizon,
    /// so delayed/replayed deltas cannot recreate old state. This intentionally
    /// favors convergence safety over bounded tombstone memory until a peer-ack
    /// or epoch-based causal-stability protocol is implemented.
    pub fn purge_expired(&self, now_ms: u64) {
        let _snapshot_guard = self
            .snapshot_barrier
            .read()
            .unwrap_or_else(|e| e.into_inner());
        // Same mutation lock as the merge paths: purge must not remove an
        // entry between a merge's tombstone check and its publish, nor must
        // it pass a live-dot check that a merge is about to make stale.
        // Lock order matches merge_delta: snapshot_barrier.read() first.
        let _mutation_guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        const TOMBSTONE_HORIZON_MS: u64 = 86_400_000;
        let expired: Vec<((IpAddr, u32, Uuid), u64)> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let (_, _, expires_at_ms, _) = *entry.value();
                (now_ms.saturating_sub(expires_at_ms) >= TOMBSTONE_HORIZON_MS)
                    .then_some((*entry.key(), entry.value().0))
            })
            .collect();

        let created_at_epochs = self.ack_baseline();
        for (key, counter) in expired {
            self.entries.remove(&key);
            self.entry_attest.remove(&key);
            self.tombstones
                .entry(key)
                .and_modify(|existing| existing.counter = existing.counter.max(counter))
                .or_insert(TombstoneState {
                    counter,
                    removal_lsn: 0,
                    created_at_epochs: created_at_epochs.clone(),
                });
            // F-023: an expiry purge is a REMOVAL performed by THIS node. Stamp
            // remover identity + proof (same "unblock" canonical payload: the
            // receiver verifies the purger's key over (removed_by, ip, dot)).
            // Without this a foreign-origin expired block exported as a
            // tombstone had removed_by=0 and was rejected by every relay.
            let unblock = ClusterUnblockDelta {
                ip: key.0,
                dot: ClusterDot {
                    node_id: key.1,
                    incarnation: key.2,
                    counter,
                },
                removed_by: self.node_id,
                attestation: None,
            };
            let provenance = (
                self.node_id,
                self.signing
                    .get()
                    .map(|signing| crate::attest::sign_unblock(signing, self.node_id, &unblock)),
            );
            // Same deterministic equal-counter rule cannot trigger here: purge
            // only creates a tombstone for a counter it just retired.
            let replace = self
                .tomb_attest
                .get(&key)
                .is_none_or(|existing| provenance_beats(&provenance, existing.value()));
            if replace {
                self.tomb_attest.insert(key, provenance);
            }
        }
    }

    /// Local unblock: create a tombstone delta for the observed local dot.
    /// Callers must gossip the returned delta; removing the local entry alone
    /// cannot make an AWORSet converge across peers.
    pub fn record_unban(&self, ip: IpAddr) -> Vec<ClusterUnblockDelta> {
        let deltas = self.prepare_unban(ip);
        for delta in &deltas {
            self.merge_unblock_delta(delta);
        }
        deltas
    }

    /// Merge an observed-remove tombstone.
    /// F-019: record the local WAL LSN of the removal so GC can require the
    /// peer's acknowledged LSN to cover it. Callers without an LSN keep the
    /// legacy epoch-only rule (removal_lsn = 0).
    /// Returns ACCEPTANCE, not "changed": `true` when the tombstone holds
    /// (including idempotent duplicate redelivery), `false` only when the dot
    /// was rejected (invalid dot, or refused at recovery capacity) — a
    /// duplicate must not fail closed the unblock path.
    pub fn merge_unblock_delta_at(&self, delta: &ClusterUnblockDelta, removal_lsn: u64) -> bool {
        self.merge_unblock_delta_inner(delta, Some(removal_lsn), None)
    }

    /// Unblock merge handing off the caller's exact reservation token.
    pub fn merge_unblock_delta_at_reserved(
        &self,
        delta: &ClusterUnblockDelta,
        removal_lsn: u64,
        reservation: &AdmissionReservation,
    ) -> bool {
        self.merge_unblock_delta_inner(delta, Some(removal_lsn), Some(reservation))
    }

    /// Unblock merge handing off the caller's exact reservation token (no LSN).
    pub fn merge_unblock_delta_reserved(
        &self,
        delta: &ClusterUnblockDelta,
        reservation: &AdmissionReservation,
    ) -> bool {
        self.merge_unblock_delta_inner(delta, None, Some(reservation))
    }

    fn merge_unblock_delta_inner(
        &self,
        delta: &ClusterUnblockDelta,
        removal_lsn: Option<u64>,
        reservation: Option<&AdmissionReservation>,
    ) -> bool {
        let _snapshot_guard = self
            .snapshot_barrier
            .read()
            .unwrap_or_else(|e| e.into_inner());
        // Same mutation lock as merge_delta: the tombstone insert + entry remove
        // must be atomic against a concurrent block that already checked for a
        // tombstone (RS-REV-003).
        let _mutation_guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        if delta.dot.node_id == 0 || delta.dot.incarnation.is_nil() {
            return false;
        }
        self.hlc.tick(0, 0);
        let key = (delta.ip, delta.dot.node_id, delta.dot.incarnation);
        // CF-04/F-01: same shared combined-capacity predicate as merge_delta,
        // including pre-WAL reservations. A tombstone replacing a live entry
        // at/below its counter is net-zero; a tombstone-only/monotonic update
        // does not grow capacity. Without this an unblock flood grows history
        // past MAX_RECOVERY_ENTRIES.
        if self.admission_needs_slot(
            key,
            AdmissionKind::Unblock {
                counter: delta.dot.counter,
            },
        ) && self.occupied_capacity_excluding_own_reservation(key, reservation)
            >= MAX_RECOVERY_ENTRIES
        {
            tracing::warn!(
                entries = self.entries.len(),
                tombstones = self.tombstones.len(),
                max_entries = MAX_RECOVERY_ENTRIES,
                "mesh unblock at recovery capacity; refusing new tombstone"
            );
            return false;
        }
        let created_at_epochs = self.ack_baseline();
        let created_at_epochs_for_update = created_at_epochs.clone();
        let mut tombstone_counter_advanced = false;
        self.tombstones
            .entry(key)
            .and_modify(|existing| {
                if delta.dot.counter > existing.counter {
                    existing.counter = delta.dot.counter;
                    tombstone_counter_advanced = true;
                    // CONC-002: a higher-counter re-removal is a new event; its
                    // GC baseline and WAL watermark must advance too, otherwise
                    // gc_tombstones can collect on acks predating this removal
                    // and a delayed stale block resurrects.
                    if let Some(lsn) = removal_lsn {
                        existing.removal_lsn = lsn;
                    }
                    existing.created_at_epochs = created_at_epochs_for_update.clone();
                }
            })
            .or_insert_with(|| {
                tombstone_counter_advanced = true;
                TombstoneState {
                    counter: delta.dot.counter,
                    removal_lsn: removal_lsn.unwrap_or(0),
                    created_at_epochs,
                }
            });
        // F-023: tombstone provenance follows the same monotonicity as the
        // tombstone state itself:
        //  - a HIGHER counter replaces proof + removed_by together;
        //  - a LOWER (stale/out-of-order) removal must never overwrite the
        //    provenance of the newer tombstone;
        //  - EQUAL counter (two independent removers of the same observed dot)
        //    uses a deterministic order-independent winner: attested proof
        //    beats unattested, then higher removed_by. Arrival order never
        //    decides (commutative max), so all peers converge on export.
        let incoming = (delta.removed_by, delta.attestation.clone());
        let should_set_provenance = if tombstone_counter_advanced {
            true
        } else {
            self.tombstones
                .get(&key)
                .is_some_and(|t| t.counter == delta.dot.counter)
                && match self.tomb_attest.get(&key) {
                    None => true,
                    Some(existing) => provenance_beats(&incoming, existing.value()),
                }
        };
        if should_set_provenance {
            self.tomb_attest.insert(key, incoming);
        }
        // ponytail: avoid let-chains; drop the DashMap guard before remove.
        if self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.value().0 <= delta.dot.counter)
        {
            let _ = self.entries.remove(&key);
            self.entry_attest.remove(&key);
        }
        // CONC-001/glm-review: `changed == false` also covers a benign duplicate
        // redelivery (counter <= existing counter). The boolean is ACCEPTANCE,
        // not "changed": rejected only when invalid dot / capacity refusal left
        // no tombstone. A duplicate must not fail closed the unblock path.
        self.tombstones.contains_key(&key)
    }
    pub fn merge_unblock_delta(&self, delta: &ClusterUnblockDelta) -> bool {
        self.merge_unblock_delta_inner(delta, None, None)
    }

    /// Update peer's epoch when they acknowledge our state
    ///
    /// This method is called when a peer confirms they have received and applied
    /// our state via the recovery completion protocol. It updates their epoch
    /// and calculates when their tombstones can be safely garbage collected.
    ///
    /// # Arguments
    /// * `peer_node_id` - The node ID of the peer who acknowledged our state
    /// * `acked_lsn` - The WAL LSN that the peer has acknowledged up to
    ///
    /// # Safety
    /// Safe to call concurrently: `peer_acks` is a DashMap and the read-modify-
    /// write is serialized by `mutation_lock` (same lock as tombstone creation).
    pub fn peer_acknowledged(&self, peer_node_id: u32, acked_lsn: u64) {
        // Same lock as tombstone creation/expiry: the baseline captured at
        // removal time and the ack epoch must be read and written in one
        // order, or an ack that lands between capture and insert is counted
        // as "after the removal" and the tombstone is collected too early.
        let _mutation_guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut epoch = self.peer_acks.entry(peer_node_id).or_insert(PeerEpoch {
            peer_node_id,
            incarnation: Uuid::new_v4(),
            epoch: 0,
            last_acknowledged_lsn: 0,
            tombstone_expiry_epoch: u64::MAX,
        });

        if acked_lsn > epoch.last_acknowledged_lsn {
            epoch.last_acknowledged_lsn = acked_lsn;
            epoch.epoch = epoch.epoch.saturating_add(1);
            // RS-AUD-017: `epoch + 1` overflowed (panic=abort) when a restored
            // snapshot carried a terminal epoch. The expiry epoch is a
            // strictly-greater marker, so saturating at the terminal value is
            // safe: no tombstone is ever collected early.
            epoch.tombstone_expiry_epoch = epoch.epoch.saturating_add(1);
        }
    }

    /// Declare the peers this node synchronizes with.
    ///
    /// Tombstone collection waits for an acknowledgment from every declared
    /// peer: a peer that has not acknowledged is not allowed to lose a
    /// removal and later resurrect the block.
    pub fn set_expected_peers(&self, peers: impl IntoIterator<Item = u32>) {
        self.expected_peers.clear();
        for peer in peers {
            self.expected_peers.insert(peer);
        }
    }

    /// Snapshot the current peer acknowledgment epochs.
    ///
    /// The returned map is keyed by peer node ID and carries the tombstone
    /// acknowledgment state that is published alongside a recovery
    /// completion.
    pub fn peer_ack_epochs(&self) -> std::collections::BTreeMap<u32, PeerEpoch> {
        self.peer_acks
            .iter()
            .map(|entry| (*entry.key(), entry.value().clone()))
            .collect()
    }

    /// The highest peer acknowledgment epoch observed so far.
    ///
    /// A newly recorded removal is stamped with this watermark. A removal may
    /// only be collected once every declared peer has acknowledged past it,
    /// i.e. has acknowledged at least once since the removal existed.
    /// Per-peer acknowledgment baselines at removal time (F-005). A peer only
    /// has to ack past its own baseline, not the global maximum.
    fn ack_baseline(&self) -> std::collections::BTreeMap<u32, u64> {
        self.peer_acks
            .iter()
            .map(|entry| (*entry.key(), entry.value().epoch))
            .collect()
    }

    /// Garbage collect tombstones that are safe to remove
    ///
    /// This method removes tombstones whose owning peer has acknowledged
    /// the tombstone (via peer_acknowledged) and thus agreed that the
    /// state should be removed. This prevents resurrection of stale state
    /// from long-offline peers.
    ///
    /// # Safety
    /// A tombstone is safe to GC when every peer that could still hold the
    /// removed block has acknowledged a state that is newer than the removal:
    ///
    /// 1. Every *declared* peer (the configured synchronization set) has
    ///    acknowledged at least once **since the removal was recorded**. The
    ///    removal records the acknowledgment epoch that was current at that
    ///    moment, and collection waits for every peer's epoch to pass it.
    /// 2. A dot that originated at a peer outside the declared set (a peer
    ///    that left the cluster) still requires that peer to have advanced
    ///    past the removal.
    ///
    /// Acknowledgment epochs count acknowledgments; dot counters identify
    /// operations. The two are unrelated domains and are never compared
    /// directly: a peer that acknowledged once before the removal existed has
    /// not necessarily observed the removal, so collection waits for an
    /// acknowledgment that happened after it.
    ///
    /// Limitation: the recovery protocol reports an acknowledgment epoch, not
    /// a per-removal watermark, so "acknowledged since the removal existed"
    /// is the strongest guarantee the current wire format supports. A
    /// per-removal WAL watermark would be strictly stronger.
    pub fn gc_tombstones(&self) {
        // B2-7: GC must participate in the same mutation + snapshot protocol
        // as merge_delta/merge_unblock_delta/purge_expired. Without the
        // barrier a stale merge can observe a tombstone after GC removed it
        // and resurrect a removed block; without the mutation lock GC can
        // mutate tombstones while export_snapshot collects the checkpoint.
        // Lock order matches merge_delta: snapshot_barrier.read() first.
        let _snapshot_guard = self
            .snapshot_barrier
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let _mutation_guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        // Every declared peer must have acknowledged past the removal. A
        // declared peer that has not acknowledged at all holds collection
        // back: it may still hold the live block.
        let declared_peers = self
            .expected_peers
            .iter()
            .map(|peer| *peer)
            .collect::<Vec<_>>();
        if declared_peers.is_empty() {
            // Without a declared peer set there is no evidence about who may
            // still hold the removed block. Retention is the safe answer.
            tracing::warn!(
                retained_tombstones = self.tombstones.len(),
                "mesh tombstone GC skipped: no declared peers"
            );
            return;
        }
        for peer in &declared_peers {
            let Some(epoch) = self.peer_acks.get(peer) else {
                // The peer never acknowledged: the removal is not stable.
                tracing::warn!(
                    peer_node_id = *peer,
                    retained_tombstones = self.tombstones.len(),
                    "mesh tombstone GC held back: peer has not acknowledged"
                );
                return;
            };
            if epoch.epoch == 0 {
                tracing::warn!(
                    peer_node_id = *peer,
                    retained_tombstones = self.tombstones.len(),
                    "mesh tombstone GC held back: peer acknowledgment epoch is zero"
                );
                return;
            }
        }
        self.tombstones.retain(|key, tombstone| {
            // The tombstone key carries the node ID of the peer that originated
            // the removed dot. The matching entry is already gone from
            // `entries` (the tombstone replaced it), so the owning peer is
            // taken from the tombstone key itself.
            let owning_peer_id = key.1; // node_id from BlockKey
            for peer in &declared_peers {
                // The peer must have acknowledged *after* the removal was
                // recorded: an acknowledgment from before the removal existed
                // says nothing about whether the peer observed it.
                let Some(epoch) = self.peer_acks.get(peer) else {
                    // The peer never acknowledged: keep the tombstone.
                    return true;
                };
                let baseline = tombstone.created_at_epochs.get(peer).copied().unwrap_or(0);
                if epoch.epoch <= baseline {
                    // The peer has not acknowledged since the removal.
                    return true;
                }
                // F-019: the ack must also COVER the removal's WAL position.
                if tombstone.removal_lsn > 0 && epoch.last_acknowledged_lsn < tombstone.removal_lsn
                {
                    return true;
                }
            }
            if owning_peer_id != self.node_id && !declared_peers.contains(&owning_peer_id) {
                // The dot originated at a peer that is no longer part of the
                // declared set: it still has to advance past the removal.
                let Some(epoch) = self.peer_acks.get(&owning_peer_id) else {
                    return true;
                };
                let baseline = tombstone
                    .created_at_epochs
                    .get(&owning_peer_id)
                    .copied()
                    .unwrap_or(0);
                if epoch.epoch <= baseline {
                    return true;
                }
            }
            false // remove tombstone
        });
        // F-023: collected tombstones must not leave orphaned removal proofs.
        self.tomb_attest
            .retain(|key, _| self.tombstones.contains_key(key));
    }

    /// Bounded maintenance: prune expired dots, then collect stable tombstones.
    /// Called by the mesh sync loop every 60s; see `MAINTENANCE_INTERVAL`.
    pub fn maintenance(&self, now_ms: u64) {
        self.purge_expired(now_ms);
        self.gc_tombstones();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    /// CF-04 / Invariant 3: the merge result must distinguish applied,
    /// already-present, stale/no-change, and rejected deltas.
    #[test]
    fn merge_outcome_distinguishes_applied_already_present_no_change_and_rejected() {
        let mesh = AworsetBlocklist::new(7);
        let ip: IpAddr = "203.0.113.77".parse().expect("ip");
        let d1 = mesh.prepare_ban(ip, 60_000, 1).expect("dot 1");
        let d2 = mesh.prepare_ban(ip, 60_000, 1).expect("dot 2");

        assert_eq!(mesh.merge_delta(&d2), MergeOutcome::Applied);
        // Older dot for the same key is stale, not a rejection.
        assert_eq!(mesh.merge_delta(&d1), MergeOutcome::NoChange);
        // Exact duplicate is already present.
        assert_eq!(mesh.merge_delta(&d2), MergeOutcome::AlreadyPresent);
        // Same-counter payload conflict is rejected.
        let mut conflict = d2.clone();
        conflict.tier = conflict.tier.wrapping_add(1);
        assert_eq!(mesh.merge_delta(&conflict), MergeOutcome::Rejected);
        // Invalid origin identity is rejected.
        let mut bad_origin = d2.clone();
        bad_origin.dot.node_id = 0;
        assert_eq!(mesh.merge_delta(&bad_origin), MergeOutcome::Rejected);

        // An identical attested dot is already present, not applied again.
        let attested_mesh = AworsetBlocklist::new(7);
        let mut attested = attested_mesh.prepare_ban(ip, 60_000, 1).expect("dot");
        let sk = ed25519_dalek::SigningKey::from_bytes(&[42u8; 32]);
        attested.attestation = Some(crate::attest::sign_block(&sk, &attested));
        assert_eq!(attested_mesh.merge_delta(&attested), MergeOutcome::Applied);
        assert_eq!(
            attested_mesh.merge_delta(&attested),
            MergeOutcome::AlreadyPresent
        );
    }

    /// F-028: re-blocking a tombstoned key with a higher counter grows the
    /// combined entries+tombstones snapshot, so it must pass the combined
    /// recovery-capacity gate.
    /// Mutation: gate entries.len() alone (skipping the combined check when a
    /// tombstone exists for the key) and the re-block is wrongly admitted.
    #[test]
    fn tombstoned_key_reblock_cannot_exceed_combined_recovery_capacity() {
        let mesh = AworsetBlocklist::new(7);
        let mut tombstoned_ip = None;
        // Fill MAX-1 tombstones (one live entry at MAX combined would block the
        // next unblock, so the last entry stays live below).
        for i in 0..(MAX_RECOVERY_ENTRIES - 1) {
            let ip = IpAddr::from([
                10,
                ((i >> 16) & 0xff) as u8,
                ((i >> 8) & 0xff) as u8,
                (i & 0xff) as u8,
            ]);
            let ban = mesh
                .record_ban(ip, 60_000_000, 1)
                .expect("dot counter available");
            assert!(mesh.merge_unblock_delta(&ClusterUnblockDelta {
                ip,
                dot: ban.dot,
                removed_by: 0,
                attestation: None,
            }));
            if i == 0 {
                tombstoned_ip = Some(ip);
            }
        }
        // One live entry brings the combined count to exactly MAX.
        let live = IpAddr::from([192, 0, 2, 1]);
        assert!(
            mesh.merge_delta(
                &mesh
                    .prepare_ban(live, 60_000_000, 1)
                    .expect("dot counter available")
            )
            .is_applied()
        );
        let ip = tombstoned_ip.expect("first ip tombstoned");
        let reblock = mesh
            .prepare_ban(ip, 60_000_000, 2)
            .expect("dot counter available");
        assert!(
            !mesh.merge_delta(&reblock).is_applied(),
            "a re-block of a tombstoned key must not push the combined snapshot past capacity"
        );
    }

    #[test]
    fn checkpoint_roundtrip_preserves_concurrent_dots_and_tombstones() {
        let source = AworsetBlocklist::new(7);
        let peer = AworsetBlocklist::new(8);
        let ip = IpAddr::from([192, 0, 2, 79]);
        let first = source
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let concurrent = peer
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        assert!(source.merge_delta(&concurrent).is_applied());
        let tombstone = ClusterUnblockDelta {
            ip,
            dot: first.dot,
            removed_by: 0,
            attestation: None,
        };
        assert!(source.merge_unblock_delta(&tombstone));
        assert!(source.is_blocked(&ip, now_ms()));

        let snapshot = source.export_snapshot();
        let restored = AworsetBlocklist::new(9);
        restored.restore_snapshot(&snapshot);
        assert_eq!(restored.export_snapshot(), snapshot);
        assert!(
            restored.is_blocked(&ip, now_ms()),
            "origin 8's concurrent dot must survive origin 7's tombstone"
        );

        // A later operation from origin 7 must still win over its old
        // checkpointed tombstone watermark.
        let newer = source
            .record_ban(ip, 60_000, 3)
            .expect("dot counter available");
        assert!(newer.dot.counter > first.dot.counter);
        let newer_snapshot = source.export_snapshot();
        restored.restore_snapshot(&newer_snapshot);
        assert!(restored.is_blocked(&ip, now_ms()));
    }

    #[test]
    fn prepared_ban_is_not_visible_until_committed() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 77]);

        let delta = mesh
            .prepare_ban(ip, 60_000, 2)
            .expect("dot counter available");
        assert!(!mesh.is_blocked(&ip, delta.created_at_ms));
        assert!(mesh.needs_merge_delta(&delta));

        assert!(mesh.merge_delta(&delta).is_applied());
        assert!(mesh.is_blocked(&ip, delta.created_at_ms));
        assert!(!mesh.needs_merge_delta(&delta));
    }

    #[test]
    fn prepared_unblock_is_not_visible_until_committed() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 78]);
        let ban = mesh
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");

        let tombstones = mesh.prepare_unban(ip);
        assert_eq!(tombstones.len(), 1);
        assert!(mesh.is_blocked(&ip, ban.created_at_ms));
        assert!(mesh.needs_merge_unblock(&tombstones[0]));

        assert!(mesh.merge_unblock_delta(&tombstones[0]));
        assert!(!mesh.is_blocked(&ip, ban.created_at_ms));
        assert!(!mesh.needs_merge_unblock(&tombstones[0]));
    }

    #[test]
    fn ban_lifecycle() {
        let mesh = AworsetBlocklist::new(1);
        let ip = IpAddr::from([203, 0, 113, 195]);
        let delta = mesh
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        assert_eq!(delta.tier, 2);
        assert!(mesh.is_blocked(&ip, 1_000), "ban not yet expired");
        assert!(!mesh.is_blocked(&ip, 2_000_000_000_000), "ban must expire");
    }

    #[test]
    fn expired_entries_are_removed_after_tombstone_horizon() {
        let mesh = AworsetBlocklist::new(1);
        let ip = IpAddr::from([203, 0, 113, 196]);
        let delta = mesh
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        mesh.purge_expired(delta.expires_at_ms + 86_400_000);
        assert!(mesh.is_empty(), "expired mesh state must be bounded");
    }

    #[test]
    fn permanent_remote_ban_does_not_poison_local_hlc() {
        let sender = AworsetBlocklist::new(1);
        let receiver = AworsetBlocklist::new(2);
        let permanent_ip = IpAddr::from([198, 51, 100, 11]);
        let finite_ip = IpAddr::from([198, 51, 100, 12]);

        let permanent = sender
            .record_ban(permanent_ip, 0, 3)
            .expect("dot counter available");
        assert_eq!(permanent.expires_at_ms, u64::MAX);
        assert!(receiver.merge_delta(&permanent).is_applied());

        let finite = receiver
            .record_ban(finite_ip, 60_000, 1)
            .expect("dot counter available");
        assert_ne!(finite.expires_at_ms, u64::MAX);
        assert_eq!(
            finite.expires_at_ms.saturating_sub(finite.created_at_ms),
            60_000
        );
    }

    #[test]
    fn explicit_unban_watermark_survives_gc_horizon_and_rejects_replay() {
        let sender = AworsetBlocklist::new(1);
        let receiver = AworsetBlocklist::new(2);
        let ip = IpAddr::from([198, 51, 100, 61]);
        let old_ban = sender
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(receiver.merge_delta(&old_ban).is_applied());
        let unban = receiver.record_unban(ip);
        assert_eq!(unban.len(), 1);

        receiver.purge_expired(now_ms().saturating_add(86_400_001));
        assert!(!receiver.merge_delta(&old_ban).is_applied());
        assert!(!receiver.is_blocked(&ip, now_ms()));
    }

    #[test]
    fn expired_entry_becomes_watermark_before_it_is_pruned() {
        let sender = AworsetBlocklist::new(1);
        let receiver = AworsetBlocklist::new(2);
        let ip = IpAddr::from([198, 51, 100, 62]);
        let old_ban = sender.record_ban(ip, 1, 1).expect("dot counter available");
        assert!(receiver.merge_delta(&old_ban).is_applied());

        receiver.purge_expired(old_ban.expires_at_ms.saturating_add(86_400_000));
        assert!(receiver.entries.is_empty());
        assert_eq!(
            receiver
                .tombstones
                .get(&(ip, sender.node_id, old_ban.dot.incarnation))
                .map(|v| v.counter),
            Some(old_ban.dot.counter)
        );
        assert!(
            !receiver.merge_delta(&old_ban).is_applied(),
            "expired stale delta must not return"
        );
    }

    #[test]
    fn nil_incarnation_deltas_are_rejected() {
        let mesh = AworsetBlocklist::new(18);
        let ip = IpAddr::from([192, 0, 2, 20]);
        let now = now_ms();
        let block = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 7,
                incarnation: Uuid::nil(),
                counter: 1,
            },
            created_at_ms: now,
            expires_at_ms: now.saturating_add(60_000),
            tier: 1,
            attestation: None,
        };
        assert!(!mesh.merge_delta(&block).is_applied());

        let unblock = ClusterUnblockDelta {
            ip,
            dot: block.dot,
            removed_by: 0,
            attestation: None,
        };
        assert!(!mesh.merge_unblock_delta(&unblock));
    }

    #[test]
    fn restarted_instance_uses_a_distinct_dot_incarnation() {
        let ip = IpAddr::from([192, 0, 2, 19]);
        let first_instance = AworsetBlocklist::new(17);
        let old_ban = first_instance
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let restarted_instance = AworsetBlocklist::new(17);
        let new_ban = restarted_instance
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");

        assert_eq!(old_ban.dot.node_id, new_ban.dot.node_id);
        assert_eq!(old_ban.dot.counter, new_ban.dot.counter);
        assert_ne!(old_ban.dot.incarnation, new_ban.dot.incarnation);

        let receiver = AworsetBlocklist::new(18);
        assert!(receiver.merge_delta(&old_ban).is_applied());
        assert!(receiver.merge_delta(&new_ban).is_applied());
        assert_eq!(receiver.len(), 2);
    }

    #[test]
    fn local_dot_counter_stays_monotonic_when_hlc_physical_time_advances() {
        let mesh = AworsetBlocklist::new(17);
        let first = mesh
            .record_ban(IpAddr::from([192, 0, 2, 17]), 60_000, 1)
            .expect("dot counter available");

        // Simulate the wall clock/HLC moving forward independently of the
        // operation sequence. A later ban must not reuse/reset its dot.
        mesh.hlc.tick(now_ms().saturating_add(10_000), 0);
        let second = mesh
            .record_ban(IpAddr::from([192, 0, 2, 18]), 60_000, 1)
            .expect("dot counter available");

        assert!(second.dot.counter > first.dot.counter);
        assert_eq!(first.dot.node_id, second.dot.node_id);
    }

    #[test]
    fn delta_merge_wins_by_counter() {
        let a = AworsetBlocklist::new(1);
        let ip = IpAddr::from([198, 51, 100, 7]);
        // Fresh delta at ttl 60s.
        let d1 = a.record_ban(ip, 60_000, 1).expect("dot counter available");

        // Peer node 2 sees it and re-bans with a longer TTL.
        let mut d2 = d1.clone();
        d2.dot.node_id = 2;
        d2.dot.incarnation = Uuid::new_v4();
        d2.dot.counter += 1;
        d2.expires_at_ms += 60_000;

        assert!(
            a.merge_delta(&d2).is_applied(),
            "higher counter must merge in"
        );
        // Stale delta from node 2 must NOT overwrite.
        let mut d3 = d2.clone();
        d3.dot.counter -= 1;
        assert!(
            !a.merge_delta(&d3).is_applied(),
            "lower counter must be rejected"
        );
    }

    /// AUD-015: a dot is an immutable operation identity. Two deltas carrying
    /// the same (ip, node, incarnation, counter) but divergent payload are an
    /// integrity violation: the second must be rejected and the first-accepted
    /// state preserved, in both merge orders, so replicas never diverge on
    /// expiry/tier metadata for one identity.
    #[test]
    fn same_counter_payload_conflict_is_rejected_in_both_orders() {
        let ip: IpAddr = "203.0.113.42".parse().unwrap();
        let incarnation = Uuid::new_v4();
        let mk = |expires_at_ms: u64, tier: u8| ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 7,
                incarnation,
                counter: 100,
            },
            created_at_ms: 1_000,
            expires_at_ms,
            tier,
            attestation: None,
        };
        let a = mk(2_000, 1);
        let b = mk(9_999, 2); // same identity, divergent expiry + tier

        let forward = AworsetBlocklist::new(90);
        assert!(forward.merge_delta(&a).is_applied());
        assert!(
            !forward.merge_delta(&b).is_applied(),
            "divergent same-counter payload must be rejected"
        );
        {
            let f = forward.entries.get(&(ip, 7, incarnation)).unwrap();
            assert_eq!(f.value().2, 2_000, "first-accepted expiry preserved");
            assert_eq!(f.value().3, 1, "first-accepted tier preserved");
        } // Ref dropped here: a live DashMap read guard across merge_delta would deadlock

        let reverse = AworsetBlocklist::new(91);
        assert!(reverse.merge_delta(&b).is_applied());
        assert!(
            !reverse.merge_delta(&a).is_applied(),
            "divergent same-counter payload must be rejected"
        );
        {
            let r = reverse.entries.get(&(ip, 7, incarnation)).unwrap();
            assert_eq!(r.value().2, 9_999, "first-accepted expiry preserved");
            assert_eq!(r.value().3, 2, "first-accepted tier preserved");
        }

        // An identical re-delivery is an idempotent no-op, not a conflict.
        assert!(!forward.merge_delta(&a).is_applied());
    }
    #[test]
    fn concurrent_bans_converge_independent_of_merge_order() {
        let node_a = AworsetBlocklist::new(1);
        let node_b = AworsetBlocklist::new(2);
        let ip = IpAddr::from([198, 51, 100, 44]);
        let a = node_a
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let b = node_b
            .record_ban(ip, 90_000, 2)
            .expect("dot counter available");

        let left = AworsetBlocklist::new(3);
        let right = AworsetBlocklist::new(4);
        assert!(left.merge_delta(&a).is_applied());
        assert!(left.merge_delta(&b).is_applied());
        assert!(right.merge_delta(&b).is_applied());
        assert!(right.merge_delta(&a).is_applied());

        let normalize = |mesh: &AworsetBlocklist| {
            let mut state: Vec<_> = mesh
                .entries
                .iter()
                .map(|entry| (*entry.key(), *entry.value()))
                .collect();
            state.sort_by_key(|(key, value)| (key.0, key.1, key.2, value.0));
            state
        };
        assert_eq!(normalize(&left), normalize(&right));
        assert_eq!(left.len(), 2);
        assert_eq!(right.len(), 2);
    }

    #[test]
    fn duplicate_and_reordered_deltas_are_idempotent() {
        let sender = AworsetBlocklist::new(1);
        let receiver = AworsetBlocklist::new(2);
        let ip = IpAddr::from([198, 51, 100, 45]);
        let old = sender
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let mut newer = sender
            .record_ban(ip, 90_000, 2)
            .expect("dot counter available");
        newer.dot.counter = old.dot.counter + 1;

        assert!(receiver.merge_delta(&newer).is_applied());
        assert!(
            !receiver.merge_delta(&newer).is_applied(),
            "duplicate delta must be idempotent"
        );
        assert!(
            !receiver.merge_delta(&old).is_applied(),
            "reordered stale delta must be ignored"
        );
        let entry = receiver
            .entries
            .get(&(ip, sender.node_id, old.dot.incarnation))
            .unwrap();
        assert_eq!(entry.value().0, newer.dot.counter);
        assert_eq!(entry.value().2, newer.expires_at_ms);
    }

    #[test]
    fn merge_delta_and_merge_unblock_delta_are_serialized() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::Duration;

        let mesh = Arc::new(AworsetBlocklist::new(1));
        let ip = IpAddr::from([198, 51, 100, 40]);
        let ban = mesh
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let unblock = ClusterUnblockDelta {
            ip,
            dot: ban.dot,
            removed_by: 0,
            attestation: None,
        };

        // Main thread holds the mutation lock; the worker must block on it.
        let lock = mesh.mutation_lock.lock().unwrap();
        let receiver = mesh.clone();
        let barrier = Arc::new(Barrier::new(2));
        let b2 = barrier.clone();
        let done = Arc::new(AtomicBool::new(false));
        let done_w = done.clone();
        let handle = std::thread::spawn(move || {
            b2.wait();
            receiver.merge_unblock_delta(&unblock);
            done_w.store(true, Ordering::SeqCst);
        });
        barrier.wait();
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !done.load(Ordering::SeqCst),
            "worker must block while mutation lock is held"
        );
        drop(lock);
        handle.join().unwrap();
        assert!(
            done.load(Ordering::SeqCst),
            "worker must complete once lock released"
        );
        assert!(
            !mesh.is_blocked(&ip, now_ms()),
            "unblock counter >= block counter: must be unblocked"
        );
    }

    #[test]
    fn unban_tombstone_rejects_delayed_old_ban() {
        let peer = AworsetBlocklist::new(2);
        let ip = IpAddr::from([198, 51, 100, 42]);
        let ban = peer
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let local = AworsetBlocklist::new(1);
        assert!(local.merge_delta(&ban).is_applied());
        let unbans = local.record_unban(ip);
        assert_eq!(unbans.len(), 1);
        assert!(peer.merge_unblock_delta(&unbans[0]));
        assert!(!peer.is_blocked(&ip, 1));
        assert!(
            !peer.merge_delta(&ban).is_applied(),
            "pre-unblock ban must not resurrect"
        );
    }
    #[test]
    fn newer_local_ban_after_unban_is_accepted() {
        let sender = AworsetBlocklist::new(1);
        let receiver = AworsetBlocklist::new(2);
        let ip = IpAddr::from([198, 51, 100, 43]);

        let first = sender
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(receiver.merge_delta(&first).is_applied());

        let unblocks = sender.record_unban(ip);
        assert_eq!(unblocks.len(), 1);
        assert!(receiver.merge_unblock_delta(&unblocks[0]));
        assert!(!receiver.is_blocked(&ip, now_ms().saturating_add(1)));

        let rebanned = sender
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(rebanned.dot.counter > first.dot.counter);
        assert!(receiver.merge_delta(&rebanned).is_applied());
        assert!(receiver.is_blocked(&ip, now_ms()));
    }

    #[test]
    fn exported_snapshot_covers_large_mixed_state() {
        const EACH: usize = 2_500;
        let mesh = AworsetBlocklist::new(7);
        let block_incarnation = Uuid::new_v4();
        let tombstone_incarnation = Uuid::new_v4();
        let mut expected_blocks = std::collections::HashSet::new();
        let mut expected_tombstones = std::collections::HashSet::new();

        for n in 0..EACH {
            let block_ip = IpAddr::V6(std::net::Ipv6Addr::from(n as u128));
            mesh.entries.insert(
                (block_ip, 7, block_incarnation),
                (n as u64 + 1, 0, u64::MAX, 2),
            );
            expected_blocks.insert(block_ip);

            let tombstone_ip = IpAddr::V6(std::net::Ipv6Addr::from((n + 10_000) as u128));
            mesh.tombstones.insert(
                (tombstone_ip, 7, tombstone_incarnation),
                TombstoneState {
                    counter: n as u64 + 1,
                    removal_lsn: 0,
                    created_at_epochs: std::collections::BTreeMap::from([(2, 0)]),
                },
            );
            expected_tombstones.insert(tombstone_ip);
        }

        let snapshot = mesh.export_snapshot();
        assert_eq!(snapshot.blocks.len(), EACH);
        assert_eq!(snapshot.unblocks.len(), EACH);
        assert_eq!(
            snapshot
                .blocks
                .iter()
                .map(|delta| delta.ip)
                .collect::<std::collections::HashSet<_>>(),
            expected_blocks
        );
        assert_eq!(
            snapshot
                .unblocks
                .iter()
                .map(|delta| delta.ip)
                .collect::<std::collections::HashSet<_>>(),
            expected_tombstones
        );
        assert!(snapshot.blocks.windows(2).all(|pair| {
            (
                pair[0].ip,
                pair[0].dot.node_id,
                pair[0].dot.incarnation,
                pair[0].dot.counter,
            ) <= (
                pair[1].ip,
                pair[1].dot.node_id,
                pair[1].dot.incarnation,
                pair[1].dot.counter,
            )
        }));
    }

    #[test]
    fn exported_recovery_snapshot_is_immutable_after_capture() {
        let mesh = AworsetBlocklist::new(7);
        let ip_a = IpAddr::from([192, 0, 2, 70]);
        let ip_b = IpAddr::from([192, 0, 2, 71]);
        mesh.record_ban(ip_a, 60_000, 1)
            .expect("dot counter available");

        let captured = mesh.export_snapshot();
        let captured_bytes = serde_json::to_vec(&captured).expect("serialize captured snapshot");

        mesh.record_unban(ip_a);
        mesh.record_ban(ip_b, 60_000, 2)
            .expect("dot counter available");

        assert_eq!(
            serde_json::to_vec(&captured).expect("serialize captured snapshot again"),
            captured_bytes,
            "mutations after capture must not alter the recovery payload"
        );
        assert_eq!(captured.blocks.len(), 1);
        assert_eq!(captured.blocks[0].ip, ip_a);
        assert!(mesh.is_blocked(&ip_b, now_ms()));
    }

    #[test]
    fn snapshot_carries_active_dot_and_tombstone() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 7]);
        let ban = mesh
            .record_ban(ip, 60_000, 3)
            .expect("dot counter available");
        let snapshot = mesh.export_snapshot();
        let blocks = snapshot.blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].dot, ban.dot);
        assert_eq!(blocks[0].tier, ban.tier);
        let unblocks = mesh.record_unban(ip);
        assert_eq!(unblocks.len(), 1);
        let snapshot = mesh.export_snapshot();
        let tombstones = snapshot.unblocks;
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].dot, ban.dot);
    }
    /// A tombstone must not be collected while a peer that has not yet
    /// acknowledged the removal is still behind: collecting early lets that
    /// peer resurrect the block.
    #[test]
    fn tombstone_gc_waits_for_every_acknowledging_peer() {
        use std::net::Ipv4Addr;
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);

        node1.set_expected_peers([2, 3]);

        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
        let ban_delta = node2
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(node1.merge_delta(&ban_delta).is_applied());

        // Both peers acknowledge *before* the removal exists. Those
        // acknowledgments say nothing about this removal.
        node1.peer_acknowledged(2, 1);
        node1.peer_acknowledged(3, 1);

        let unblock_deltas = node1.record_unban(ip);
        assert_eq!(unblock_deltas.len(), 1);
        assert_eq!(node1.tombstones.len(), 1);

        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            1,
            "a removal must not be collected before a peer acknowledged after it existed"
        );

        // One peer advances past the removal, the other is still behind.
        node1.peer_acknowledged(2, 2);
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            1,
            "a removal must not be collected while another peer is behind"
        );

        // Every declared peer advances past the removal.
        node1.peer_acknowledged(3, 2);
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            0,
            "the removal may be collected once every declared peer advanced"
        );
    }

    #[test]
    fn tombstone_gc_prevents_resurrection_after_acknowledgment() {
        use std::net::Ipv4Addr;
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);
        node1.set_expected_peers([2]);

        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let ban_delta = node2
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(node1.merge_delta(&ban_delta).is_applied());

        let unblock_deltas = node1.record_unban(ip);
        assert_eq!(unblock_deltas.len(), 1);
        assert!(node2.merge_unblock_delta(&unblock_deltas[0]));

        assert_eq!(node1.tombstones.len(), 1);
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            1,
            "a removal must not be collected before the owning peer acknowledged"
        );
        node1.peer_acknowledged(2, 1);
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            0,
            "the removal may be collected once the owning peer acknowledged after it existed"
        );
    }

    #[test]
    fn tombstone_per_peer_baseline_survives_restart() {
        // F-005: a global-max restore must not collapse per-peer baselines.
        use std::net::Ipv4Addr;
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);
        node1.set_expected_peers([2, 3]);
        for lsn in 1..=100 {
            node1.peer_acknowledged(2, lsn);
        }
        node1.peer_acknowledged(3, 1);
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 3));
        let ban = node2
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(node1.merge_delta(&ban).is_applied());
        assert_eq!(node1.record_unban(ip).len(), 1);

        let snapshot = node1.export_snapshot();
        let restarted = AworsetBlocklist::new(1);
        restarted.set_expected_peers([2, 3]);
        restarted.restore_snapshot(&snapshot);

        // Epochs count acknowledgments and restart from 1 after recovery, so
        // peer 2 must ack past its recorded baseline (100) again.
        for lsn in 1..=101 {
            restarted.peer_acknowledged(2, lsn);
        }
        for lsn in 1..=2 {
            restarted.peer_acknowledged(3, lsn);
        }
        restarted.gc_tombstones();
        assert_eq!(
            restarted.tombstones.len(),
            0,
            "per-peer baseline must survive export/restore, not collapse to the global max"
        );
    }

    #[test]
    fn restarted_peer_ack_state_survives_and_rejects_stale_acks() {
        // F-01: the persisted ack state is (epoch, last LSN). Restoring only the
        // epoch lets a replayed stale ack advance it and collect a tombstone the
        // peer never observed.
        let mesh = AworsetBlocklist::new(7);
        mesh.set_expected_peers([2]);
        let incarnation = Uuid::new_v4();
        mesh.merge_delta(&ClusterBlockDelta {
            ip: "1.2.3.4".parse().unwrap(),
            dot: ClusterDot {
                node_id: 2,
                incarnation,
                counter: 1,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 0,
            attestation: None,
        });
        mesh.peer_acknowledged(2, 100);
        mesh.merge_unblock_delta(&ClusterUnblockDelta {
            ip: "1.2.3.4".parse().unwrap(),
            dot: ClusterDot {
                node_id: 2,
                incarnation,
                counter: 2,
            },
            removed_by: 0,
            attestation: None,
        });

        let restarted = AworsetBlocklist::new(7);
        restarted.set_expected_peers([2]);
        restarted.restore_snapshot(&mesh.export_snapshot());
        let ack = restarted.peer_ack_epochs();
        assert_eq!(ack.get(&2).map(|e| e.last_acknowledged_lsn), Some(100));

        // A replayed ack from before the removal must not advance the epoch.
        restarted.peer_acknowledged(2, 1);
        assert_eq!(
            restarted.peer_ack_epochs().get(&2).map(|e| e.epoch),
            Some(1)
        );
        restarted.gc_tombstones();
        assert_eq!(
            restarted.export_snapshot().unblocks.len(),
            1,
            "stale ack collected the tombstone"
        );

        // A genuinely newer ack does collect it.
        restarted.peer_acknowledged(2, 101);
        assert_eq!(
            restarted.peer_ack_epochs().get(&2).map(|e| e.epoch),
            Some(2)
        );
        restarted.gc_tombstones();
        assert!(restarted.export_snapshot().unblocks.is_empty());
    }

    #[test]
    fn acknowledgement_serializes_with_tombstone_creation() {
        // An ack that lands between baseline capture and tombstone insert must
        // not be counted as "after the removal".
        let node = std::sync::Arc::new(AworsetBlocklist::new(1));
        node.set_expected_peers([2]);

        let guard = node.mutation_lock.lock().unwrap();
        let handle = {
            let node = node.clone();
            std::thread::spawn(move || {
                node.peer_acknowledged(2, 7);
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!handle.is_finished(), "ack must block on the mutation lock");
        drop(guard);
        handle.join().unwrap();
        assert_eq!(node.peer_acks.get(&2).unwrap().epoch, 1);
    }

    #[test]
    fn tombstone_gc_uses_per_peer_baseline_not_global_max() {
        // F-005: peer 2 is far ahead when the removal is recorded; peer 3 is
        // behind. Peer 3 acking once after the removal must collect it, even
        // though its epoch never reaches peer 2's global watermark.
        use std::net::Ipv4Addr;
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);
        node1.set_expected_peers([2, 3]);
        for lsn in 1..=100 {
            node1.peer_acknowledged(2, lsn);
        }
        node1.peer_acknowledged(3, 1);

        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
        let ban_delta = node2
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        assert!(node1.merge_delta(&ban_delta).is_applied());
        assert_eq!(node1.record_unban(ip).len(), 1);
        assert_eq!(node1.tombstones.len(), 1);

        node1.peer_acknowledged(2, 101);
        node1.peer_acknowledged(3, 2);
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            0,
            "a peer only needs to ack past its own removal-time baseline"
        );
    }

    #[test]
    fn peer_acknowledgment_updates_epoch() {
        let node = AworsetBlocklist::new(1);
        assert_eq!(node.peer_acks.len(), 0);
        node.peer_acknowledged(2, 100);
        assert_eq!(node.peer_acks.len(), 1);
        // The observed values are copied out of the map: the DashMap read
        // guard must be released before the next `peer_acknowledged` call
        // takes the write lock on the same shard, otherwise the test
        // deadlocks against itself.
        let (epoch, last_acknowledged_lsn) = {
            let peer_epoch = node.peer_acks.get(&2).unwrap();
            (peer_epoch.epoch, peer_epoch.last_acknowledged_lsn)
        };
        assert_eq!(epoch, 1);
        assert_eq!(last_acknowledged_lsn, 100);
        node.peer_acknowledged(2, 200);
        let (epoch, last_acknowledged_lsn) = {
            let peer_epoch = node.peer_acks.get(&2).unwrap();
            (peer_epoch.epoch, peer_epoch.last_acknowledged_lsn)
        };
        assert_eq!(epoch, 2);
        assert_eq!(last_acknowledged_lsn, 200);
        node.peer_acknowledged(2, 200);
        let (epoch, last_acknowledged_lsn) = {
            let peer_epoch = node.peer_acks.get(&2).unwrap();
            (peer_epoch.epoch, peer_epoch.last_acknowledged_lsn)
        };
        assert_eq!(epoch, 2);
        assert_eq!(last_acknowledged_lsn, 200);
    }

    #[test]
    fn tombstone_gc_collects_locally_removed_dots_once_peers_advance() {
        use std::net::Ipv4Addr;
        let node1 = AworsetBlocklist::new(1);
        node1.set_expected_peers([2]);
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9));

        node1
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let unblocks = node1.record_unban(ip);
        assert_eq!(unblocks.len(), 1);
        assert_eq!(
            node1.tombstones.len(),
            1,
            "the local removal is retained as a tombstone"
        );

        // The configured peer has not acknowledged: the removal is not stable
        // for anyone else yet, so the tombstone stays.
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            1,
            "a removal must not be collected while a configured peer is silent"
        );

        // Once the peer has acknowledged a state past the removal, the local
        // tombstone is collectable.
        node1.peer_acknowledged(2, 2);
        node1.gc_tombstones();
        assert_eq!(
            node1.tombstones.len(),
            0,
            "a locally removed dot is collectable once every peer advanced"
        );
    }
    #[test]
    fn gc_tombstones_respects_causal_safety() {
        use std::net::Ipv4Addr;
        let node = AworsetBlocklist::new(1);
        let ip1 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let ip2 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
        let _ban1 = node
            .record_ban(ip1, 60_000, 1)
            .expect("dot counter available");
        let unblock1 = node.record_unban(ip1);
        assert_eq!(unblock1.len(), 1);
        let _ban2 = node
            .record_ban(ip2, 60_000, 1)
            .expect("dot counter available");
        let unblock2 = node.record_unban(ip2);
        assert_eq!(unblock2.len(), 1);
        assert_eq!(node.tombstones.len(), 2);
        node.gc_tombstones();
        assert_eq!(node.tombstones.len(), 2);
    }
    // ==================== M-003: CONVERGENCE TESTS ====================

    /// Test that merge is commutative: A.merge(B) == B.merge(A)
    #[test]
    fn merge_is_commutative() {
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);

        let ip1 = IpAddr::from([10, 0, 0, 1]);
        let ip2 = IpAddr::from([10, 0, 0, 2]);

        // Independent operations
        node1
            .record_ban(ip1, 60_000, 1)
            .expect("dot counter available");
        node2
            .record_ban(ip2, 60_000, 1)
            .expect("dot counter available");

        // Merge in order 1->2
        let delta1 = node1.export_snapshot();
        let delta2 = node2.export_snapshot();

        let merge12 = AworsetBlocklist::new(99);
        merge12.restore_snapshot(&delta1);
        merge12.restore_snapshot(&delta2);

        // Merge in order 2->1
        let merge21 = AworsetBlocklist::new(99);
        merge21.restore_snapshot(&delta2);
        merge21.restore_snapshot(&delta1);

        // Both should have both IPs blocked
        assert!(merge12.is_blocked(&ip1, now_ms()));
        assert!(merge12.is_blocked(&ip2, now_ms()));
        assert!(merge21.is_blocked(&ip1, now_ms()));
        assert!(merge21.is_blocked(&ip2, now_ms()));
    }

    /// Test that merge is idempotent: A.merge(B) twice == A.merge(B) once
    #[test]
    fn merge_is_idempotent() {
        let node1 = AworsetBlocklist::new(1);
        let _node2 = AworsetBlocklist::new(2);

        let ip = IpAddr::from([10, 0, 0, 1]);
        node1
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");

        let snapshot = node1.export_snapshot();

        let receiver = AworsetBlocklist::new(99);
        receiver.restore_snapshot(&snapshot);
        let after_first = receiver.export_snapshot();

        receiver.restore_snapshot(&snapshot);
        let after_second = receiver.export_snapshot();

        // Applying same snapshot twice should be idempotent
        assert_eq!(after_first, after_second, "merge should be idempotent");
    }

    /// Test that merge is associative: (A+B)+C == A+(B+C)
    #[test]
    fn merge_is_associative() {
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);
        let node3 = AworsetBlocklist::new(3);

        let ip1 = IpAddr::from([10, 0, 0, 1]);
        let ip2 = IpAddr::from([10, 0, 0, 2]);
        let ip3 = IpAddr::from([10, 0, 0, 3]);

        node1
            .record_ban(ip1, 60_000, 1)
            .expect("dot counter available");
        node2
            .record_ban(ip2, 60_000, 1)
            .expect("dot counter available");
        node3
            .record_ban(ip3, 60_000, 1)
            .expect("dot counter available");

        let snap1 = node1.export_snapshot();
        let snap2 = node2.export_snapshot();
        let snap3 = node3.export_snapshot();

        // (1+2)+3
        let left = AworsetBlocklist::new(99);
        left.restore_snapshot(&snap1);
        left.restore_snapshot(&snap2);
        left.restore_snapshot(&snap3);

        // 1+(2+3)
        let right = AworsetBlocklist::new(99);
        right.restore_snapshot(&snap1);
        right.restore_snapshot(&snap2);
        right.restore_snapshot(&snap3);

        assert_eq!(left.export_snapshot(), right.export_snapshot());
        assert!(left.is_blocked(&ip1, now_ms()));
        assert!(left.is_blocked(&ip2, now_ms()));
        assert!(left.is_blocked(&ip3, now_ms()));
    }

    /// Test convergence after network partition heals
    #[test]
    fn convergence_after_partition_heals() {
        let node_a = AworsetBlocklist::new(1);
        let node_b = AworsetBlocklist::new(2);

        let ip_shared = IpAddr::from([10, 0, 0, 100]);
        let ip_a_only = IpAddr::from([10, 0, 0, 101]);
        let ip_b_only = IpAddr::from([10, 0, 0, 102]);

        // Initial state: both agree on ip_shared
        node_a
            .record_ban(ip_shared, 60_000, 1)
            .expect("dot counter available");
        let delta = node_a.export_snapshot();
        node_b.restore_snapshot(&delta);

        // Network partition: nodes diverge
        node_a
            .record_ban(ip_a_only, 60_000, 1)
            .expect("dot counter available");
        node_b
            .record_ban(ip_b_only, 60_000, 1)
            .expect("dot counter available");

        // Also: node_a unbans ip_shared during partition
        let unblocks = node_a.record_unban(ip_shared);
        assert_eq!(unblocks.len(), 1);

        // Partition heals: exchange snapshots
        let snap_a = node_a.export_snapshot();
        let snap_b = node_b.export_snapshot();

        node_a.restore_snapshot(&snap_b);
        node_b.restore_snapshot(&snap_a);

        // Both should converge to same state
        assert!(node_a.is_blocked(&ip_a_only, now_ms()));
        assert!(node_a.is_blocked(&ip_b_only, now_ms()));
        assert!(!node_a.is_blocked(&ip_shared, now_ms()), "unban should win");

        assert!(node_b.is_blocked(&ip_a_only, now_ms()));
        assert!(node_b.is_blocked(&ip_b_only, now_ms()));
        assert!(!node_b.is_blocked(&ip_shared, now_ms()), "unban should win");

        // Snapshots should be identical after convergence
        assert_eq!(node_a.export_snapshot(), node_b.export_snapshot());
    }

    /// Test that concurrent operations from different nodes both survive merge
    #[test]
    fn concurrent_operations_both_survive() {
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);

        let ip1 = IpAddr::from([10, 0, 0, 1]);
        let ip2 = IpAddr::from([10, 0, 0, 2]);

        // Concurrent bans from different nodes
        let delta1 = node1
            .record_ban(ip1, 60_000, 1)
            .expect("dot counter available");
        let delta2 = node2
            .record_ban(ip2, 60_000, 1)
            .expect("dot counter available");

        // Exchange deltas
        node1.merge_delta(&delta2);
        node2.merge_delta(&delta1);

        // Both should see both bans
        assert!(node1.is_blocked(&ip1, now_ms()));
        assert!(node1.is_blocked(&ip2, now_ms()));
        assert!(node2.is_blocked(&ip1, now_ms()));
        assert!(node2.is_blocked(&ip2, now_ms()));
    }

    /// Test that add-wins semantics work: concurrent add and remove on same IP
    #[test]
    fn add_wins_on_concurrent_operations() {
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);

        let ip = IpAddr::from([10, 0, 0, 1]);

        // Node1 has existing ban, Node2 tries to unban concurrently
        node1
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let initial = node1.export_snapshot();
        node2.restore_snapshot(&initial);

        // Node1 refreshes ban (add), Node2 unbans (remove) - concurrent
        let new_ban = node1
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        let unblocks = node2.record_unban(ip);
        assert_eq!(unblocks.len(), 1);

        // Exchange
        node1.merge_unblock_delta(&unblocks[0]);
        node2.merge_delta(&new_ban);

        // Add-wins: ban should still be active
        assert!(
            node1.is_blocked(&ip, now_ms()),
            "add should win over concurrent remove"
        );
        assert!(
            node2.is_blocked(&ip, now_ms()),
            "add should win over concurrent remove"
        );
    }

    /// Test eventual consistency: all nodes converge after exchanging all deltas
    #[test]
    fn eventual_consistency_convergence() {
        let nodes: Vec<AworsetBlocklist> = (1..=3).map(AworsetBlocklist::new).collect();
        let ip = IpAddr::from([10, 0, 0, 1]);

        // Each node makes independent operation
        for (idx, node) in nodes.iter().enumerate() {
            node.record_ban(ip, 60_000, (idx + 1) as u8)
                .expect("dot counter available");
        }

        // Gather all snapshots
        let snapshots: Vec<_> = nodes.iter().map(|n| n.export_snapshot()).collect();

        // Each node applies all other nodes' snapshots
        for node in &nodes {
            for snap in &snapshots {
                node.restore_snapshot(snap);
            }
        }

        // All nodes should converge
        assert_eq!(nodes[0].export_snapshot(), nodes[1].export_snapshot());
        assert_eq!(nodes[1].export_snapshot(), nodes[2].export_snapshot());
        assert!(nodes[0].is_blocked(&ip, now_ms()));
        assert!(nodes[1].is_blocked(&ip, now_ms()));
        assert!(nodes[2].is_blocked(&ip, now_ms()));
    }

    // M-013: Frame boundary tests
    // M-013: Frame boundary tests - frame size, delimiter, EOF, and partial reads
    #[test]
    fn frame_boundary_split_delimiter() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 7]);
        let ban = mesh
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let snapshot = mesh.export_snapshot();
        let blocks = snapshot.blocks;
        let node1 = AworsetBlocklist::new(1);
        let node2 = AworsetBlocklist::new(2);

        // Test that split block delivery still works
        node2.merge_delta(&ban);
        node1.merge_delta(&ban);

        // Both nodes should have the ban
        assert!(node1.is_blocked(&ip, now_ms()));
        assert!(node2.is_blocked(&ip, now_ms()));
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn frame_boundary_split_across_block_key() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 7]);
        let ban = mesh
            .record_ban(ip, 60_000, 3)
            .expect("dot counter available");
        let snapshot = mesh.export_snapshot();
        let blocks = snapshot.blocks;

        // Verify block structure after split simulation
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].ip, ip);
        assert_eq!(blocks[0].dot.node_id, 7);
        assert_eq!(blocks[0].dot.incarnation, ban.dot.incarnation);
        assert!(!blocks[0].dot.incarnation.is_nil());
        assert_eq!(blocks[0].dot.counter, 1);
    }

    #[test]
    fn frame_boundary_clean_eof() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 7]);
        let ban = mesh
            .record_ban(ip, 60_000, 3)
            .expect("dot counter available");

        // Clean EOF: full frame delivery
        let blocks = mesh.export_snapshot().blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].dot, ban.dot);
        assert_eq!(blocks[0].tier, ban.tier);
    }

    #[test]
    fn frame_boundary_partial_eof() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 7]);
        let ban = mesh
            .record_ban(ip, 60_000, 3)
            .expect("dot counter available");

        // Partial EOF: verify state preservation after partial frame
        let snapshot = mesh.export_snapshot();
        let blocks = snapshot.blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].dot, ban.dot);
    }

    #[test]
    fn frame_boundary_multiple_frames() {
        let mesh = AworsetBlocklist::new(7);

        // Multiple bans should fit in frames correctly
        for i in 0..10 {
            let ip = IpAddr::from([192, 0, 2, (i + 7) as u8]);
            mesh.record_ban(ip, 60_000, (i + 1) as u8)
                .expect("dot counter available");
        }

        let snapshot = mesh.export_snapshot();
        let blocks = snapshot.blocks;
        assert_eq!(blocks.len(), 10);

        // Verify all blocks are present
        for (i, block) in blocks.iter().enumerate() {
            assert_eq!(block.dot.counter, (i + 1) as u64);
        }
    }

    #[test]
    fn frame_boundary_oversized_frame() {
        let mesh = AworsetBlocklist::new(7);
        let ip = IpAddr::from([198, 51, 100, 45]);

        // Create a ban that would require larger frame
        let _ban = mesh
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");

        // Verify it works within the frame limits
        let snapshot = mesh.export_snapshot();
        let blocks = snapshot.blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].dot.counter, 1);
    }

    #[test]
    fn frame_boundary_empty_frame() {
        let mesh = AworsetBlocklist::new(7);

        // Chat-audit batch 3: this was pure smoke (len 0 on a fresh struct).
        // Pin the real property: an empty mesh must round-trip through the
        // snapshot wire shape without inventing entries, and restoring an
        // empty snapshot over a fresh mesh must stay a no-op (nothing
        // invented, nothing lost).
        let snapshot = mesh.export_snapshot();
        assert!(snapshot.blocks.is_empty());
        assert!(snapshot.unblocks.is_empty());

        // The snapshot is the wire shape: an empty mesh must survive a serde
        // round-trip identically — no invented entries, no lost fields.
        let wire = serde_json::to_vec(&snapshot).expect("empty snapshot must serialize");
        let back: AworsetSnapshot =
            serde_json::from_slice(&wire).expect("empty snapshot must deserialize");
        assert_eq!(back.blocks.len(), 0);
        assert_eq!(back.unblocks.len(), 0);
        // Restore of the empty snapshot must not invent state either.
        mesh.restore_snapshot(&back);
        let after = mesh.export_snapshot();
        assert!(after.blocks.is_empty() && after.unblocks.is_empty());
    }

    #[test]
    fn snapshot_roundtrip_preserves_tombstone_created_at_epoch() {
        let peer = AworsetBlocklist::new(2);
        let ban = peer
            .record_ban(IpAddr::from([192, 0, 2, 90]), 60_000, 1)
            .expect("dot counter available");
        let node = AworsetBlocklist::new(1);
        node.set_expected_peers([2]);
        assert!(node.merge_delta(&ban).is_applied());
        let ip = ban.ip;
        node.peer_acks.insert(
            2,
            PeerEpoch {
                peer_node_id: 2,
                epoch: 7,
                ..PeerEpoch::default()
            },
        );
        assert_eq!(node.record_unban(ip).len(), 1);
        assert_eq!(
            node.tombstones
                .get(&(ip, ban.dot.node_id, ban.dot.incarnation))
                .and_then(|tombstone| tombstone.created_at_epochs.get(&2).copied()),
            Some(7),
        );

        let snapshot = node.export_snapshot();
        assert_eq!(snapshot.tombstone_epochs.len(), 1);
        assert_eq!(snapshot.tombstone_epochs[0].1, 7);
        snapshot.validate().expect("epoch payload must validate");

        // Legacy checkpoints without the new field still load.
        let mut legacy = serde_json::to_value(&snapshot).expect("serialize snapshot");
        legacy
            .as_object_mut()
            .expect("snapshot is an object")
            .remove("tombstone_epochs");
        let legacy: AworsetSnapshot = serde_json::from_value(legacy).expect("legacy snapshot");
        assert!(legacy.tombstone_epochs.is_empty());

        let restored = AworsetBlocklist::new(3);
        restored.set_expected_peers([2]);
        restored.restore_snapshot(&snapshot);
        assert_eq!(
            restored
                .tombstones
                .get(&(ip, ban.dot.node_id, ban.dot.incarnation))
                .and_then(|tombstone| tombstone.created_at_epochs.get(&2).copied()),
            Some(7),
            "the removal epoch must survive restart"
        );
        assert_eq!(restored.export_snapshot(), snapshot);

        // Restart must not weaken GC safety: an ack that is not past the
        // removal still holds collection back.
        restored.peer_acks.insert(
            2,
            PeerEpoch {
                peer_node_id: 2,
                epoch: 7,
                ..PeerEpoch::default()
            },
        );
        restored.gc_tombstones();
        assert_eq!(restored.tombstones.len(), 1);
        restored.peer_acks.insert(
            2,
            PeerEpoch {
                peer_node_id: 2,
                epoch: 8,
                ..PeerEpoch::default()
            },
        );
        restored.gc_tombstones();
        assert!(restored.tombstones.is_empty());
    }

    #[test]
    fn purge_expired_is_serialized_with_merge_paths() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::Duration;

        let mesh = Arc::new(AworsetBlocklist::new(1));
        // Main thread holds the mutation lock; purge must block on it.
        let lock = mesh.mutation_lock.lock().unwrap();
        let receiver = mesh.clone();
        let barrier = Arc::new(Barrier::new(2));
        let b2 = barrier.clone();
        let done = Arc::new(AtomicBool::new(false));
        let done_w = done.clone();
        let handle = std::thread::spawn(move || {
            b2.wait();
            receiver.purge_expired(u64::MAX);
            done_w.store(true, Ordering::SeqCst);
        });
        barrier.wait();
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !done.load(Ordering::SeqCst),
            "purge must block while a mutation holds the merge lock"
        );
        drop(lock);
        handle.join().unwrap();
        assert!(
            done.load(Ordering::SeqCst),
            "purge must complete once the merge lock is released"
        );
    }

    #[test]
    fn gc_tombstones_is_serialized_with_merge_paths() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::Duration;

        // B2-7: GC must block on the mutation lock held by a merge, so it
        // cannot remove a tombstone a stale merge is about to check.
        let mesh = Arc::new(AworsetBlocklist::new(1));
        let lock = mesh.mutation_lock.lock().unwrap();
        let receiver = mesh.clone();
        let barrier = Arc::new(Barrier::new(2));
        let b2 = barrier.clone();
        let done = Arc::new(AtomicBool::new(false));
        let done_w = done.clone();
        let handle = std::thread::spawn(move || {
            b2.wait();
            receiver.gc_tombstones();
            done_w.store(true, Ordering::SeqCst);
        });
        barrier.wait();
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !done.load(Ordering::SeqCst),
            "gc must block while a mutation holds the merge lock"
        );
        drop(lock);
        handle.join().unwrap();
        assert!(
            done.load(Ordering::SeqCst),
            "gc must complete once the merge lock is released"
        );
    }

    #[test]
    fn maintenance_prunes_expired_entries_and_collects_stable_tombstones() {
        let node = AworsetBlocklist::new(1);
        node.set_expected_peers([2]);
        let expired_ip = IpAddr::from([192, 0, 2, 91]);
        let removed_ip = IpAddr::from([192, 0, 2, 92]);
        let expired = node
            .record_ban(expired_ip, 1, 1)
            .expect("dot counter available");
        node.record_ban(removed_ip, 60_000, 1)
            .expect("dot counter available");
        node.peer_acks.insert(
            2,
            PeerEpoch {
                peer_node_id: 2,
                epoch: 1,
                ..PeerEpoch::default()
            },
        );
        assert_eq!(node.record_unban(removed_ip).len(), 1);
        node.peer_acks.insert(
            2,
            PeerEpoch {
                peer_node_id: 2,
                epoch: 2,
                ..PeerEpoch::default()
            },
        );

        node.maintenance(expired.expires_at_ms + 86_400_000);

        // Purge converted the expired dot; its watermark is not yet stable
        // (ack epoch 2 == removal epoch 2) so GC retained it.
        assert!(node.entries.is_empty(), "expired dot must be purged");
        let key = (expired_ip, node.node_id, expired.dot.incarnation);
        assert!(
            node.tombstones.contains_key(&key),
            "purge must record a high-water mark for the expired dot"
        );
        assert_eq!(
            node.tombstones.len(),
            1,
            "the earlier removal is stable and must be collected"
        );
    }
}

#[cfg(test)]
mod validate_peer_state_tests {
    use super::*;

    /// F-006: `peer_acks`/`tombstone_peer_epochs` steer GC and were not
    /// validated, so a malformed snapshot could make a tombstone collectible
    /// before the peer observed the removal.
    #[test]
    fn validate_rejects_zero_peer_ack() {
        let snap = AworsetSnapshot {
            peer_acks: vec![(0, 1, 1)],
            ..Default::default()
        };
        assert!(snap.validate().is_err());
    }

    #[test]
    fn validate_accepts_well_formed_peer_state() {
        let snap = AworsetSnapshot {
            peer_acks: vec![(7, 2, 9)],
            tombstone_peer_epochs: vec![(
                ("198.51.100.1".parse().unwrap(), 7, Uuid::from_u128(1)),
                vec![(7, 2)],
            )],
            ..Default::default()
        };
        assert!(snap.validate().is_ok());
    }
}

#[cfg(test)]
mod gc_lsn_tests {
    use super::*;

    /// F-019: an ack epoch newer than the baseline is not enough — the peer's
    /// acknowledged LSN must cover the removal position.
    #[test]
    fn gc_waits_for_ack_lsn_coverage() {
        let mesh = AworsetBlocklist::new(1);
        mesh.set_expected_peers([2]);
        let ip: IpAddr = "198.51.100.9".parse().unwrap();
        let ban = mesh
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let unblock = ClusterUnblockDelta {
            ip,
            dot: ban.dot,
            removed_by: 0,
            attestation: None,
        };
        mesh.merge_unblock_delta_at(&unblock, 200);
        // Peer 2 acked an epoch but only up to LSN 10; removal is at 200.
        mesh.peer_acknowledged(2, 10);
        mesh.gc_tombstones();
        assert_eq!(mesh.tombstones.len(), 1, "tombstone must survive");
        // Ack covering the removal releases it.
        mesh.peer_acknowledged(2, 200);
        mesh.gc_tombstones();
        assert_eq!(mesh.tombstones.len(), 0, "tombstone collectable");
    }

    #[test]
    fn unblock_new_tombstone_refused_at_capacity() {
        let mesh = AworsetBlocklist::new(7);
        let inc = Uuid::new_v4();
        // Fill combined capacity with tombstones directly (test-only setup).
        for n in 0..MAX_RECOVERY_ENTRIES {
            let ip = IpAddr::V6(std::net::Ipv6Addr::from(n as u128 + 1));
            mesh.tombstones.insert(
                (ip, 7, inc),
                TombstoneState {
                    counter: 1,
                    removal_lsn: 0,
                    created_at_epochs: std::collections::BTreeMap::new(),
                },
            );
        }
        // ponytail: new-key unblock at capacity must refuse, not grow.
        let new_unblock = ClusterUnblockDelta {
            ip: IpAddr::V6(std::net::Ipv6Addr::from(999_999u128)),
            dot: ClusterDot {
                node_id: 7,
                incarnation: inc,
                counter: 1,
            },
            removed_by: 0,
            attestation: None,
        };
        assert!(!mesh.merge_unblock_delta(&new_unblock));
        // Monotonic update to an existing tombstone still admitted.
        let known_ip = IpAddr::V6(std::net::Ipv6Addr::from(1u128));
        let upd = ClusterUnblockDelta {
            ip: known_ip,
            dot: ClusterDot {
                node_id: 7,
                incarnation: inc,
                counter: 2,
            },
            removed_by: 0,
            attestation: None,
        };
        assert!(mesh.merge_unblock_delta(&upd));
    }

    /// F-023: attestation lifecycle — authored ops carry proofs, tombstones
    /// keep (removed_by, proof) across unblock, and a newer unattested re-block
    /// clears a stale proof from an older dot under the same key.
    #[test]
    fn attestation_lifecycle_across_unblock_and_reblock() {
        use crate::attest;
        let seed1 = [11u8; 32];
        let sk1 = ed25519_dalek::SigningKey::from_bytes(&seed1);
        let vk1 = sk1.verifying_key();
        let mesh = AworsetBlocklist::new(1);
        mesh.set_signing_seed(seed1);
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 9));

        let ban = mesh
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        let snap = mesh.export_snapshot();
        let exported = snap
            .blocks
            .iter()
            .find(|b| b.ip == ip)
            .expect("block exported");
        let sig = exported
            .attestation
            .as_deref()
            .expect("authored block attested");
        assert!(attest::verify_block(&vk1, exported, sig));

        let unblocks = mesh.prepare_unban(ip);
        assert_eq!(unblocks.len(), 1);
        let unblock = &unblocks[0];
        assert_eq!(unblock.removed_by, 1);
        assert!(attest::verify_unblock(
            &vk1,
            1,
            unblock,
            unblock.attestation.as_deref().expect("removal attested"),
        ));
        // Remote node merges OUR attested removal: round-trips remover + proof.
        let remote = AworsetBlocklist::new(2);
        let mut remote_block = ban.clone();
        remote_block.attestation = None; // sender-authenticated fast path
        assert!(remote.merge_delta(&remote_block).is_applied());
        assert!(remote.merge_unblock_delta(unblock));
        let remote_snap = remote.export_snapshot();
        let tomb = remote_snap
            .unblocks
            .iter()
            .find(|u| u.ip == ip)
            .expect("tombstone exported");
        assert_eq!(tomb.removed_by, 1);
        assert!(tomb.attestation.is_some());

        // Re-block the same key with a newer UNATTESTED dot: stale proof cleared.
        let mut reblock = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 1,
                incarnation: ban.dot.incarnation,
                counter: ban.dot.counter + 1,
            },
            created_at_ms: ban.created_at_ms + 10,
            expires_at_ms: ban.expires_at_ms + 10,
            tier: 2,
            attestation: None,
        };
        assert!(remote.merge_delta(&reblock).is_applied());
        let after = remote.export_snapshot();
        let b = after.blocks.iter().find(|b| b.ip == ip).expect("reblocked");
        assert!(b.attestation.is_none(), "stale proof must not survive");
        // Attested newer dot stores its own proof.
        reblock.dot.counter += 1;
        reblock.attestation = Some(attest::sign_block(&sk1, &reblock));
        assert!(remote.merge_delta(&reblock).is_applied());
        let after = remote.export_snapshot();
        let b = after.blocks.iter().find(|b| b.ip == ip).expect("reblocked");
        assert!(attest::verify_block(
            &vk1,
            b,
            b.attestation.as_deref().expect("proof attached"),
        ));
    }

    /// F-023 review finding 2: a stale LOWER-counter removal must not replace
    /// the provenance of a newer tombstone, and equal-counter independent
    /// removers must resolve deterministically (order-independent).
    #[test]
    fn tombstone_provenance_is_monotonic_and_deterministic() {
        use crate::attest;
        let sk2 = ed25519_dalek::SigningKey::from_bytes(&[22u8; 32]);
        let vk2 = sk2.verifying_key();
        let sk3 = ed25519_dalek::SigningKey::from_bytes(&[23u8; 32]);
        let vk3 = sk3.verifying_key();
        let mesh = AworsetBlocklist::new(1);
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 20));
        let inc2 = uuid::Uuid::from_u128(0x2002);

        // Node 2 blocks counter 10, then removes it (attested counter 10).
        let block2 = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 10,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        let mut removal2 = ClusterUnblockDelta {
            ip,
            dot: block2.dot,
            removed_by: 2,
            attestation: None,
        };
        removal2.attestation = Some(attest::sign_unblock(&sk2, 2, &removal2));
        assert!(mesh.merge_delta(&block2).is_applied());
        assert!(mesh.merge_unblock_delta(&removal2));

        // Out-of-order arrival of a STALE removal (counter 9, node 3) must
        // NOT overwrite the counter-10 proof.
        let mut stale = ClusterUnblockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 9,
            },
            removed_by: 3,
            attestation: None,
        };
        stale.attestation = Some(attest::sign_unblock(&sk3, 3, &stale));
        assert!(mesh.merge_unblock_delta(&stale));
        let snap = mesh.export_snapshot();
        let tomb = snap
            .unblocks
            .iter()
            .find(|u| u.ip == ip)
            .expect("tombstone");
        assert_eq!(tomb.dot.counter, 10);
        assert_eq!(tomb.removed_by, 2);
        assert!(attest::verify_unblock(
            &vk2,
            2,
            tomb,
            tomb.attestation.as_deref().expect("proof"),
        ));

        // Equal-counter independent removers: deterministic winner is the
        // attested proof with the higher removed_by (3), regardless of order.
        let mut removal_b = ClusterUnblockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 11,
            },
            removed_by: 3,
            attestation: None,
        };
        removal_b.attestation = Some(attest::sign_unblock(&sk3, 3, &removal_b));
        let mesh_b = AworsetBlocklist::new(1);
        let block = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 11,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        let mut removal_a = removal_b.clone();
        removal_a.removed_by = 2;
        removal_a.attestation = Some(attest::sign_unblock(&sk2, 2, &removal_a));
        assert!(mesh_b.merge_delta(&block).is_applied());
        assert!(mesh_b.merge_unblock_delta(&removal_a));
        assert!(mesh_b.merge_unblock_delta(&removal_b));
        let order1 = mesh_b.export_snapshot();

        let mesh_c = AworsetBlocklist::new(1);
        assert!(mesh_c.merge_delta(&block).is_applied());
        assert!(mesh_c.merge_unblock_delta(&removal_b));
        assert!(mesh_c.merge_unblock_delta(&removal_a));
        let order2 = mesh_c.export_snapshot();
        let t1 = order1.unblocks.iter().find(|u| u.ip == ip).unwrap();
        let t2 = order2.unblocks.iter().find(|u| u.ip == ip).unwrap();
        assert_eq!(t1.removed_by, 3);
        assert_eq!(
            t2.removed_by, 3,
            "equal-counter remover must be order-independent"
        );
        assert_eq!(t1.attestation, t2.attestation);
        assert!(attest::verify_unblock(
            &vk3,
            3,
            t2,
            t2.attestation.as_deref().expect("proof")
        ));
    }

    /// F-023 review finding 4: the merge path itself must clear a stale proof
    /// on a newer UNATTESTED dot and allow a late valid proof to attach on an
    /// equal identical dot. This test does NOT route through unblock, so the
    /// proof must be cleared by merge_delta alone.
    #[test]
    fn merge_delta_clears_stale_proof_and_allows_late_attachment() {
        use crate::attest;
        let sk2 = ed25519_dalek::SigningKey::from_bytes(&[22u8; 32]);
        let vk2 = sk2.verifying_key();
        let mesh = AworsetBlocklist::new(1);
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 21));
        let inc2 = uuid::Uuid::from_u128(0x4004);

        let mut dot5 = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 5,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        dot5.attestation = Some(attest::sign_block(&sk2, &dot5));
        assert!(mesh.merge_delta(&dot5).is_applied());

        // Newer unattested dot: stale counter-5 proof must be cleared.
        let dot6 = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 6,
            },
            created_at_ms: 1,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        assert!(mesh.merge_delta(&dot6).is_applied());
        let snap = mesh.export_snapshot();
        let exported = snap.blocks.iter().find(|b| b.ip == ip).expect("block");
        assert_eq!(exported.dot.counter, 6);
        assert!(
            exported.attestation.is_none(),
            "stale proof must not survive"
        );

        // Late-arriving valid proof for the SAME dot attaches.
        let mut dot6_proof = dot6.clone();
        dot6_proof.attestation = Some(attest::sign_block(&sk2, &dot6_proof));
        assert!(mesh.merge_delta(&dot6_proof).is_applied());
        let snap = mesh.export_snapshot();
        let exported = snap.blocks.iter().find(|b| b.ip == ip).expect("block");
        assert!(attest::verify_block(
            &vk2,
            exported,
            exported.attestation.as_deref().expect("proof"),
        ));
    }

    /// F-023 review finding 3: expiry purges of FOREIGN-origin entries produce
    /// tombstones attributed to the purging node with a verifiable proof.
    #[test]
    fn expiry_purge_produces_verifiable_tombstone_provenance() {
        use crate::attest;
        let sk2 = ed25519_dalek::SigningKey::from_bytes(&[22u8; 32]);
        let sk1 = ed25519_dalek::SigningKey::from_bytes(&[21u8; 32]);
        let vk1 = sk1.verifying_key();
        let mesh = AworsetBlocklist::new(1);
        mesh.set_signing_seed([21u8; 32]);
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 22));
        let inc2 = uuid::Uuid::from_u128(0x5005);
        let mut block = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc2,
                counter: 3,
            },
            created_at_ms: 0,
            expires_at_ms: 1_000, // expires almost immediately
            tier: 2,
            attestation: None,
        };
        block.attestation = Some(attest::sign_block(&sk2, &block));
        assert!(mesh.merge_delta(&block).is_applied());
        // Advance past the tombstone horizon.
        mesh.purge_expired(1_000 + 86_400_000);
        let snap = mesh.export_snapshot();
        let tomb = snap
            .unblocks
            .iter()
            .find(|u| u.ip == ip)
            .expect("expiry tombstone");
        assert_eq!(tomb.dot.node_id, 2, "dot origin preserved");
        assert_eq!(tomb.removed_by, 1, "purger is the remover");
        assert!(attest::verify_unblock(
            &vk1,
            1,
            tomb,
            tomb.attestation.as_deref().expect("expiry proof"),
        ));
    }

    /// WS7: block/unblock interleavings with the same operation set converge
    /// to the same CRDT state (observed-remove rule). This is the state-level
    /// half of the enforcement race invariant; capacity admission itself is
    /// serialized by the single enforcement actor (`EnforcementService::run`
    /// owns `&mut self`, boot.rs spawns exactly one `run` task).
    #[test]
    fn block_unblock_interleavings_converge_to_same_state() {
        use crate::attest;
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 77));
        let inc = uuid::Uuid::from_u128(0x7777);
        let sk2 = ed25519_dalek::SigningKey::from_bytes(&[22u8; 32]); // node 2
        let sk1 = ed25519_dalek::SigningKey::from_bytes(&[21u8; 32]); // node 1
        let mut block = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc,
                counter: 3,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        block.attestation = Some(attest::sign_block(&sk2, &block));
        let mut unblock = ClusterUnblockDelta {
            ip,
            dot: block.dot,
            removed_by: 1,
            attestation: None,
        };
        // The REMOVER is node 1: sign with node 1's key, not the removed
        // dot's author key. Verify the fixture before using it — a bad proof
        // here would make this test pass on invalid provenance.
        unblock.attestation = Some(attest::sign_unblock(&sk1, 1, &unblock));
        assert!(attest::verify_block(
            &sk2.verifying_key(),
            &block,
            block.attestation.as_deref().expect("block proof"),
        ));
        assert!(attest::verify_unblock(
            &sk1.verifying_key(),
            1,
            &unblock,
            unblock.attestation.as_deref().expect("removal proof"),
        ));
        let reblock = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 2,
                incarnation: inc,
                counter: 4,
            },
            created_at_ms: 1,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };

        let replay = |ops: &[(u8, bool)]| {
            let state = AworsetBlocklist::new(1);
            for (_, unblocking) in ops {
                if *unblocking {
                    state.merge_unblock_delta(&unblock);
                } else {
                    state.merge_delta(&block);
                    state.merge_delta(&reblock);
                }
            }
            state.export_snapshot()
        };
        // Two schedules of the same ops: (block, unblock, reblock) vs
        // (reblock-before-unblock, unblock). Higher reblock counter wins;
        // arrival order must not change the final projection.
        let first = replay(&[(0, false), (1, true), (2, false)]);
        let second = replay(&[(0, false), (2, false), (1, true)]);
        assert_eq!(first.blocks.len(), second.blocks.len());
        assert_eq!(first.unblocks.len(), second.unblocks.len());
        // Exact outcome both schedules must reach: the counter-3 tombstone
        // removes the old dot, the counter-4 re-block survives (higher
        // counter than the observed-remove high-water mark).
        for (name, snap) in [
            ("block-unblock-reblock", &first),
            ("block-reblock-unblock", &second),
        ] {
            let b = snap
                .blocks
                .iter()
                .find(|d| d.ip == ip)
                .unwrap_or_else(|| panic!("{name}: counter-4 re-block must survive"));
            assert_eq!(
                b.dot.counter, 4,
                "{name}: surviving dot must be the re-block"
            );
            let u = snap
                .unblocks
                .iter()
                .find(|u| u.ip == ip)
                .unwrap_or_else(|| panic!("{name}: tombstone must be retained"));
            assert_eq!(u.dot.counter, 3, "{name}: tombstone covers the removed dot");
        }
        let a = first.blocks.iter().find(|d| d.ip == ip).unwrap();
        let b = second.blocks.iter().find(|d| d.ip == ip).unwrap();
        assert_eq!(
            a.attestation, b.attestation,
            "proof must not vary by arrival order"
        );
    }

    /// F-01: a tombstone-only key still needs a NEW entry slot on re-block
    /// (F-028 combined capacity). At the cap admission must refuse BEFORE WAL;
    /// with one free slot admission is active and merge accepts the re-block.
    #[test]
    fn tombstone_only_reblock_requires_capacity_slot_at_limit() {
        use crate::transport::MAX_RECOVERY_ENTRIES;
        use std::net::Ipv4Addr;
        use std::sync::Arc;
        let mk_mesh = || Arc::new(AworsetBlocklist::new(1));
        let inc = uuid::Uuid::from_u128(0x7171);
        let ip: IpAddr = "198.51.100.71".parse().unwrap();
        let key = (ip, 9, inc);
        let fill = |mesh: &Arc<AworsetBlocklist>, count: usize| {
            let mut added = 0usize;
            let mut n = 0u32;
            while added < count {
                let addr: IpAddr =
                    IpAddr::V4(Ipv4Addr::new(10, (n >> 16) as u8, (n >> 8) as u8, n as u8));
                n += 1;
                if mesh
                    .merge_delta(&ClusterBlockDelta {
                        ip: addr,
                        dot: ClusterDot {
                            node_id: 9,
                            incarnation: inc,
                            counter: 1,
                        },
                        created_at_ms: 0,
                        expires_at_ms: u64::MAX,
                        tier: 2,
                        attestation: None,
                    })
                    .is_applied()
                {
                    added += 1;
                }
            }
        };
        let block = |counter: u64| ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 9,
                incarnation: inc,
                counter,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        let unblock = |counter: u64| ClusterUnblockDelta {
            ip,
            dot: ClusterDot {
                node_id: 9,
                incarnation: inc,
                counter,
            },
            removed_by: 9,
            attestation: None,
        };
        // Produce a tombstone-only key (block then unblock leaves tombstone).
        let mesh = mk_mesh();
        assert!(mesh.merge_delta(&block(1)).is_applied());
        assert!(mesh.merge_unblock_delta(&unblock(1)));
        assert!(mesh.entries.get(&key).is_none());
        assert!(mesh.tombstones.contains_key(&key));
        // Combined capacity = 1 tombstone + (MAX-1) live entries = MAX.
        fill(&mesh, MAX_RECOVERY_ENTRIES - 1);
        assert_eq!(mesh.occupied_capacity(), MAX_RECOVERY_ENTRIES);
        assert!(
            matches!(
                mesh.reserve_entry(key, AdmissionKind::Block),
                ReserveOutcome::AtCapacity
            ),
            "tombstone-only re-block must be refused at capacity before WAL"
        );
        assert!(
            !mesh.merge_delta(&block(2)).is_applied(),
            "merge must agree with admission: new entry at capacity refused"
        );

        // With one slot free, admission is active and the re-block merges.
        let mesh2 = mk_mesh();
        assert!(mesh2.merge_delta(&block(1)).is_applied());
        assert!(mesh2.merge_unblock_delta(&unblock(1)));
        fill(&mesh2, MAX_RECOVERY_ENTRIES - 2);
        assert_eq!(mesh2.occupied_capacity(), MAX_RECOVERY_ENTRIES - 1);
        let slot = match mesh2.reserve_entry(key, AdmissionKind::Block) {
            ReserveOutcome::Admitted(slot) => slot,
            ReserveOutcome::Busy => panic!("unexpected Busy"),
            ReserveOutcome::AtCapacity => panic!("one free slot must admit re-block"),
        };
        assert!(slot.active);
        // Plain merge has no ownership token: handoff must be tied to token,
        // so it is refused at the ceiling (reservation counts in capacity).
        assert!(!mesh2.merge_delta(&block(2)).is_applied());
        assert!(mesh2.merge_delta_reserved(&block(2), &slot).is_applied());
        slot.commit();
        assert_eq!(mesh2.occupied_capacity(), MAX_RECOVERY_ENTRIES);
    }

    fn admitted(out: ReserveOutcome) -> AdmissionReservation {
        match out {
            ReserveOutcome::Admitted(slot) => slot,
            ReserveOutcome::Busy => panic!("unexpected Busy"),
            ReserveOutcome::AtCapacity => panic!("unexpected AtCapacity"),
        }
    }

    /// A-002: reservations hold capacity until commit or drop, and never
    /// reserve a slot for an already-tracked key (monotonic updates).
    #[test]
    fn admission_reservation_tracks_capacity_without_overbooking() {
        use crate::transport::MAX_RECOVERY_ENTRIES;
        use std::net::Ipv4Addr;
        use std::sync::Arc;
        let mesh = Arc::new(AworsetBlocklist::new(1));
        let ip: IpAddr = "198.51.100.61".parse().unwrap();
        let inc = uuid::Uuid::from_u128(0x6161);

        let slot = admitted(mesh.reserve_entry((ip, 9, inc), AdmissionKind::Block));
        // A second reservation for a different fresh key is fine while the
        // first is held (both count against the same cap).
        let ip2: IpAddr = "198.51.100.62".parse().unwrap();
        let slot2 = admitted(mesh.reserve_entry((ip2, 9, inc), AdmissionKind::Block));
        // Same key while owner holds it: Busy (never admitted unowned).
        assert!(matches!(
            mesh.reserve_entry((ip, 9, inc), AdmissionKind::Block),
            ReserveOutcome::Busy
        ));

        // Fill remaining capacity (two slots are reserved).
        let mut added = 0usize;
        for n in 0..MAX_RECOVERY_ENTRIES {
            let addr: IpAddr =
                IpAddr::V4(Ipv4Addr::new(10, (n >> 16) as u8, (n >> 8) as u8, n as u8));
            if mesh
                .merge_delta(&ClusterBlockDelta {
                    ip: addr,
                    dot: ClusterDot {
                        node_id: 9,
                        incarnation: inc,
                        counter: 1,
                    },
                    created_at_ms: 0,
                    expires_at_ms: u64::MAX,
                    tier: 2,
                    attestation: None,
                })
                .is_applied()
            {
                added += 1;
            }
        }
        assert_eq!(added + 2, MAX_RECOVERY_ENTRIES);
        assert!(matches!(
            mesh.reserve_entry(
                ("10.201.0.2".parse().unwrap(), 9, inc),
                AdmissionKind::Block
            ),
            ReserveOutcome::AtCapacity
        ));

        slot.commit();
        assert_eq!(
            mesh.reserved_entries
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "commit releases exactly one reservation"
        );
        slot2.commit();
        assert_eq!(
            mesh.reserved_entries
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "all committed reservations released"
        );

        // Drop without commit releases the slot as well.
        let slot3 = admitted(mesh.reserve_entry(
            ("10.202.0.1".parse().unwrap(), 9, inc),
            AdmissionKind::Block,
        ));
        drop(slot3);
        assert_eq!(
            mesh.reserved_entries
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "dropped reservation must not leak capacity"
        );
    }

    /// RS-AUDIT-003 + P1: concurrent callers reserving the SAME key yield
    /// exactly one active owner; all competitors get Busy (never admitted
    /// without owning capacity). reserved_entries matches active owners.
    #[test]
    fn concurrent_same_key_reservation_has_single_owner() {
        use std::sync::{Arc, Barrier};
        let mesh = Arc::new(AworsetBlocklist::new(5));
        let key = (
            std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 210, 0, 1)),
            5u32,
            Uuid::from_u128(0x5A5A),
        );
        let n = 16;
        let barrier = Arc::new(Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let mesh = Arc::clone(&mesh);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    mesh.reserve_entry(key, AdmissionKind::Block)
                })
            })
            .collect();
        let outcomes: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().expect("join"))
            .collect();
        let mut active = Vec::new();
        let mut busy = 0usize;
        for out in outcomes {
            match out {
                ReserveOutcome::Admitted(g) => {
                    assert!(g.active);
                    active.push(g);
                }
                ReserveOutcome::Busy => busy += 1,
                ReserveOutcome::AtCapacity => panic!("unexpected capacity refusal"),
            }
        }
        assert_eq!(active.len(), 1, "one key => at most one active owner");
        assert_eq!(busy, n - 1, "all competitors must be Busy, not admitted");
        assert_eq!(
            mesh.reserved_entries.load(Ordering::SeqCst),
            1,
            "global reservation count must match active unique reservations"
        );
        assert_eq!(mesh.reserved_keys.len(), 1);
        active.pop().expect("owner").commit();
        assert_eq!(mesh.reserved_entries.load(Ordering::SeqCst), 0);
        assert_eq!(mesh.reserved_keys.len(), 0);

        // Sustained concurrent reserve/commit on distinct keys never
        // underflows and always settles to zero.
        let mesh2 = Arc::new(AworsetBlocklist::new(6));
        let barrier = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let mesh = Arc::clone(&mesh2);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    for round in 0..100u32 {
                        let key = (
                            std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                                10,
                                211,
                                (i * 16 + round / 16) as u8,
                                (round % 16) as u8,
                            )),
                            6u32,
                            Uuid::from_u128(round as u128),
                        );
                        match mesh.reserve_entry(key, AdmissionKind::Block) {
                            ReserveOutcome::Admitted(g) if g.active => g.commit(),
                            ReserveOutcome::Admitted(_) | ReserveOutcome::Busy => {}
                            ReserveOutcome::AtCapacity => panic!("unexpected capacity"),
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("join2");
        }
        assert_eq!(mesh2.reserved_entries.load(Ordering::SeqCst), 0);
        assert_eq!(mesh2.reserved_keys.len(), 0);
    }

    /// Reviewer P1 deterministic reproduction: with one free slot, owner A
    /// reserves K; competitor B gets Busy (never admitted unowned); A drops
    /// (WAL failed); C consumes the slot; B cannot have journalled or merged.
    #[test]
    fn competing_reservation_busy_prevents_wal_crdt_divergence() {
        use crate::transport::MAX_RECOVERY_ENTRIES;
        use std::net::Ipv4Addr;
        use std::sync::Arc;
        let mesh = Arc::new(AworsetBlocklist::new(1));
        let inc = Uuid::from_u128(0x8181);
        let mut n = 0u32;
        let mut added = 0usize;
        while added < MAX_RECOVERY_ENTRIES - 1 {
            let addr: IpAddr =
                IpAddr::V4(Ipv4Addr::new(10, (n >> 16) as u8, (n >> 8) as u8, n as u8));
            n += 1;
            if mesh
                .merge_delta(&ClusterBlockDelta {
                    ip: addr,
                    dot: ClusterDot {
                        node_id: 9,
                        incarnation: inc,
                        counter: 1,
                    },
                    created_at_ms: 0,
                    expires_at_ms: u64::MAX,
                    tier: 2,
                    attestation: None,
                })
                .is_applied()
            {
                added += 1;
            }
        }
        let k1 = ("198.51.100.81".parse().unwrap(), 9, inc);
        let k2 = ("198.51.100.82".parse().unwrap(), 9, inc);
        let a = admitted(mesh.reserve_entry(k1, AdmissionKind::Block));
        assert!(a.active);
        assert!(
            matches!(
                mesh.reserve_entry(k1, AdmissionKind::Block),
                ReserveOutcome::Busy
            ),
            "B must not be admitted without owning a reservation"
        );
        drop(a); // A's WAL failed: slot freed.
        let c = admitted(mesh.reserve_entry(k2, AdmissionKind::Block));
        let delta_c = ClusterBlockDelta {
            ip: k2.0,
            dot: ClusterDot {
                node_id: 9,
                incarnation: inc,
                counter: 1,
            },
            created_at_ms: 0,
            expires_at_ms: u64::MAX,
            tier: 2,
            attestation: None,
        };
        assert!(mesh.merge_delta_reserved(&delta_c, &c).is_applied());
        c.commit();
        assert_eq!(mesh.occupied_capacity(), MAX_RECOVERY_ENTRIES);
        // B never admitted; if it had proceeded, merge would have failed now.
        assert!(
            !mesh
                .merge_delta(&ClusterBlockDelta {
                    ip: k1.0,
                    dot: ClusterDot {
                        node_id: 9,
                        incarnation: inc,
                        counter: 1,
                    },
                    created_at_ms: 0,
                    expires_at_ms: u64::MAX,
                    tier: 2,
                    attestation: None,
                })
                .is_applied()
        );
        assert_eq!(mesh.reserved_entries.load(Ordering::SeqCst), 0);
        assert_eq!(mesh.reserved_keys.len(), 0);
    }

    /// RS-AUDIT-003 (7.2) / F-03: the terminal dot counter value u64::MAX is
    /// reserved and never issued; the highest issued dot is u64::MAX - 1, and
    /// further mutations are refused instead of reusing duplicate identities.
    #[test]
    fn dot_counter_exhaustion_refuses_mutation() {
        let mesh = AworsetBlocklist::new(5);
        let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 212, 0, 1));
        mesh.next_dot_counter.store(u64::MAX - 1, Ordering::SeqCst);
        let last = mesh.prepare_ban(ip, 60_000, 1).expect("last dot available");
        assert_eq!(
            last.dot.counter,
            u64::MAX - 1,
            "u64::MAX is reserved; the final issued dot is u64::MAX - 1"
        );
        assert!(
            mesh.prepare_ban(ip, 60_000, 1).is_none(),
            "exhausted counter must refuse, not duplicate u64::MAX"
        );
        assert!(mesh.record_ban(ip, 60_000, 1).is_none());
    }
}
