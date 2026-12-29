//! Mesh transport threat model (F55/#99):
//! - A compromised peer can only sign as ITSELF: identity is bound to the
//!   per-node Ed25519 key, never to a shared secret. Legacy shared-HMAC keys
//!   are rejected at bind.
//! - No Byzantine agreement: configured peers are mutually trusted at the
//!   authorization layer; a peer cannot forge another node's frames or ACKs.
//! - The wire is UNENCRYPTED (signing, not sealing) - deploy on a trusted L2
//!   or add an encrypted transport as a separate workstream.
//! - Recovery is bounded; a cursor may stay pinned under budget pressure
//!   rather than advancing over unverified state.
//! - Locks: on poison we take the inner guard and emit a structured warn
//!   (availability over strictness). Never replace with force-unwrap calls -
//!   a poisoned mutex must not abort the daemon.
use crate::aworset::PeerEpoch;
use crate::aworset::{AworsetBlocklist, AworsetSnapshot, ClusterBlockDelta, ClusterUnblockDelta};
use crate::condition_sync::{ConditionSyncPlanner, SyncCondition, SyncPolicy};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    future::Future,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as StdMutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Mutex, Semaphore, oneshot, watch},
    task::JoinSet,
    time::MissedTickBehavior,
};
use tracing::{debug, warn};

/// Domain-separation prefix for every mesh signature transcript (F55/#99).
/// Must not collide with any other subsystem's transcript prefix.
const SIG_DOMAIN: &str = "ramshield-mesh/1";
const MAX_FRAME: usize = 64 * 1024;
const MAX_CLOCK_SKEW_MS: u64 = 30_000;
const MAX_SYNC_FRAME_ENTRIES: usize = 16;
pub(crate) const MAX_RECOVERY_ENTRIES: usize = 65_536;
const MAX_RECOVERY_TOTAL_ENTRIES: usize = 65_536;
// A valid maximum snapshot is MAX_RECOVERY_ENTRIES / MAX_SYNC_FRAME_ENTRIES
// frames. Anything larger cannot describe a legal transfer and only reserves
// receiver memory (F-038).
const MAX_RECOVERY_FRAMES: usize = MAX_RECOVERY_ENTRIES.div_ceil(MAX_SYNC_FRAME_ENTRIES);
const MAX_RECOVERY_TOTAL_FRAMES: usize = MAX_RECOVERY_FRAMES;
const MAX_INCOMING_QUEUE: usize = 2048;
const MAX_PEER_READERS: usize = 256;
const MAX_READERS_PER_IP: usize = 4;
const MAX_CONFIGURED_PEERS: usize = 256;
const MAX_FRAME_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(60);
const MAX_PEER_WRITERS: usize = 64;
const MAX_PEER_WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_APPLICATION_ACK_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum MeshMutationKind {
    Block,
    Unblock,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplicatedMeshMutation {
    /// LSN in the sending node's WAL, not the origin node's CRDT counter.
    pub source_lsn: u64,
    pub origin_node_id: u32,
    pub origin_incarnation: String,
    pub origin_counter: u64,
    pub ip: IpAddr,
    pub action: MeshMutationKind,
    pub created_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub tier: u8,
    /// F-023: the node that performed an Unblock removal (the block dot's
    /// origin is origin_node_id). Legacy records read as 0.
    #[serde(default)]
    pub removed_by: u32,
    /// F-023: the origin/removal author's detached attestation. Unattested
    /// foreign-origin mutations are rejected on the wire (fail closed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MeshMessage {
    Block(ClusterBlockDelta),
    Unblock(ClusterUnblockDelta),
    Sync {
        blocks: Vec<ClusterBlockDelta>,
        unblocks: Vec<ClusterUnblockDelta>,
    },
    WalBatch {
        source_node_id: u32,
        start_lsn: u64,
        end_lsn: u64,
        mutations: Vec<ReplicatedMeshMutation>,
    },
}

/// A configured mesh peer: its node identity, its transport address, and the
/// peer's Ed25519 PUBLIC verification key (F55/#99).
///
/// Identity is authenticated with per-node asymmetric keys: each node holds
/// only its own private signing key; peers receive only the public key bound
/// to the configured node_id. A compromised peer therefore cannot sign
/// frames or ACKs for any other node. (Legacy shared-HMAC keys are rejected
/// at bind time: a verification key must be exactly 32 bytes.)
#[derive(Clone, PartialEq, Eq)]
pub struct MeshPeer {
    /// Stable node identity of the peer.
    pub node_id: u32,
    /// Address the peer listens on.
    pub address: SocketAddr,
    /// Peer's Ed25519 public verification key (32 bytes).
    pub auth_key: Vec<u8>,
}

impl fmt::Debug for MeshPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MeshPeer")
            .field("node_id", &self.node_id)
            .field("address", &self.address)
            .field("auth_key", &"<redacted>")
            .finish()
    }
}

impl MeshPeer {
    /// Configure a peer by node identity, address, and per-peer key.
    pub fn new(node_id: u32, address: SocketAddr, auth_key: Vec<u8>) -> Self {
        Self {
            node_id,
            address,
            auth_key,
        }
    }
}

/// Result of attempting to deliver a mesh message to one configured peer.
/// `Written` means the receiver returned an authenticated application ACK after
/// durable acceptance (or intentional stale/policy rejection), not just TCP write.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum WireMessage {
    Standard(MeshMessage),
    Recovery(RecoveryWireMessage),
}

impl From<MeshMessage> for WireMessage {
    fn from(message: MeshMessage) -> Self {
        Self::Standard(message)
    }
}

/// One tombstone acknowledgment carried by a recovery completion.
///
/// A list of entries, not a map: JSON object keys are strings, so a map
/// keyed by the peer node ID cannot be deserialized back into integer keys
/// (`serde_json` rejects `"7"` for a `u32` key), and a map has no stable
/// iteration order — the completion body is covered by the frame MAC, so
/// the sender and the receiver must serialize it identically. The list is
/// ordered by `peer_node_id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TombstoneAck {
    /// Node ID of the peer that acknowledged the tombstones.
    pub peer_node_id: u32,
    /// The peer's acknowledgment epoch.
    pub epoch: PeerEpoch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RecoveryWireMessage {
    Frame {
        generation: u64,
        recovery_id: uuid::Uuid,
        boundary_lsn: u64,
        snapshot_digest: String,
        frame_index: u32,
        frame_count: u32,
        blocks: Vec<ClusterBlockDelta>,
        unblocks: Vec<ClusterUnblockDelta>,
    },
    Complete {
        generation: u64,
        recovery_id: uuid::Uuid,
        boundary_lsn: u64,
        snapshot_digest: String,
        frame_count: u32,
        /// Tombstone acknowledgments from the recipient to the sender.
        /// One entry per peer, ordered by `peer_node_id`.
        tombstone_acks: Vec<TombstoneAck>,
    },
    /// Receiver-to-sender sequence resync request (F55/#99 F1): the receiver
    /// saw a sequence jump beyond `SEQ_MAX_JUMP` and asks the sender to move
    /// its per-peer counter into a fresh epoch. Authenticated like any frame;
    /// the worst a forged one can do is make the sender renumber its OWN
    /// counter towards the requester.
    Resync {
        observed_epoch: u64,
        observed_last: u64,
    },
}

#[derive(Debug, Clone)]
enum ReceivedRecovery {
    Frame {
        generation: u64,
        recovery_id: uuid::Uuid,
        boundary_lsn: u64,
        snapshot_digest: String,
        frame_index: u32,
        frame_count: u32,
    },
    Complete {
        generation: u64,
        recovery_id: uuid::Uuid,
        boundary_lsn: u64,
        snapshot_digest: String,
        frame_count: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerSendOutcome {
    Written,
    TimedOut,
    Cancelled,
    Failed { message: String },
}

/// Per-peer outcome from a mesh broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSendResult {
    pub peer: SocketAddr,
    pub outcome: PeerSendOutcome,
}

/// A broadcast is successful only for peers whose outcome is `Written`.
/// This requires the receiver's authenticated application acknowledgement.
#[must_use = "inspect per-peer mesh delivery outcomes"]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BroadcastReport {
    pub peers: Vec<PeerSendResult>,
    /// Tasks that terminated unexpectedly before returning a peer outcome.
    pub task_failures: usize,
}

impl BroadcastReport {
    pub fn written_count(&self) -> usize {
        self.peers
            .iter()
            .filter(|p| p.outcome == PeerSendOutcome::Written)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.peers.len().saturating_sub(self.written_count()) + self.task_failures
    }

    pub fn all_written(&self) -> bool {
        self.task_failures == 0
            && self
                .peers
                .iter()
                .all(|p| p.outcome == PeerSendOutcome::Written)
    }
}
/// Wire frame. The signature covers a domain-separated transcript binding
/// protocol domain, sender, RECIPIENT, message kind, freshness (ts+nonce),
/// monotonic per-peer sequence, and the exact body bytes (F55/#99).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Envelope {
    ts_ms: u64,
    /// Unique per frame (process-random). Combined with `seq` for freshness.
    nonce: u64,
    /// Monotonic per-sender sequence; receivers require strict increase.
    seq: u64,
    node_id: u32,
    /// Intended recipient node ID: a frame addressed elsewhere is refused
    /// (reflection + wrong-recipient defence).
    recipient: u32,
    /// Message kind tag, must match the body variant (kind-confusion defence).
    kind: String,
    body: WireMessage,
    /// Hex Ed25519 signature over the transcript (sender's private key).
    sig: String,
}
struct PeerSyncState {
    planner: ConditionSyncPlanner,
    recovery_snapshot: Option<Arc<AworsetSnapshot>>,
    delivery_failed: bool,
    generation: u64,
    recovery_boundary_lsn: Option<u64>,
    recovery_id: Option<uuid::Uuid>,
    completed_recovery: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct RecoveryProof {
    generation: u64,
    recovery_id: uuid::Uuid,
    boundary_lsn: u64,
    snapshot_digest: String,
    frame_count: u32,
    /// Receiver's local durable WAL cursor at recovery completion, when its
    /// WAL path exposes one (R1/#101). Snapshot-recovery receivers fsync the
    /// full snapshot instead and legitimately report None. Optional on the
    /// wire so older peers stay deserializable; the sender requires
    /// `>= boundary_lsn` whenever it is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receiver_ack_lsn: Option<u64>,
    /// Tombstone-coverage digest of the receiver's post-merge blocklist
    /// (R2/#101). Evidence only: sender tombstone state legitimately
    /// diverges (F-037), so the cursor gate stays on `snapshot_digest`.
    #[serde(default, skip_serializing_if = "str::is_empty")]
    tombstone_digest: String,
}

#[derive(Debug, Clone)]
struct RecoveryContext {
    generation: u64,
    recovery_id: uuid::Uuid,
    boundary_lsn: u64,
    /// Tombstone acknowledgment epochs published with the recovery completion.
    ///
    /// Ordered by `peer_node_id` for the same reason as the wire field: the
    /// list is part of the MAC-covered completion body.
    tombstone_acks: Vec<TombstoneAck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecoveryFramePayload {
    blocks: Vec<ClusterBlockDelta>,
    unblocks: Vec<ClusterUnblockDelta>,
}

struct RecoveryAssembly {
    generation: u64,
    recovery_id: uuid::Uuid,
    boundary_lsn: u64,
    snapshot_digest: String,
    frame_count: u32,
    frames: Vec<Option<RecoveryFramePayload>>,
    entry_count: usize,
    completed_proof: Option<RecoveryProof>,
}

#[derive(Debug, Clone)]
struct AckResponse {
    accepted: bool,
    ack_lsn: Option<u64>,
    recovery_proof: Option<RecoveryProof>,
}

struct IncomingFrame {
    sender_node_id: u32,
    message: MeshMessage,
    recovery: Option<ReceivedRecovery>,
    ack: oneshot::Sender<AckResponse>,
}

pub struct ReceivedMeshMessage {
    pub message: MeshMessage,
    sender_node_id: u32,
    recovery: Option<ReceivedRecovery>,
    blocklist: Arc<AworsetBlocklist>,
    receiver_recovery: Arc<StdMutex<HashMap<u32, RecoveryAssembly>>>,
    ack: Option<oneshot::Sender<AckResponse>>,
}

impl ReceivedMeshMessage {
    pub fn acknowledge(self, accepted: bool) {
        self.acknowledge_with_lsn(accepted, None);
    }

    /// Acknowledge after the accepted state has been durably appended to the
    /// receiver's WAL. The returned LSN is the actual local durable cursor.
    pub fn acknowledge_with_lsn(self, accepted: bool, ack_lsn: Option<u64>) {
        let recovery_durable = ack_lsn.is_some();
        self.acknowledge_inner(accepted, ack_lsn, recovery_durable);
    }

    /// Acknowledge after the accepted state has been durably persisted and
    /// applied when no local WAL LSN is available to report. This covers
    /// receiver-side WAL commits whose local cursor is not exposed here and
    /// fsynced snapshot recovery; it never invents an LSN.
    ///
    /// Call only after the application's durability boundary has been crossed.
    pub fn acknowledge_durable(self, accepted: bool) {
        let recovery_durable = self.recovery.is_some();
        self.acknowledge_inner(accepted, None, recovery_durable);
    }

    fn acknowledge_inner(mut self, accepted: bool, ack_lsn: Option<u64>, recovery_durable: bool) {
        // Recovery assembly and completion proofs represent state the receiver
        // must retain across restart. A WAL LSN or an explicit durable-snapshot
        // acknowledgement is required before the sender may accept the proof.
        let mut accepted = accepted && (self.recovery.is_none() || recovery_durable);
        let mut recovery_proof = None;
        match self.recovery.as_ref() {
            Some(ReceivedRecovery::Frame {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest,
                frame_index,
                frame_count,
            }) if accepted => {
                if let MeshMessage::Sync { blocks, unblocks } = &self.message {
                    let now = now_ms();
                    let crdt_applied = blocks.iter().all(|delta| {
                        delta.expires_at_ms <= now || !self.blocklist.needs_merge_delta(delta)
                    }) && unblocks
                        .iter()
                        .all(|delta| !self.blocklist.needs_merge_unblock(delta));
                    accepted = crdt_applied
                        && record_recovery_frame(
                            &self.receiver_recovery,
                            self.sender_node_id,
                            *generation,
                            *recovery_id,
                            *boundary_lsn,
                            snapshot_digest,
                            *frame_index,
                            *frame_count,
                            blocks,
                            unblocks,
                        );
                } else {
                    accepted = false;
                }
            }
            Some(ReceivedRecovery::Complete {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest,
                frame_count,
            }) if accepted => {
                // R1/#101: the receiver's durable WAL cursor (when its WAL
                // path exposes one) is bound into the proof so the sender can
                // verify the acknowledgment covers the recovery boundary.
                // R2/#101: the tombstone-coverage digest is taken from the
                // receiver's actual post-merge blocklist, not the frame
                // assembly (which carries no tombstone fields).
                let receiver_tombstones = self.blocklist.export_snapshot();
                recovery_proof = complete_recovery(
                    &self.receiver_recovery,
                    self.sender_node_id,
                    *generation,
                    *recovery_id,
                    *boundary_lsn,
                    snapshot_digest,
                    *frame_count,
                    ack_lsn,
                    &receiver_tombstones,
                );
                accepted = recovery_proof.is_some();
            }
            _ => {}
        }
        if let Some(ack) = self.ack.take() {
            let _ = ack.send(AckResponse {
                accepted,
                ack_lsn: if accepted { ack_lsn } else { None },
                recovery_proof: if accepted { recovery_proof } else { None },
            });
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AckEnvelope {
    ts_ms: u64,
    /// Echo of the request nonce, so a captured ACK cannot be replayed to
    /// satisfy an application acknowledgement either.
    #[serde(default)]
    nonce: u64,
    /// Monotonic per-sender sequence (transcript-bound like data frames).
    #[serde(default)]
    seq: u64,
    node_id: u32,
    /// Intended recipient (the node whose request is being answered).
    #[serde(default)]
    recipient: u32,
    accepted: bool,
    ack_lsn: Option<u64>,
    #[serde(default)]
    recovery_proof: Option<RecoveryProof>,
    /// Hex Ed25519 signature by the ACKing node's own private key.
    sig: String,
}

#[allow(clippy::too_many_arguments)]
fn record_recovery_frame(
    sessions: &Arc<StdMutex<HashMap<u32, RecoveryAssembly>>>,
    sender_node_id: u32,
    generation: u64,
    recovery_id: uuid::Uuid,
    boundary_lsn: u64,
    snapshot_digest: &str,
    frame_index: u32,
    frame_count: u32,
    blocks: &[ClusterBlockDelta],
    unblocks: &[ClusterUnblockDelta],
) -> bool {
    let mut sessions = sessions.lock().unwrap_or_else(|error| error.into_inner());
    let index = frame_index as usize;
    let frame_count_usize = frame_count as usize;
    let payload = RecoveryFramePayload {
        blocks: blocks.to_vec(),
        unblocks: unblocks.to_vec(),
    };
    let added = blocks.len().saturating_add(unblocks.len());
    let total_entries: usize = sessions.values().map(|session| session.entry_count).sum();
    // Count RECEIVED frames, not declared slots: a peer that sends one frame
    // declaring a large transfer must not reserve the global frame budget
    // (F-038).
    let total_frames: usize = sessions
        .values()
        .map(|session| session.frames.iter().filter(|slot| slot.is_some()).count())
        .sum();

    if let Some(current) = sessions.get_mut(&sender_node_id) {
        if current.generation == generation && current.recovery_id == recovery_id {
            if current.boundary_lsn != boundary_lsn
                || current.snapshot_digest != snapshot_digest
                || current.frame_count != frame_count
            {
                return false;
            }
            if current.completed_proof.is_some() {
                // Completed session: frames were cleared after the proof was
                // produced. Accept an in-range frame replay idempotently so a
                // lost or timed-out Complete ACK cannot wedge the recovery
                // retry cycle (review lane N6): the retried frame is
                // acknowledged, the retry reaches Complete, and the retained
                // proof replays unchanged.
                return index < frame_count_usize;
            }
            if index >= current.frames.len() {
                return false;
            }
            if let Some(existing) = current.frames[index].as_ref() {
                return existing == &payload;
            }
            if current.entry_count.saturating_add(added) > MAX_RECOVERY_ENTRIES
                || total_entries.saturating_add(added) > MAX_RECOVERY_TOTAL_ENTRIES
                || total_frames.saturating_add(1) > MAX_RECOVERY_TOTAL_FRAMES
            {
                return false;
            }
            current.frames[index] = Some(payload);
            current.entry_count += added;
            return true;
        }
        if generation <= current.generation
            || boundary_lsn < current.boundary_lsn
            || frame_index != 0
        {
            return false;
        }
    } else if frame_index != 0 || sessions.len() >= MAX_CONFIGURED_PEERS {
        return false;
    }

    let old_entries = sessions
        .get(&sender_node_id)
        .map(|s| s.entry_count)
        .unwrap_or(0);
    let old_frames = sessions
        .get(&sender_node_id)
        .map(|s| s.frames.iter().filter(|slot| slot.is_some()).count())
        .unwrap_or(0);
    if total_entries
        .saturating_sub(old_entries)
        .saturating_add(added)
        > MAX_RECOVERY_TOTAL_ENTRIES
        || total_frames.saturating_sub(old_frames).saturating_add(1) > MAX_RECOVERY_TOTAL_FRAMES
    {
        return false;
    }
    let mut frames = vec![None; frame_count_usize];
    frames[index] = Some(payload);
    sessions.insert(
        sender_node_id,
        RecoveryAssembly {
            generation,
            recovery_id,
            boundary_lsn,
            snapshot_digest: snapshot_digest.to_owned(),
            frame_count,
            frames,
            entry_count: added,
            completed_proof: None,
        },
    );
    true
}

#[allow(clippy::too_many_arguments)] // mirrors the Complete variant's field list
fn complete_recovery(
    sessions: &Arc<StdMutex<HashMap<u32, RecoveryAssembly>>>,
    sender_node_id: u32,
    generation: u64,
    recovery_id: uuid::Uuid,
    boundary_lsn: u64,
    snapshot_digest: &str,
    frame_count: u32,
    receiver_ack_lsn: Option<u64>,
    receiver_tombstones: &AworsetSnapshot,
) -> Option<RecoveryProof> {
    let mut sessions = sessions.lock().unwrap_or_else(|error| error.into_inner());
    let session = sessions.get_mut(&sender_node_id)?;
    if session.generation != generation
        || session.recovery_id != recovery_id
        || session.boundary_lsn != boundary_lsn
        || session.snapshot_digest != snapshot_digest
        || session.frame_count != frame_count
    {
        return None;
    }
    if let Some(proof) = session.completed_proof.as_ref() {
        return Some(proof.clone());
    }
    if session.frames.iter().any(Option::is_none) {
        return None;
    }
    let mut snapshot = AworsetSnapshot::default();
    for frame in session.frames.iter().flatten() {
        snapshot.blocks.extend(frame.blocks.iter().cloned());
        snapshot.unblocks.extend(frame.unblocks.iter().cloned());
    }
    let snapshot = canonical_snapshot(snapshot).ok()?;
    let digest = canonical_snapshot_digest(&snapshot).ok()?;
    if digest != snapshot_digest {
        return None;
    }
    let proof = RecoveryProof {
        generation,
        recovery_id,
        boundary_lsn,
        snapshot_digest: digest,
        frame_count,
        receiver_ack_lsn,
        // ponytail: serde failure here is unreachable for this projection;
        // empty string = "not attested", which the gate treats as absent.
        tombstone_digest: canonical_tombstone_digest(receiver_tombstones).unwrap_or_default(),
    };
    session.completed_proof = Some(proof.clone());
    // F57-N3: a completed session's frames no longer count against the global
    // recovery budget. Without this refund, every completed recovery left its
    // entry_count charged forever and MAX_RECOVERY_TOTAL_ENTRIES became a
    // permanent leak. The completed_proof is retained so a replayed Complete
    // still returns the same proof (idempotent, checked above).
    session.entry_count = 0;
    session.frames.clear();
    session.frames.shrink_to_fit();
    Some(proof)
}

/// Persisted mesh sequence state (MESH-06/F4 + ACK gate). `ack` is Option so
/// the legacy bare-map upgrade path stays deserializable.
#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedSeqState {
    recv: HashMap<u32, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ack: Option<HashMap<u32, u64>>,
}

#[derive(Clone)]
pub struct MeshHandle {
    node_id: u32,
    /// The address the listener actually bound (resolves `:0` to the kernel-
    /// assigned port). Captured at bind time because the listener is moved into
    /// the accept task; exposed via `local_addr()`.
    local_addr: SocketAddr,
    blocklist: Arc<AworsetBlocklist>,
    peers: Arc<Vec<MeshPeer>>,
    /// Ed25519 PUBLIC verification key of each configured peer, keyed by peer
    /// node ID (F55/#99): identity is bound to the key, not to a shared secret.
    trusted_keys: Arc<HashMap<u32, VerifyingKey>>,
    /// Local node's private Ed25519 signing key. Never leaves this process.
    signing: Arc<SigningKey>,
    /// Monotonic per-destination frame sequence (transcript-bound).
    send_seq: Arc<StdMutex<HashMap<u32, u64>>>,
    /// Per-peer epoch bump (MESH-08): epochs derive from boot time and only
    /// move forward; a resync request raises this peer's epoch past the
    /// receiver's observed epoch without a restart.
    send_epoch_bump: Arc<StdMutex<HashMap<u32, u64>>>,
    /// Highest sequence accepted per sender; strict increase required within
    /// an epoch, rebase on epoch change (F55/#99 F2).
    recv_seq: Arc<StdMutex<HashMap<u32, u64>>>,
    /// Highest application-ACK sequence accepted per peer; strictly
    /// increasing, so a captured old ACK can never be reused (F55/#99 F6).
    ack_seq_seen: Arc<StdMutex<HashMap<u32, u64>>>,
    /// Last resync request time per peer; paces the F1 resync path.
    resync_sent: Arc<StdMutex<HashMap<u32, Instant>>>,
    /// Optional path for the persisted receive-sequence state (F55/#99 F4).
    /// When set, the per-peer last-accepted sequence survives restarts, so a
    /// captured frame cannot be replayed after this node reboots.
    seq_state_path: Option<PathBuf>,
    incoming: Arc<Mutex<VecDeque<IncomingFrame>>>,
    readers: Arc<Semaphore>,
    /// ponytail: one global map, per-IP semaphores if fairness matters.
    reader_ips: Arc<StdMutex<HashMap<IpAddr, usize>>>,
    writers: Arc<Semaphore>,
    shutdown_tx: watch::Sender<bool>,
    sync_states: Arc<Mutex<HashMap<SocketAddr, PeerSyncState>>>,
    receiver_recovery: Arc<StdMutex<HashMap<u32, RecoveryAssembly>>>,
    /// Nonces already accepted from each peer, so a captured frame cannot be
    /// replayed inside the clock-skew window.
    replay_cache: Arc<Mutex<ReplayCache>>,
    sync_epoch: Instant,
}

impl MeshHandle {
    pub async fn bind(
        node_id: u32,
        blocklist: Arc<AworsetBlocklist>,
        listen: SocketAddr,
        peers: Vec<MeshPeer>,
        signing_key: Vec<u8>,
    ) -> std::io::Result<Self> {
        Self::bind_persistent(node_id, blocklist, listen, peers, signing_key, None).await
    }

    /// Bind with persisted receive-sequence state (F55/#99 F4): the per-peer
    /// last-accepted sequence survives restarts at `seq_state_path`, closing
    /// the post-restart replay window.
    pub async fn bind_persistent(
        node_id: u32,
        blocklist: Arc<AworsetBlocklist>,
        listen: SocketAddr,
        peers: Vec<MeshPeer>,
        signing_key: Vec<u8>,
        seq_state_path: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(listen).await?;
        Self::bind_from_listener_with_state(
            node_id,
            blocklist,
            listener,
            peers,
            signing_key,
            seq_state_path,
        )
        .await
    }

    /// Construct a handle on an already-bound listener. The caller keeps
    /// ownership of the socket, so a reserved port is never released between
    /// allocation and bind (used by the fault-injection harness to hand the
    /// receiver's socket across the process boundary).
    pub async fn bind_from_listener(
        node_id: u32,
        blocklist: Arc<AworsetBlocklist>,
        listener: TcpListener,
        peers: Vec<MeshPeer>,
        signing_key: Vec<u8>,
    ) -> std::io::Result<Self> {
        Self::bind_from_listener_with_state(node_id, blocklist, listener, peers, signing_key, None)
            .await
    }

    /// Like `bind_from_listener`, with persisted receive-sequence state
    /// (F55/#99 F4).
    pub async fn bind_from_listener_with_state(
        node_id: u32,
        blocklist: Arc<AworsetBlocklist>,
        listener: TcpListener,
        peers: Vec<MeshPeer>,
        signing_key: Vec<u8>,
        seq_state_path: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        validate_bind_args(node_id, &peers, &signing_key)?;
        let replay_cache: Arc<Mutex<ReplayCache>> = Arc::new(Mutex::new(ReplayCache::default()));
        let signing = SigningKey::from_bytes(signing_key.as_slice().try_into().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid mesh signing key")
        })?);
        let trusted_keys: HashMap<u32, VerifyingKey> = peers
            .iter()
            .map(|peer| {
                let vk = VerifyingKey::from_bytes(peer.auth_key.as_slice().try_into().map_err(
                    |_| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!("invalid Ed25519 verification key for peer {}", peer.node_id),
                        )
                    },
                )?)
                .map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("invalid Ed25519 verification key for peer {}", peer.node_id),
                    )
                })?;
                Ok((peer.node_id, vk))
            })
            .collect::<std::io::Result<HashMap<_, _>>>()?;
        // Tombstone collection waits for an acknowledgment from every
        // configured peer, so the blocklist must know the peer set.
        blocklist.set_expected_peers(peers.iter().map(|peer| peer.node_id));
        let sync_states = peers
            .iter()
            .map(|peer| {
                ConditionSyncPlanner::new(SyncPolicy::default())
                    .map(|planner| {
                        (
                            peer.address,
                            PeerSyncState {
                                planner,
                                recovery_snapshot: None,
                                delivery_failed: false,
                                generation: now_ms(),
                                recovery_boundary_lsn: None,
                                recovery_id: None,
                                completed_recovery: None,
                            },
                        )
                    })
                    .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))
            })
            .collect::<std::io::Result<HashMap<_, _>>>()?;
        let local_addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (loaded_recv, loaded_ack) = match &seq_state_path {
            // MESH-06: fail closed — a corrupt existing state file aborts bind
            // instead of silently resetting replay protection.
            Some(path) => Self::load_seq_state(path)?,
            None => (HashMap::new(), HashMap::new()),
        };
        let recv_seq = Arc::new(StdMutex::new(loaded_recv));
        let handle = Self {
            node_id,
            blocklist,
            peers: Arc::new(peers),
            trusted_keys: Arc::new(trusted_keys),
            signing: Arc::new(signing),
            send_seq: Arc::new(StdMutex::new(HashMap::new())),
            send_epoch_bump: Arc::new(StdMutex::new(HashMap::new())),
            recv_seq,
            ack_seq_seen: Arc::new(StdMutex::new(loaded_ack)),
            resync_sent: Arc::new(StdMutex::new(HashMap::new())),
            seq_state_path,
            incoming: Arc::new(Mutex::new(VecDeque::new())),
            readers: Arc::new(Semaphore::new(MAX_PEER_READERS)),
            reader_ips: Arc::new(StdMutex::new(HashMap::new())),
            writers: Arc::new(Semaphore::new(MAX_PEER_WRITERS)),
            shutdown_tx,
            sync_states: Arc::new(Mutex::new(sync_states)),
            receiver_recovery: Arc::new(StdMutex::new(HashMap::new())),
            replay_cache,
            sync_epoch: Instant::now(),
            local_addr,
        };
        let accept_handle = handle.clone();
        let mut listener_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = listener_shutdown.changed() => {
                        if changed.is_err() || *listener_shutdown.borrow_and_update() {
                            break;
                        }
                    }
                    accepted = listener.accept() => match accepted {
                        Ok((stream, peer)) => {
                            let h = accept_handle.clone();
                            let ip = peer.ip();
                            if !h.try_reserve_reader(ip) {
                                continue;
                            }
                            let Ok(permit) = h.readers.clone().try_acquire_owned() else {
                                h.release_reader(ip);
                                continue;
                            };
                            tokio::spawn(async move {
                                h.read_stream(stream).await;
                                drop(permit);
                                h.release_reader(ip);
                            });
                        }
                        Err(error) => {
                            warn!(error = %error, "mesh listener stopped");
                            break;
                        }
                    }
                }
            }
        });
        let sync_handle = handle.clone();
        let mut sync_shutdown = shutdown_rx;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(25));
            tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut maintenance_tick = tokio::time::interval(MAINTENANCE_INTERVAL);
            maintenance_tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => sync_handle.broadcast_sync().await,
                    _ = maintenance_tick.tick() => sync_handle.blocklist.maintenance(now_ms()),
                    changed = sync_shutdown.changed() => {
                        if changed.is_err() || *sync_shutdown.borrow_and_update() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(handle)
    }
    /// The address this handle's listener actually bound. Resolves a `:0`
    /// listen request to the kernel-assigned port.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signal all mesh-owned background tasks to stop. Reader tasks also select
    /// on this signal; outbound sends are bounded by their deadline.
    pub fn shutdown(&self) {
        self.shutdown_tx.send_replace(true);
    }

    /// Reserve one reader slot for `ip`. Excess connections are dropped
    /// before they can hold a global reader permit or start a task.
    /// F-023: verify that every operation in a message is either authored by
    /// the authenticated envelope sender or carries a valid author attestation.
    /// See `deltas_attested` for the per-delta rules; WalBatch mutations are
    /// checked per mutation keyed by origin / removed_by.
    fn origins_attested(&self, sender_node_id: u32, message: &MeshMessage) -> bool {
        match message {
            MeshMessage::Block(d) => {
                self.deltas_attested(sender_node_id, std::slice::from_ref(d), &[])
            }
            MeshMessage::Unblock(d) => {
                self.deltas_attested(sender_node_id, &[], std::slice::from_ref(d))
            }
            MeshMessage::Sync { blocks, unblocks } => {
                self.deltas_attested(sender_node_id, blocks, unblocks)
            }
            MeshMessage::WalBatch { mutations, .. } => {
                let mutation_ok = |m: &ReplicatedMeshMutation| -> bool {
                    let Ok(incarnation) = uuid::Uuid::parse_str(&m.origin_incarnation) else {
                        return false;
                    };
                    let dot = crate::aworset::ClusterDot {
                        node_id: m.origin_node_id,
                        incarnation,
                        counter: m.origin_counter,
                    };
                    match m.action {
                        MeshMutationKind::Block => {
                            if m.origin_node_id == sender_node_id {
                                return true;
                            }
                            let Some(vk) = self.vk_of(m.origin_node_id) else {
                                return false;
                            };
                            let delta = ClusterBlockDelta {
                                ip: m.ip,
                                dot,
                                created_at_ms: m.created_at_ms,
                                expires_at_ms: m.expires_at_ms.unwrap_or(u64::MAX),
                                tier: m.tier,
                                attestation: m.attestation.clone(),
                            };
                            crate::attest::verify_block(
                                &vk,
                                &delta,
                                delta.attestation.as_deref().unwrap_or_default(),
                            )
                        }
                        MeshMutationKind::Unblock => {
                            if m.removed_by == sender_node_id {
                                return true;
                            }
                            if m.removed_by == 0
                                && m.attestation.is_none()
                                && m.origin_node_id == sender_node_id
                            {
                                return true; // legacy, first-party WAL mutation
                            }
                            let Some(vk) = self.vk_of(m.removed_by) else {
                                return false;
                            };
                            let delta = ClusterUnblockDelta {
                                ip: m.ip,
                                dot,
                                removed_by: m.removed_by,
                                attestation: m.attestation.clone(),
                            };
                            crate::attest::verify_unblock(
                                &vk,
                                m.removed_by,
                                &delta,
                                delta.attestation.as_deref().unwrap_or_default(),
                            )
                        }
                    }
                };
                mutations.iter().all(mutation_ok)
            }
        }
    }

    /// F-023: verifying key for a node id — this node's own key or a
    /// configured peer's; `None` for any unknown node (cannot attest).
    fn vk_of(&self, id: u32) -> Option<VerifyingKey> {
        if id == self.node_id {
            Some(self.signing.verifying_key())
        } else {
            self.trusted_keys.get(&id).cloned()
        }
    }

    /// F-023: every foreign-origin delta must carry its author's attestation;
    /// sender-authored deltas are authenticated by the envelope.
    fn deltas_attested(
        &self,
        sender_node_id: u32,
        blocks: &[ClusterBlockDelta],
        unblocks: &[ClusterUnblockDelta],
    ) -> bool {
        let block_ok = |delta: &ClusterBlockDelta| -> bool {
            if delta.dot.node_id == sender_node_id {
                return true;
            }
            let Some(vk) = self.vk_of(delta.dot.node_id) else {
                return false;
            };
            crate::attest::verify_block(
                &vk,
                delta,
                delta.attestation.as_deref().unwrap_or_default(),
            )
        };
        let unblock_ok = |delta: &ClusterUnblockDelta| -> bool {
            // F-023: an Unblock is authored by its REMOVER. If the remover is
            // the envelope sender, the frame signature binds it. A legacy
            // pre-attestation tombstone (removed_by 0, no proof) is accepted
            // as part of an authenticated frame during the migration window.
            // Any other claimed remover (a relayed third-party removal, or
            // the attacker claiming THIS node removed) must carry that
            // remover's attestation.
            if delta.removed_by == sender_node_id {
                return true;
            }
            if delta.removed_by == 0
                && delta.attestation.is_none()
                && delta.dot.node_id == sender_node_id
            {
                // Legacy tombstone (pre-attestation) for the SENDER's own dot:
                // first-party removal, already sender-authoritative. A legacy
                // tombstone claiming a FOREIGN dot cannot be attributed and is
                // rejected.
                return true;
            }
            let Some(vk) = self.vk_of(delta.removed_by) else {
                return false;
            };
            crate::attest::verify_unblock(
                &vk,
                delta.removed_by,
                delta,
                delta.attestation.as_deref().unwrap_or_default(),
            )
        };
        blocks.iter().all(block_ok) && unblocks.iter().all(unblock_ok)
    }

    fn try_reserve_reader(&self, ip: IpAddr) -> bool {
        let mut ips = self.reader_ips.lock().unwrap_or_else(|e| e.into_inner());
        // Fold IPv4-mapped IPv6 into its v4 address so a dual-stack peer
        // cannot split its per-IP reader allowance across two buckets.
        let count = ips.entry(ramshield_types::canonical_ip(ip)).or_insert(0);
        if *count >= MAX_READERS_PER_IP {
            return false;
        }
        *count += 1;
        true
    }

    fn release_reader(&self, ip: IpAddr) {
        let mut ips = self.reader_ips.lock().unwrap_or_else(|e| e.into_inner());
        // F-021: canonicalize like try_reserve_reader does. Releasing the raw
        // IPv4-mapped IPv6 address missed the canonical bucket and leaked the
        // reservation forever.
        let ip = ramshield_types::canonical_ip(ip);
        let empty = match ips.get_mut(&ip) {
            Some(count) if *count > 0 => {
                *count -= 1;
                *count == 0
            }
            Some(_) | None => false,
        };
        if empty {
            ips.remove(&ip);
        }
    }

    /// Local node identity carried by authenticated WAL batches.
    pub fn node_id(&self) -> u32 {
        self.node_id
    }

    /// Configured replication targets.
    pub fn peers(&self) -> Vec<SocketAddr> {
        self.peers.iter().map(|peer| peer.address).collect()
    }

    /// Resolve the configured peer behind an address, if any.
    fn peer_by_address(&self, address: SocketAddr) -> Option<&MeshPeer> {
        self.peers.iter().find(|peer| peer.address == address)
    }

    pub async fn request_full_sync(
        &self,
        peer: SocketAddr,
        boundary_lsn: u64,
        snapshot: AworsetSnapshot,
    ) {
        // F-020: 16 entries per frame plus ONE authenticated Complete frame,
        // and the receiver's replay cache holds MAX_REPLAY_CACHE nonces per
        // peer. Cap the snapshot so the completion frame always fits.
        let max_snapshot = recovery_snapshot_cap();
        if snapshot
            .blocks
            .len()
            .saturating_add(snapshot.unblocks.len())
            > max_snapshot
        {
            warn!(peer = %peer, max_entries = max_snapshot, "recovery snapshot exceeds bounded protocol limit; cursor remains pinned");
            return;
        }
        let snapshot = match canonical_snapshot(snapshot) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                warn!(peer = %peer, error, "invalid recovery snapshot");
                return;
            }
        };
        let now = self.sync_epoch.elapsed();
        let incoming = snapshot_bytes(&snapshot);
        let mut states = self.sync_states.lock().await;
        // AUD-016: per-peer entry caps are insufficient. A fleet-wide
        // recovery must also fit one fixed aggregate byte budget, or
        // MAX_CONFIGURED_PEERS peers pinning maximum snapshots exhausts
        // memory. Exclude the target peer's own slot: it is replaced below.
        let retained: usize = states
            .iter()
            .filter(|(addr, _)| **addr != peer)
            .filter_map(|(_, state)| state.recovery_snapshot.as_deref())
            .map(snapshot_bytes)
            .fold(0, usize::saturating_add);
        if retained.saturating_add(incoming) > MAX_RECOVERY_SNAPSHOT_BYTES {
            warn!(
                peer = %peer,
                retained,
                incoming,
                budget = MAX_RECOVERY_SNAPSHOT_BYTES,
                "aggregate recovery snapshot budget exhausted; cursor remains pinned"
            );
            return;
        }
        if let Some(state) = states.get_mut(&peer)
            && state.recovery_boundary_lsn.is_none()
            && state.completed_recovery.is_none()
        {
            let Some(generation) = state.generation.checked_add(1) else {
                warn!(peer = %peer, "recovery generation overflow; refusing reuse");
                return;
            };
            state.generation = generation;
            state.recovery_id = Some(uuid::Uuid::new_v4());
            state.recovery_snapshot = Some(Arc::new(snapshot));
            state.recovery_boundary_lsn = Some(boundary_lsn);
            state.planner.condition(SyncCondition::LocalMutation, now);
        }
    }

    pub async fn recovery_completion_pending(&self, peer: SocketAddr) -> bool {
        self.sync_states
            .lock()
            .await
            .get(&peer)
            .is_some_and(|state| {
                state.recovery_boundary_lsn.is_some() || state.completed_recovery.is_some()
            })
    }

    pub async fn completed_recovery(&self, peer: SocketAddr) -> Option<(u64, u64)> {
        self.sync_states
            .lock()
            .await
            .get(&peer)
            .and_then(|state| state.completed_recovery)
    }

    pub async fn acknowledge_recovery_cursor(
        &self,
        peer: SocketAddr,
        generation: u64,
        boundary_lsn: u64,
    ) {
        let mut states = self.sync_states.lock().await;
        if let Some(state) = states.get_mut(&peer)
            && state.completed_recovery == Some((generation, boundary_lsn))
        {
            state.completed_recovery = None;
        }
    }

    /// Send a WAL batch and return the sender-local LSN durably acknowledged
    /// by the receiver.
    pub async fn send_wal_batch(
        &self,
        peer: SocketAddr,
        body: MeshMessage,
    ) -> std::io::Result<Option<u64>> {
        let _permit = self
            .writers
            .clone()
            .acquire_owned()
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let response = tokio::time::timeout(MAX_PEER_WRITE_TIMEOUT, self.send_to_ack(peer, body))
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "mesh WAL batch ACK timed out")
            })??;
        Ok(response.ack_lsn)
    }

    /// Send to configured peers and return one explicit outcome per peer.
    ///
    /// A `Written` result now means the peer returned an authenticated
    /// application ACK after processing the frame. Concurrency is bounded
    /// before each task is spawned.
    pub async fn broadcast(&self, body: MeshMessage) -> BroadcastReport {
        self.mark_all_sync(SyncCondition::LocalMutation).await;
        let mut tasks = JoinSet::new();
        let mut report = BroadcastReport::default();

        for peer in self.peers.iter().map(|peer| peer.address) {
            let permit = match self.writers.clone().acquire_owned().await {
                Ok(permit) => permit,
                Err(error) => {
                    report.peers.push(PeerSendResult {
                        peer,
                        outcome: PeerSendOutcome::Failed {
                            message: format!("outbound semaphore unavailable: {error}"),
                        },
                    });
                    continue;
                }
            };
            let handle = self.clone();
            let message = body.clone();
            tasks.spawn(async move {
                let _permit = permit;
                let mut shutdown = handle.shutdown_tx.subscribe();
                if *shutdown.borrow() {
                    return (peer, PeerSendOutcome::Cancelled);
                }
                let outcome = tokio::select! {
                    result = with_timeout(MAX_PEER_WRITE_TIMEOUT, handle.send_to(peer, message)) => {
                        match result {
                            Ok(()) => PeerSendOutcome::Written,
                            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                                PeerSendOutcome::TimedOut
                            }
                            Err(error) => PeerSendOutcome::Failed {
                                message: error.to_string(),
                            },
                        }
                    }
                    _ = shutdown.changed() => PeerSendOutcome::Cancelled,
                };
                (peer, outcome)
            });
        }

        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((peer, outcome)) => {
                    match &outcome {
                        PeerSendOutcome::Written => {
                            self.note_peer_success(peer).await;
                        }
                        PeerSendOutcome::TimedOut => {
                            self.condition_peer(peer, SyncCondition::DeliveryFailed)
                                .await;
                            warn!(peer = %peer, "mesh outbound send timed out");
                        }
                        PeerSendOutcome::Cancelled => {
                            self.condition_peer(peer, SyncCondition::DeliveryFailed)
                                .await;
                            debug!(peer = %peer, "mesh outbound send cancelled");
                        }
                        PeerSendOutcome::Failed { message } => {
                            self.condition_peer(peer, SyncCondition::DeliveryFailed)
                                .await;
                            warn!(peer = %peer, error = %message, "mesh outbound send failed");
                        }
                    }
                    report.peers.push(PeerSendResult { peer, outcome });
                }
                Err(error) => {
                    report.task_failures += 1;
                    warn!(error = %error, "mesh outbound task failed before reporting an outcome");
                }
            }
        }

        report
    }
    /// Legacy drain API. Dropping each acknowledgement responder causes the
    /// sender to retry; production application code should use drain_with_ack.
    pub async fn drain(&self) -> Vec<MeshMessage> {
        let mut q = self.incoming.lock().await;
        q.drain(..).map(|frame| frame.message).collect()
    }

    /// Drain incoming frames while retaining their acknowledgement handles.
    /// A frame is not considered delivered until the caller acknowledges after
    /// durable application.
    pub async fn drain_with_ack(&self) -> Vec<ReceivedMeshMessage> {
        let mut q = self.incoming.lock().await;
        q.drain(..)
            .map(|frame| ReceivedMeshMessage {
                message: frame.message,
                sender_node_id: frame.sender_node_id,
                recovery: frame.recovery,
                blocklist: self.blocklist.clone(),
                receiver_recovery: self.receiver_recovery.clone(),
                ack: Some(frame.ack),
            })
            .collect()
    }

    /// Call after drained remote messages have actually been merged into the
    /// local CRDT. Draining alone is not treated as application success.
    pub async fn notify_remote_state_applied(&self) {
        self.mark_all_sync(SyncCondition::RemoteStateApplied).await;
    }

    async fn mark_all_sync(&self, condition: SyncCondition) {
        let now = self.sync_epoch.elapsed();
        let mut states = self.sync_states.lock().await;
        for state in states.values_mut() {
            state.planner.condition(condition, now);
        }
    }

    async fn condition_peer(&self, peer: SocketAddr, condition: SyncCondition) {
        let now = self.sync_epoch.elapsed();
        if let Some(state) = self.sync_states.lock().await.get_mut(&peer) {
            if condition == SyncCondition::DeliveryFailed {
                state.delivery_failed = true;
            }
            state.planner.condition(condition, now);
        }
    }

    async fn note_peer_success(&self, peer: SocketAddr) {
        let now = self.sync_epoch.elapsed();
        let mut states = self.sync_states.lock().await;
        match states.get_mut(&peer) {
            Some(state) if state.delivery_failed => {
                state.delivery_failed = false;
                state.planner.condition(SyncCondition::PeerReconnected, now);
            }
            _ => {}
        }
    }

    async fn broadcast_sync(&self) {
        let now = self.sync_epoch.elapsed();
        let blocklist = self.blocklist.clone();
        let due: Vec<(
            SocketAddr,
            Option<Arc<AworsetSnapshot>>,
            Option<RecoveryContext>,
        )> = {
            let mut states = self.sync_states.lock().await;
            states
                .iter_mut()
                .filter_map(|(peer, state)| {
                    state.planner.take_due(now).map(|_| {
                        let recovery = state.recovery_boundary_lsn.zip(state.recovery_id).map(
                            |(boundary_lsn, recovery_id)| RecoveryContext {
                                generation: state.generation,
                                recovery_id,
                                boundary_lsn,
                                tombstone_acks: canonical_tombstone_acks(
                                    blocklist.peer_ack_epochs(),
                                ),
                            },
                        );
                        (*peer, state.recovery_snapshot.clone(), recovery)
                    })
                })
                .collect()
        };
        if due.is_empty() {
            return;
        }
        let mut tasks = JoinSet::new();
        for (peer, snapshot, recovery) in due.iter().cloned() {
            let handle = self.clone();
            tasks.spawn(async move {
                let (success, proof) = handle
                    .send_sync_snapshot(peer, snapshot, recovery.clone())
                    .await;
                (peer, success, proof, recovery)
            });
        }
        let mut finished = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((peer, success, proof, recovery)) => {
                    finished.push(peer);
                    let at = self.sync_epoch.elapsed();
                    let mut states = self.sync_states.lock().await;
                    if let Some(state) = states.get_mut(&peer) {
                        if recovery
                            .as_ref()
                            .is_some_and(|ctx| ctx.generation != state.generation)
                        {
                            state.planner.complete(at, true);
                            state.delivery_failed = false;
                            state.planner.condition(SyncCondition::LocalMutation, at);
                            continue;
                        }
                        let proof_matches = match (recovery.as_ref(), proof.as_ref()) {
                            (None, None) => true,
                            (Some(ctx), Some(proof)) => {
                                // Broadcast path: the expected digest lives in
                                // the sender's recovery assembly, not in the
                                // RecoveryContext, so identity + ack_lsn gates
                                // only here (digest gate is in the completion
                                // path where the expected digest is known).
                                proof.generation == ctx.generation
                                    && proof.recovery_id == ctx.recovery_id
                                    && proof.boundary_lsn == ctx.boundary_lsn
                                    && proof
                                        .receiver_ack_lsn
                                        .is_none_or(|lsn| lsn >= ctx.boundary_lsn)
                                    && state.recovery_boundary_lsn == Some(ctx.boundary_lsn)
                                    && state.recovery_id == Some(ctx.recovery_id)
                            }
                            _ => false,
                        };
                        if recovery.is_some() && !proof_matches {
                            let expected = recovery
                                .as_ref()
                                .map(|ctx| (ctx.generation, ctx.recovery_id, ctx.boundary_lsn));
                            warn!(
                                peer = %peer,
                                expected = ?expected,
                                "mesh recovery completion proof mismatch; cursor remains gated"
                            );
                        }
                        let success = success && proof_matches;
                        state.planner.complete(at, success);
                        state.delivery_failed = !success;
                        if success && let Some(ctx) = recovery {
                            state.completed_recovery = Some((ctx.generation, ctx.boundary_lsn));
                            state.recovery_boundary_lsn = None;
                            state.recovery_snapshot = None;
                            state.recovery_id = None;
                        }
                    }
                }
                Err(error) => warn!(error = %error, "condition-driven mesh sync task failed"),
            }
        }
        let at = self.sync_epoch.elapsed();
        let mut states = self.sync_states.lock().await;
        for (peer, _, recovery) in due {
            if finished.contains(&peer) {
                continue;
            }
            let superseded = recovery.as_ref().is_some_and(|ctx| {
                ctx.generation != states.get(&peer).map(|s| s.generation).unwrap_or(0)
            });
            if let Some(state) = states.get_mut(&peer) {
                state.planner.complete(at, superseded);
                state.delivery_failed = !superseded;
                if superseded {
                    state.planner.condition(SyncCondition::LocalMutation, at);
                }
            }
        }
    }

    async fn send_sync_snapshot(
        &self,
        peer: SocketAddr,
        fixed_snapshot: Option<Arc<AworsetSnapshot>>,
        recovery: Option<RecoveryContext>,
    ) -> (bool, Option<RecoveryProof>) {
        let started = Instant::now();
        if recovery.is_some() && fixed_snapshot.is_none() {
            warn!(peer = %peer, "recovery metadata without fixed snapshot");
            return (false, None);
        }
        let is_recovery = recovery.is_some();
        let snapshot = fixed_snapshot.unwrap_or_else(|| Arc::new(self.blocklist.export_snapshot()));
        let blocks_count = snapshot.blocks.len();
        let tombstones_count = snapshot.unblocks.len();
        if is_recovery && blocks_count.saturating_add(tombstones_count) > MAX_RECOVERY_ENTRIES {
            warn!(peer = %peer, blocks_count, tombstones_count, "snapshot exceeds bounded recovery entry limit");
            return (false, None);
        }
        let canonical = match canonical_snapshot(snapshot.as_ref().clone()) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                warn!(peer = %peer, error, "invalid fixed snapshot");
                return (false, None);
            }
        };
        let mut messages = chunk_sync(&canonical.blocks, &canonical.unblocks);
        if messages.is_empty() {
            messages.push(MeshMessage::Sync {
                blocks: Vec::new(),
                unblocks: Vec::new(),
            });
        }
        let (frames, recovery_metadata) = if let Some(ctx) = recovery.as_ref() {
            let digest = match canonical_snapshot_digest(&canonical) {
                Ok(digest) => digest,
                Err(error) => {
                    warn!(peer = %peer, error = %error, "cannot digest recovery snapshot");
                    return (false, None);
                }
            };
            let Ok(frame_count) = u32::try_from(messages.len()) else {
                return (false, None);
            };
            if messages.len() > MAX_RECOVERY_FRAMES {
                return (false, None);
            }
            let mut frames = Vec::with_capacity(messages.len());
            for (index, message) in messages.into_iter().enumerate() {
                // `panic = "abort"` in release: never panic on a variant mismatch.
                let MeshMessage::Sync { blocks, unblocks } = message else {
                    warn!(peer = %peer, "chunk_sync produced non-Sync message; aborting recovery send");
                    return (false, None);
                };
                let Ok(frame_index) = u32::try_from(index) else {
                    return (false, None);
                };
                frames.push(WireMessage::Recovery(RecoveryWireMessage::Frame {
                    generation: ctx.generation,
                    recovery_id: ctx.recovery_id,
                    boundary_lsn: ctx.boundary_lsn,
                    snapshot_digest: digest.clone(),
                    frame_index,
                    frame_count,
                    blocks,
                    unblocks,
                }));
            }
            (frames, Some((ctx.clone(), digest, frame_count)))
        } else {
            (
                messages
                    .into_iter()
                    .map(WireMessage::Standard)
                    .collect::<Vec<_>>(),
                None,
            )
        };
        let frame_total = frames.len();
        let mut shutdown = self.shutdown_tx.subscribe();
        if *shutdown.borrow() {
            return (false, None);
        }
        let permit = tokio::select! {
            permit = self.writers.clone().acquire_owned() => match permit { Ok(p) => p, Err(_) => return (false, None) },
            _ = shutdown.changed() => return (false, None),
        };
        for (frame_index, message) in frames.into_iter().enumerate() {
            let result = tokio::select! {
                result = with_timeout(MAX_PEER_WRITE_TIMEOUT, async { self.send_to_ack(peer, message).await.map(|_| ()) }) => result,
                changed = shutdown.changed() => { let _ = changed; Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "mesh shutdown")) }
            };
            if let Err(error) = result {
                warn!(peer = %peer, frame_index, frame_total, blocks_count, tombstones_count, is_recovery, elapsed_ms = started.elapsed().as_millis() as u64, error = %error, "mesh snapshot frame failed");
                drop(permit);
                return (false, None);
            }
        }
        if let Some((ctx, digest, frame_count)) = recovery_metadata {
            let response = tokio::select! {
                result = with_timeout(MAX_PEER_WRITE_TIMEOUT, async {
                    self.send_to_ack(peer, WireMessage::Recovery(RecoveryWireMessage::Complete {
                        generation: ctx.generation, recovery_id: ctx.recovery_id,
                        boundary_lsn: ctx.boundary_lsn, snapshot_digest: digest.clone(), frame_count,
                        tombstone_acks: ctx.tombstone_acks.clone(),
                    })).await
                }) => match result {
                    Ok(response) => response,
                    Err(error) => {
                        let timed_out = error.kind() == std::io::ErrorKind::TimedOut;
                        warn!(peer = %peer, error = %error, timed_out, "recovery completion rejected");
                        drop(permit);
                        return (false, None);
                    }
                },
                changed = shutdown.changed() => { let _ = changed; drop(permit); return (false, None); }
            };
            // Field-wise proof gate (R1/R2/#101): the identity fields must
            // match the recovery context, and a WAL-backed receiver must
            // report a durable cursor at or past the boundary. The tombstone
            // digest is carried as evidence and is not gated here (F-037).
            let proof_ok = response.recovery_proof.as_ref().is_some_and(|proof| {
                recovery_proof_matches(
                    proof,
                    ctx.generation,
                    ctx.recovery_id,
                    ctx.boundary_lsn,
                    &digest,
                    frame_count,
                )
            });
            let confirmed = response.recovery_proof.clone().filter(|_| proof_ok);
            if !proof_ok {
                warn!(peer = %peer, generation = ctx.generation, boundary_lsn = ctx.boundary_lsn, "missing/mismatched receiver proof; cursor pinned");
                drop(permit);
                return (false, None);
            }
            // The peer confirmed that it durably applied this node's state up
            // to the recovery boundary. A WAL-backed receiver reports its
            // real durable cursor; a snapshot receiver fsynced through the
            // boundary, so the boundary itself is the attested cursor.
            let acked_lsn = confirmed
                .as_ref()
                .and_then(|proof| proof.receiver_ack_lsn)
                .unwrap_or(ctx.boundary_lsn);
            if let Some(peer_config) = self.peer_by_address(peer) {
                self.blocklist
                    .peer_acknowledged(peer_config.node_id, acked_lsn);
            }
            drop(permit);
            debug!(peer = %peer, blocks_count, tombstones_count, frame_count, generation = ctx.generation, boundary_lsn = ctx.boundary_lsn, elapsed_ms = started.elapsed().as_millis() as u64, "receiver-confirmed recovery complete");
            return (true, confirmed);
        }
        drop(permit);
        debug!(peer = %peer, blocks_count, tombstones_count, frame_total, is_recovery, elapsed_ms = started.elapsed().as_millis() as u64, "condition-driven snapshot acknowledged");
        (true, None)
    }
    async fn send_to(&self, peer: SocketAddr, body: MeshMessage) -> std::io::Result<()> {
        self.send_to_ack(peer, body).await.map(|_| ())
    }

    /// Load the persisted per-peer last-accepted sequence map (F55/#99 F4). A
    /// Load the persisted per-peer last-accepted sequence map (MESH-06,
    /// fail closed): a genuinely absent file is a fresh node and starts with
    /// empty slots; a corrupt, truncated, or unreadable EXISTING file must
    /// never silently reset replay protection, so bind fails.
    fn load_seq_state(path: &Path) -> std::io::Result<(HashMap<u32, u64>, HashMap<u32, u64>)> {
        match std::fs::read(path) {
            Ok(bytes) => {
                // Current format: {"recv":{...},"ack":{...}}. Legacy format:
                // a bare {node:seq} map (recv slots only; the ACK gate starts
                // empty after an upgrade, its replay binding is the nonce
                // echo, so this is safe).
                if let Ok(state) = serde_json::from_slice::<PersistedSeqState>(&bytes) {
                    return Ok((state.recv, state.ack.unwrap_or_default()));
                }
                serde_json::from_slice::<HashMap<u32, u64>>(&bytes)
                    .map(|recv| (recv, HashMap::new()))
                    .map_err(|error| {
                        std::io::Error::other(format!(
                            "mesh sequence state file {} is corrupt ({}); refusing to reset replay protection; delete the file only after confirming the node is being reinitialized",
                            path.display(),
                            error
                        ))
                    })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok((HashMap::new(), HashMap::new()))
            }
            Err(error) => Err(std::io::Error::other(format!(
                "mesh sequence state file {} unreadable ({}); refusing to reset replay protection",
                path.display(),
                error
            ))),
        }
    }

    /// Durable write-through of the per-peer last-accepted sequence map
    /// (MESH-07): the temporary file is fsynced before rename and the
    /// containing directory is fsynced after, so a crash mid-write never
    /// leaves a torn or lost state file behind. Errors propagate: the caller
    /// must refuse a durable-acceptance ACK when this fails.
    fn persist_seq_state(
        path: &Path,
        seqs: &HashMap<u32, u64>,
        acks: &HashMap<u32, u64>,
    ) -> std::io::Result<()> {
        use std::io::Write as _;
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(&PersistedSeqState {
            recv: seqs.clone(),
            ack: Some(acks.clone()),
        })
        .map_err(std::io::Error::other)?;
        {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        // F-022: the directory fsync is what makes the rename crash-durable;
        // swallowing its failure broke the documented contract (errors
        // propagate so the caller refuses a durable ACK).
        Self::sync_parent_dir(path)
    }

    fn sync_parent_dir(path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            // R-001: a bare relative filename has an EMPTY parent; open("")
            // fails even after the rename succeeded. Normalize to ".".
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            };
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    async fn send_to_ack<B: Into<WireMessage>>(
        &self,
        peer: SocketAddr,
        body: B,
    ) -> std::io::Result<AckResponse> {
        // The peer must be configured: its identity and key are what the
        // application ACK is verified against.
        let peer_node_id = self
            .peer_by_address(peer)
            .map(|peer| peer.node_id)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "mesh peer is not configured",
                )
            })?;
        let body = body.into();
        let ts_ms = now_ms();
        let nonce = next_nonce();
        let request_nonce = nonce;
        // Monotonic per-destination sequence, bound into the transcript.
        // Lock order (MESH-08/N5): the per-peer epoch bump map is always
        // taken BEFORE send_seq; nesting in the other order deadlocks against
        // the resync handler.
        let base = self.seq_epoch_base_for(peer_node_id);
        let seq = {
            let mut seqs = self
                .send_seq
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let seq = seqs.entry(peer_node_id).or_insert(base);
            *seq += 1;
            *seq
        };
        let kind = kind_tag(&body);
        let body_bytes = serde_json::to_vec(&body).map_err(std::io::Error::other)?;
        let payload = frame_transcript(
            ts_ms,
            nonce,
            seq,
            self.node_id,
            peer_node_id,
            kind,
            &body_bytes,
        )?;
        let sig = sign(&self.signing, &payload)?;
        let frame = serde_json::to_vec(&Envelope {
            ts_ms,
            nonce,
            seq,
            node_id: self.node_id,
            recipient: peer_node_id,
            kind: kind.to_string(),
            body,
            sig,
        })
        .map_err(std::io::Error::other)?;
        if frame.len() > MAX_FRAME {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "mesh frame too large",
            ));
        }
        let mut stream = TcpStream::connect(peer).await?;
        stream.write_all(&frame).await?;
        stream.write_all(b"\n").await?;

        let ack_frame = read_bounded_frame_with_timeout(&mut stream, MAX_PEER_WRITE_TIMEOUT)
            .await?
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "peer closed connection before application ACK",
                )
            })?;
        let ack_line = ack_frame.strip_suffix(b"\n").unwrap_or(&ack_frame);
        let ack_line = ack_line.strip_suffix(b"\r").unwrap_or(ack_line);
        let ack: AckEnvelope = serde_json::from_slice(ack_line).map_err(std::io::Error::other)?;
        // Transcript binds the ACK to the requester (recipient), the echoed
        // request nonce, and the ACKing node's own identity (F55/#99).
        let ack_payload = frame_transcript(
            ack.ts_ms,
            ack.nonce,
            ack.seq,
            ack.node_id,
            ack.recipient,
            "ack",
            &serde_json::to_vec(&(&ack.accepted, &ack.ack_lsn, &ack.recovery_proof))
                .map_err(std::io::Error::other)?,
        )?;
        // The ACK must come from the configured peer itself and be signed
        // with that peer's own private key: identity is bound to the key, so
        // a compromised peer can never answer on behalf of another node.
        let peer_key = self.trusted_keys.get(&peer_node_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "mesh peer is not configured",
            )
        })?;
        if ack.node_id != peer_node_id
            || ack.recipient != self.node_id
            || ack.nonce != request_nonce
            || now_ms().abs_diff(ack.ts_ms) > MAX_CLOCK_SKEW_MS
            || !verify(peer_key, &ack_payload, &ack.sig)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "peer application ACK authentication failed",
            ));
        }
        // ACK sequence monotonicity (F55/#99 F6): a captured old ACK is bound
        // by the echoed request nonce already; this also refuses any ACK
        // whose sequence is not strictly newer than the last one accepted
        // from this peer, so replayed or reordered ACKs cannot satisfy a new
        // request even if some other binding were ever weakened.
        {
            // F-007: one lock order everywhere — recv_seq THEN ack_seq_seen,
            // the same nesting the incoming-frame path takes. With persistence
            // on, BOTH guards are held across enforce + persist so the
            // durable (recv, ack) pair is atomic: releasing recv_seq before
            // persisting let a concurrent ingest's newer snapshot be
            // overwritten by this path's older one (replay-window wind-back).
            if let Some(path) = &self.seq_state_path {
                let seqs = self
                    .recv_seq
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let mut seen = self
                    .ack_seq_seen
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                Self::enforce_ack_sequence(&mut seen, peer_node_id, ack.seq)?;
                // Write-through the ACK gate together with the receive slots
                // (one file, one fsync) so a restart cannot wind it back.
                let updated = seen.clone();
                let recv = seqs.clone();
                if let Err(error) = Self::persist_seq_state(path, &recv, &updated) {
                    warn!(
                        path = %path.display(),
                        error = %error,
                        "mesh ACK-gate persist failed; primary replay binding remains the echoed nonce"
                    );
                }
            } else {
                let mut seen = self
                    .ack_seq_seen
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                Self::enforce_ack_sequence(&mut seen, peer_node_id, ack.seq)?;
            }
        }
        if !ack.accepted {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "peer did not durably accept mesh frame; retry required",
            ));
        }
        Ok(AckResponse {
            accepted: ack.accepted,
            ack_lsn: ack.ack_lsn,
            recovery_proof: ack.recovery_proof,
        })
    }
    async fn read_stream(&self, mut stream: TcpStream) {
        let mut shutdown = self.shutdown_tx.subscribe();
        if *shutdown.borrow() {
            return;
        }
        let frame_result = tokio::select! {
            result = read_bounded_frame_with_timeout(&mut stream, MAX_FRAME_READ_TIMEOUT) => result,
            _ = shutdown.changed() => return,
        };
        let mut line = match frame_result {
            Ok(Some(frame)) => frame,
            Ok(None) | Err(_) => return,
        };
        while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
            line.pop();
        }
        let env: Envelope = match serde_json::from_slice(&line) {
            Ok(v) => v,
            Err(_) => return,
        };
        let body_bytes = match serde_json::to_vec(&env.body) {
            Ok(v) => v,
            Err(_) => return,
        };
        if env.node_id == self.node_id {
            return;
        }
        // Only a configured peer may deliver frames; the frame must be
        // addressed to THIS node and its kind tag must match its body.
        let Some(peer_key) = self.trusted_keys.get(&env.node_id) else {
            warn!(
                node_id = env.node_id,
                "mesh frame rejected: sender is not a configured peer"
            );
            return;
        };
        if env.recipient != self.node_id || env.kind != kind_tag(&env.body) {
            warn!(
                node_id = env.node_id,
                recipient = env.recipient,
                kind = %env.kind,
                "mesh frame rejected: wrong recipient or kind tag"
            );
            return;
        }
        let payload = match frame_transcript(
            env.ts_ms,
            env.nonce,
            env.seq,
            env.node_id,
            env.recipient,
            &env.kind,
            &body_bytes,
        ) {
            Ok(v) => v,
            Err(_) => return,
        };
        if now_ms().abs_diff(env.ts_ms) > MAX_CLOCK_SKEW_MS || !verify(peer_key, &payload, &env.sig)
        {
            warn!(
                node_id = env.node_id,
                "mesh frame rejected: authentication or timestamp invalid"
            );
            return;
        }
        // Replay defence FIRST (MESH-10): the nonce is admitted before any
        // sequence mutation, so a replayed nonce can never consume accepted
        // sequence state. Nonce and sequence admission below form one
        // transaction: a frame is either fully accepted or leaves the durable
        // replay state untouched.
        {
            let mut cache = self.replay_cache.lock().await;
            match cache.insert(env.node_id, env.ts_ms, env.nonce, now_ms()) {
                ReplayAdmission::Accepted => {}
                ReplayAdmission::Duplicate => {
                    warn!(
                        node_id = env.node_id,
                        nonce = env.nonce,
                        "mesh frame rejected: replayed nonce"
                    );
                    return;
                }
                ReplayAdmission::CacheFull => {
                    warn!(
                        node_id = env.node_id,
                        nonce = env.nonce,
                        "mesh frame rejected: replay cache full inside skew window"
                    );
                    return;
                }
            }
        }
        if matches!(
            &env.body,
            WireMessage::Standard(MeshMessage::WalBatch { source_node_id, .. }) if *source_node_id != env.node_id
        ) {
            warn!(
                node_id = env.node_id,
                "mesh WAL batch source identity does not match authenticated envelope"
            );
            return;
        }
        // F-023: a configured peer must not be able to relay an operation
        // claiming a different author's dot. Every FOREIGN-origin operation
        // carries the author's Ed25519 attestation, verified against the
        // author's configured key; operations authored by the envelope sender
        // are authenticated by the frame signature itself.
        let attested = match &env.body {
            WireMessage::Standard(m) => self.origins_attested(env.node_id, m),
            // Exhaustive on purpose: a NEW variant carrying deltas must
            // declare its attestation rule here instead of silently passing.
            WireMessage::Recovery(RecoveryWireMessage::Frame {
                generation: _,
                recovery_id: _,
                boundary_lsn: _,
                snapshot_digest: _,
                frame_index: _,
                frame_count: _,
                blocks,
                unblocks,
            }) => self.deltas_attested(env.node_id, blocks, unblocks),
            WireMessage::Recovery(
                RecoveryWireMessage::Complete { .. } | RecoveryWireMessage::Resync { .. },
            ) => true,
        };
        if !attested {
            warn!(
                node_id = env.node_id,
                "mesh frame rejected: foreign-origin operation unattested or unverified"
            );
            return;
        }
        if !valid_wire_message(&env.body, now_ms()) {
            warn!(
                node_id = env.node_id,
                "mesh frame rejected: message fields outside accepted bounds"
            );
            return;
        }
        // Tombstone-ack bounds are checked BEFORE the durable sequence
        // commit (#101 gap (d) remainder): a Complete frame with out-of-bounds
        // tombstone acknowledgments must not burn a persisted sequence slot.
        if let WireMessage::Recovery(RecoveryWireMessage::Complete { tombstone_acks, .. }) =
            &env.body
            && !valid_tombstone_acks(tombstone_acks)
        {
            warn!(
                node_id = env.node_id,
                peers = tombstone_acks.len(),
                "mesh frame rejected: tombstone acknowledgment map outside accepted bounds"
            );
            return;
        }
        // Strict monotonic per-sender sequence within an epoch (MESH-08):
        // high bits of seq carry the sender's epoch, which is derived from
        // the sender's boot time and only ever moves FORWARD (bumped past the
        // receiver's observed epoch on resync). An epoch OLDER than the
        // stored one is a rollback attempt and is rejected, never rebased.
        // A forward jump beyond SEQ_MAX_JUMP inside one epoch is treated as
        // sequence poisoning: the frame is rejected and a signed resync
        // request asks the sender to move into a newer epoch.
        let mut seq_poisoned = false;
        let mut persist_failed = false;
        let mut seq_rejected = false;
        let mut rollback_epoch = false;
        {
            let mut seqs = self
                .recv_seq
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let last = *seqs.entry(env.node_id).or_insert(0);
            let last_epoch = last >> SEQ_COUNTER_BITS;
            let epoch = env.seq >> SEQ_COUNTER_BITS;
            if epoch < last_epoch {
                warn!(
                    node_id = env.node_id,
                    seq = env.seq,
                    last = last,
                    "mesh frame rejected: stale epoch (rollback)"
                );
                // N1: refuse the frame explicitly AND ask the sender to move
                // into a newer epoch, so a clock rollback or epoch wrap cannot
                // strand the channel in a silent one-way partition.
                rollback_epoch = true;
                seq_rejected = true;
            } else if env.seq <= last && epoch == last_epoch && last != 0 {
                warn!(
                    node_id = env.node_id,
                    seq = env.seq,
                    last = last,
                    "mesh frame rejected: stale sequence"
                );
                // Refuse explicitly; the sender's retry cycle re-delivers.
                seq_rejected = true;
            } else if env.seq > last.saturating_add(SEQ_MAX_JUMP) && epoch == last_epoch {
                warn!(
                    node_id = env.node_id,
                    seq = env.seq,
                    last = last,
                    max_jump = SEQ_MAX_JUMP,
                    "mesh frame rejected: sequence jump beyond accept window"
                );
                seq_poisoned = true;
            } else {
                // Gate commit on durability (gate review N-1/N-2): the slot is
                // advanced ONLY after the persisted state includes it, so a
                // persist failure cannot leave in-memory state ahead of the
                // durable state and permanently reject the sender's retry.
                if let Some(path) = &self.seq_state_path {
                    let mut updated = seqs.clone();
                    updated.insert(env.node_id, env.seq);
                    let acks = self
                        .ack_seq_seen
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clone();
                    if let Err(error) = Self::persist_seq_state(path, &updated, &acks) {
                        warn!(
                            path = %path.display(),
                            error = %error,
                            "mesh sequence state persist failed; frame NOT durably accepted"
                        );
                        persist_failed = true;
                    } else {
                        seqs.insert(env.node_id, env.seq);
                    }
                } else {
                    seqs.insert(env.node_id, env.seq);
                }
            }
        }
        if rollback_epoch {
            self.request_resync(env.node_id).await;
        }
        if seq_poisoned || seq_rejected {
            // Refuse with an explicit negative ACK so the sender learns the
            // frame was rejected (not lost) and can retry or resync.
            self.send_ack_frame(
                &mut stream,
                env.nonce,
                env.node_id,
                AckResponse {
                    accepted: false,
                    ack_lsn: None,
                    recovery_proof: None,
                },
            )
            .await;
            return;
        }
        if persist_failed {
            // MESH-07: never ACK durable acceptance when the security state
            // did not persist; the frame is refused and the peer retries.
            self.send_ack_frame(
                &mut stream,
                env.nonce,
                env.node_id,
                AckResponse {
                    accepted: false,
                    ack_lsn: None,
                    recovery_proof: None,
                },
            )
            .await;
            return;
        }
        // Resync request handling (F55/#99 F1): an authenticated peer whose
        // receiver slot saw a sequence jump asks us to renumber our per-peer
        // counter into a fresh epoch. The worst a forged resync can do is
        // make us renumber our OWN counter towards the requester.
        let request_nonce = env.nonce;
        let requester_node_id = env.node_id;
        if let WireMessage::Recovery(RecoveryWireMessage::Resync {
            observed_epoch,
            observed_last,
        }) = &env.body
        {
            {
                // MESH-08: the new epoch must be strictly NEWER than the
                // receiver's observed epoch (and never older than our boot
                // epoch), so a resync can never move the pair backwards.
                let target_epoch = observed_epoch
                    .checked_add(1)
                    .unwrap_or(EPOCH_MAX)
                    .max(boot_epoch())
                    .min(EPOCH_MAX);
                let mut bumps = self
                    .send_epoch_bump
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let bump = bumps.entry(requester_node_id).or_insert(0);
                // Never lower the epoch: the requester's observed epoch may be
                // stale; our own bump may already be past it.
                *bump = (*bump).max(target_epoch.saturating_sub(boot_epoch()));
                let mut seqs = self
                    .send_seq
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                seqs.insert(requester_node_id, target_epoch << SEQ_COUNTER_BITS);
            }
            warn!(
                node_id = requester_node_id,
                observed_epoch,
                observed_last,
                "mesh resync: renumbering per-peer send sequence into a fresh epoch"
            );
            self.send_ack_frame(
                &mut stream,
                request_nonce,
                requester_node_id,
                AckResponse {
                    accepted: true,
                    ack_lsn: None,
                    recovery_proof: None,
                },
            )
            .await;
            return;
        }
        let (message, recovery) = match env.body {
            WireMessage::Standard(message) => (message, None),
            WireMessage::Recovery(RecoveryWireMessage::Frame {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest,
                frame_index,
                frame_count,
                blocks,
                unblocks,
            }) => (
                MeshMessage::Sync { blocks, unblocks },
                Some(ReceivedRecovery::Frame {
                    generation,
                    recovery_id,
                    boundary_lsn,
                    snapshot_digest,
                    frame_index,
                    frame_count,
                }),
            ),
            WireMessage::Recovery(RecoveryWireMessage::Complete {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest,
                frame_count,
                tombstone_acks,
            }) => {
                // Bounds already validated before the sequence commit; the
                // reported epochs are authenticated by the sending peer,
                // but they are not merged into the local peer epoch table: a
                // peer must not be able to force premature tombstone
                // collection on this node.
                debug!(
                    node_id = env.node_id,
                    peers = tombstone_acks.len(),
                    "recovery completion carried peer tombstone acknowledgments"
                );
                (
                    MeshMessage::Sync {
                        blocks: Vec::new(),
                        unblocks: Vec::new(),
                    },
                    Some(ReceivedRecovery::Complete {
                        generation,
                        recovery_id,
                        boundary_lsn,
                        snapshot_digest,
                        frame_count,
                    }),
                )
            }
            WireMessage::Recovery(RecoveryWireMessage::Resync { .. }) => {
                // Handled (and answered) before the application queue; kept
                // here only for match exhaustiveness.
                return;
            }
        };
        let (ack_tx, ack_rx) = oneshot::channel();
        let mut q = self.incoming.lock().await;
        let overflow = q.len() >= MAX_INCOMING_QUEUE;
        if overflow {
            let dropped_sender = q.front().map(|frame| frame.sender_node_id);
            // Dropping the displaced frame's sender explicitly rejects it; its
            // peer will retry instead of advancing a cursor over a lost event.
            q.pop_front();
            warn!(
                node_id = env.node_id,
                dropped_sender = ?dropped_sender,
                max_entries = MAX_INCOMING_QUEUE,
                "mesh incoming queue overflow; oldest frame rejected and sync requested"
            );
        }
        q.push_back(IncomingFrame {
            sender_node_id: env.node_id,
            message,
            recovery,
            ack: ack_tx,
        });
        drop(q);
        if overflow {
            self.mark_all_sync(SyncCondition::QueueOverflow).await;
        }

        let ack_response = tokio::select! {
            result = tokio::time::timeout(MAX_APPLICATION_ACK_WAIT, ack_rx) => {
                result.ok().and_then(Result::ok).unwrap_or(AckResponse {
                    accepted: false,
                    ack_lsn: None,
                    recovery_proof: None,
                })
            }
            changed = shutdown.changed() => {
                let _ = changed;
                return;
            }
        };
        self.send_ack_frame(&mut stream, request_nonce, requester_node_id, ack_response)
            .await;
    }

    /// Build, sign, and write the application ACK for one received frame.
    /// Shared by the normal receive path and the resync path (F55/#99): both
    /// ACKs are signed by THIS node's own key and bound to the requester and
    /// the echoed request nonce.
    async fn send_ack_frame(
        &self,
        stream: &mut TcpStream,
        request_nonce: u64,
        requester_node_id: u32,
        ack_response: AckResponse,
    ) {
        let ts_ms = now_ms();
        // The ACK is signed by the receiver's own key and bound to the
        // requester (recipient) and the echoed request nonce (F55/#99).
        let ack_base = self.seq_epoch_base_for(requester_node_id);
        let ack_seq = {
            let mut seqs = self
                .send_seq
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let seq = seqs.entry(requester_node_id).or_insert(ack_base);
            *seq += 1;
            *seq
        };
        let ack_body = match serde_json::to_vec(&(
            &ack_response.accepted,
            &ack_response.ack_lsn,
            &ack_response.recovery_proof,
        )) {
            Ok(v) => v,
            Err(_) => return,
        };
        let ack_payload = match frame_transcript(
            ts_ms,
            request_nonce,
            ack_seq,
            self.node_id,
            requester_node_id,
            "ack",
            &ack_body,
        ) {
            Ok(payload) => payload,
            Err(_) => return,
        };
        let sig = match sign(&self.signing, &ack_payload) {
            Ok(sig) => sig,
            Err(_) => return,
        };
        let ack_frame = match serde_json::to_vec(&AckEnvelope {
            ts_ms,
            nonce: request_nonce,
            seq: ack_seq,
            node_id: self.node_id,
            recipient: requester_node_id,
            accepted: ack_response.accepted,
            ack_lsn: ack_response.ack_lsn,
            recovery_proof: ack_response.recovery_proof,
            sig,
        }) {
            Ok(frame) => frame,
            Err(_) => return,
        };
        let _ = write_ack_with_timeout(stream, &ack_frame, MAX_PEER_WRITE_TIMEOUT).await;
    }

    /// ACK sequence monotonicity gate (F55/#99 F6): an ACK whose sequence is
    /// not strictly newer than the last one accepted from this peer is
    /// refused — WITHIN one sender epoch. A different epoch means the peer
    /// restarted (or resynced) and renumbers, so the slot rebases, mirroring
    /// the data-frame receive path.
    fn enforce_ack_sequence(
        seen: &mut HashMap<u32, u64>,
        peer_node_id: u32,
        ack_seq: u64,
    ) -> std::io::Result<()> {
        let last = seen.entry(peer_node_id).or_insert(0);
        let last_epoch = *last >> SEQ_COUNTER_BITS;
        let epoch = ack_seq >> SEQ_COUNTER_BITS;
        if epoch < last_epoch {
            // Epoch rollback in an ACK is refused, mirroring the data path.
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "stale application ACK epoch",
            ));
        }
        if epoch == last_epoch && ack_seq <= *last {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "stale application ACK sequence",
            ));
        }
        *last = ack_seq;
        Ok(())
    }
    /// Per-peer send-sequence base (MESH-08): boot-time epoch plus this
    /// peer's resync bump, packed into the high bits. Epochs only move
    /// forward; the bump is raised by the resync handshake past the
    /// receiver's observed epoch.
    fn seq_epoch_base_for(&self, peer_node_id: u32) -> u64 {
        let bump = *self
            .send_epoch_bump
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&peer_node_id)
            .unwrap_or(&0);
        ((boot_epoch().saturating_add(bump)).min(EPOCH_MAX)) << SEQ_COUNTER_BITS
    }

    /// Ask `peer_node_id` to renumber its per-peer send sequence into a fresh
    /// epoch (F55/#99 F1). Paced by `RESYNC_COOLDOWN`; best-effort, failures
    /// fall back to the sender's retry cycle or its next restart.
    async fn request_resync(&self, peer_node_id: u32) {
        {
            let mut sent = self
                .resync_sent
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let now = Instant::now();
            if sent
                .get(&peer_node_id)
                .is_some_and(|t| now.duration_since(*t) < RESYNC_COOLDOWN)
            {
                return;
            }
            sent.insert(peer_node_id, now);
        }
        let Some(peer) = self.peers.iter().find(|p| p.node_id == peer_node_id) else {
            return;
        };
        let address = peer.address;
        let handle = self.clone();
        tokio::spawn(async move {
            let observed = handle
                .recv_seq
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&peer_node_id)
                .copied()
                .unwrap_or(0);
            let body = WireMessage::Recovery(RecoveryWireMessage::Resync {
                observed_epoch: observed >> SEQ_COUNTER_BITS,
                observed_last: observed & ((1 << SEQ_COUNTER_BITS) - 1),
            });
            if let Err(error) = handle.send_to_ack(address, body).await {
                warn!(
                    node_id = peer_node_id,
                    error = %error,
                    "mesh resync request failed; sender retry cycle or restart will recover"
                );
            }
        });
    }
}
/// Validate the public library boundary as well as the higher-level config.
fn validate_bind_args(node_id: u32, peers: &[MeshPeer], signing_key: &[u8]) -> std::io::Result<()> {
    const KEY_LEN: usize = 32; // Ed25519: 32-byte private signing key, 32-byte public verification key.
    let invalid = |message| std::io::Error::new(std::io::ErrorKind::InvalidInput, message);
    if node_id == 0 {
        return Err(invalid("mesh node_id must be non-zero"));
    }
    if signing_key.len() != KEY_LEN {
        return Err(invalid(
            "mesh authentication key must be a 32-byte Ed25519 signing key (legacy shared HMAC keys are no longer accepted; regenerate mesh keys)",
        ));
    }
    if peers.len() > MAX_CONFIGURED_PEERS {
        return Err(invalid("mesh peer list exceeds 256 peers"));
    }
    let mut node_ids = HashSet::new();
    let mut addresses = HashSet::new();
    // Dedup on Ed25519 VERIFYING keys (F55/#99 F5): seeding this set with the
    // local PRIVATE seed could never equal a peer's public key, so the reuse
    // guard never fired (and it heap-copied the secret). Seed the local
    // VERIFYING key instead, so a peer reusing our identity is rejected.
    let mut keys = HashSet::new();
    let signing =
        SigningKey::from_bytes(signing_key.try_into().map_err(|_| {
            invalid("mesh authentication key must be a 32-byte Ed25519 signing key")
        })?);
    keys.insert(signing.verifying_key().as_bytes().to_vec());
    for peer in peers {
        if peer.node_id == 0 || peer.node_id == node_id {
            return Err(invalid(
                "mesh peer node IDs must be non-zero and distinct from the local node ID",
            ));
        }
        if !node_ids.insert(peer.node_id) {
            return Err(invalid("mesh peer node IDs must be unique"));
        }
        if peer.address.port() == 0 || peer.address.ip().is_unspecified() {
            return Err(invalid(
                "mesh peers must have a concrete IP address and non-zero port",
            ));
        }
        if !addresses.insert(peer.address) {
            return Err(invalid("mesh peer addresses must be unique"));
        }
        if peer.auth_key.len() != KEY_LEN {
            return Err(invalid(
                "mesh peer authentication key must be a 32-byte Ed25519 public verification key",
            ));
        }
        // Reusing the local key (or another peer's key) would let a peer
        // authenticate as the local node or as a different configured peer.
        if !keys.insert(peer.auth_key.clone()) {
            return Err(invalid(
                "mesh local and peer authentication keys must all be unique",
            ));
        }
    }
    Ok(())
}

/// Reject authenticated-but-invalid CRDT fields before they can poison the HLC
/// or amplify the bounded incoming queue. Zero creation time is accepted for
/// compatibility with peers that predate the created_at_ms field.
fn valid_wire_message(message: &WireMessage, now_ms: u64) -> bool {
    match message {
        WireMessage::Standard(message) => valid_message(message, now_ms),
        WireMessage::Recovery(RecoveryWireMessage::Frame {
            generation,
            recovery_id,
            snapshot_digest,
            frame_index,
            frame_count,
            blocks,
            unblocks,
            ..
        }) => {
            *generation > 0
                && !recovery_id.is_nil()
                && valid_digest(snapshot_digest)
                && *frame_count > 0
                && (*frame_count as usize) <= MAX_RECOVERY_FRAMES
                && *frame_index < *frame_count
                && blocks.len().saturating_add(unblocks.len()) <= MAX_SYNC_FRAME_ENTRIES
                && blocks.iter().all(|d| {
                    d.dot.node_id != 0
                        && d.dot.counter != 0
                        && !d.dot.incarnation.is_nil()
                        && (d.created_at_ms == 0
                            || d.created_at_ms <= now_ms.saturating_add(MAX_CLOCK_SKEW_MS))
                        && (d.expires_at_ms == u64::MAX || d.expires_at_ms >= d.created_at_ms)
                })
                && unblocks.iter().all(|d| {
                    !d.ip.is_unspecified()
                        && d.dot.node_id != 0
                        && d.dot.counter != 0
                        && !d.dot.incarnation.is_nil()
                })
        }
        WireMessage::Recovery(RecoveryWireMessage::Complete {
            generation,
            recovery_id,
            snapshot_digest,
            frame_count,
            ..
        }) => {
            *generation > 0
                && !recovery_id.is_nil()
                && valid_digest(snapshot_digest)
                && *frame_count > 0
                && (*frame_count as usize) <= MAX_RECOVERY_FRAMES
        }
        // Resync carries only the receiver's observed slot; nothing to bound.
        WireMessage::Recovery(RecoveryWireMessage::Resync { .. }) => true,
    }
}

fn valid_message(message: &MeshMessage, now_ms: u64) -> bool {
    let latest_creation = now_ms.saturating_add(MAX_CLOCK_SKEW_MS);
    let valid_block = |d: &ClusterBlockDelta| {
        d.dot.node_id != 0
            && d.dot.counter != 0
            && !d.dot.incarnation.is_nil()
            && (d.created_at_ms == 0 || d.created_at_ms <= latest_creation)
            && (d.expires_at_ms == u64::MAX || d.expires_at_ms >= d.created_at_ms)
    };
    let valid_unblock = |d: &ClusterUnblockDelta| {
        !d.ip.is_unspecified()
            && d.dot.node_id != 0
            && d.dot.counter != 0
            && !d.dot.incarnation.is_nil()
    };
    match message {
        MeshMessage::Block(d) => valid_block(d),
        MeshMessage::Unblock(d) => valid_unblock(d),
        MeshMessage::Sync { blocks, unblocks } => {
            blocks.len().saturating_add(unblocks.len()) <= MAX_SYNC_FRAME_ENTRIES
                && blocks.iter().all(valid_block)
                && unblocks.iter().all(valid_unblock)
        }
        MeshMessage::WalBatch {
            source_node_id,
            start_lsn,
            end_lsn,
            mutations,
        } => {
            *source_node_id != 0
                && *start_lsn > 0
                && *end_lsn >= *start_lsn
                && mutations.len() <= MAX_SYNC_FRAME_ENTRIES
                && mutations
                    .windows(2)
                    .all(|pair| pair[0].source_lsn < pair[1].source_lsn)
                && mutations.iter().all(|m| {
                    m.source_lsn >= *start_lsn
                        && m.source_lsn <= *end_lsn
                        && m.origin_node_id != 0
                        && m.origin_counter > 0
                        && uuid::Uuid::parse_str(&m.origin_incarnation).is_ok_and(|id| !id.is_nil())
                        && !m.ip.is_unspecified()
                        && m.created_at_ms <= latest_creation
                        && match m.action {
                            MeshMutationKind::Block => m
                                .expires_at_ms
                                .is_none_or(|expiry| expiry >= m.created_at_ms),
                            MeshMutationKind::Unblock => m.expires_at_ms.is_none(),
                        }
                })
        }
    }
}

/// Build the tombstone acknowledgment list in canonical order.
///
/// The list is part of the recovery completion body that the MAC covers, so
/// its order must not depend on hash iteration order: two nodes that hold the
/// same acknowledgment epochs have to produce identical MAC-covered bytes.
fn canonical_tombstone_acks(
    epochs: impl IntoIterator<Item = (u32, PeerEpoch)>,
) -> Vec<TombstoneAck> {
    let mut acks: Vec<TombstoneAck> = epochs
        .into_iter()
        .map(|(peer_node_id, epoch)| TombstoneAck {
            peer_node_id,
            epoch,
        })
        .collect();
    acks.sort_by_key(|ack| ack.peer_node_id);
    acks
}

/// Bound the tombstone acknowledgment map carried by a recovery completion.
///
/// The map is authenticated by the sending peer but is never merged into the
/// local epoch table, so only its size and internal consistency are checked.
fn valid_tombstone_acks(acks: &[TombstoneAck]) -> bool {
    acks.len() <= MAX_CONFIGURED_PEERS
        && acks.iter().all(|ack| {
            ack.peer_node_id != 0 && ack.epoch.peer_node_id == ack.peer_node_id
        })
        // Canonical order: the acknowledgments are part of the MAC-covered
        // body, so the sender and the receiver must agree on the sequence.
        && acks
            .windows(2)
            .all(|pair| pair[0].peer_node_id < pair[1].peer_node_id)
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// R1/#101: field-wise recovery-proof gate shared by the completion and
/// broadcast paths. A WAL-backed receiver must report a durable cursor at or
/// past the recovery boundary; snapshot receivers legitimately report None
/// (their fsync covers the whole boundary). The tombstone digest is evidence
/// and is deliberately not gated here (F-037 divergence).
fn recovery_proof_matches(
    proof: &RecoveryProof,
    ctx_generation: u64,
    ctx_recovery_id: uuid::Uuid,
    ctx_boundary_lsn: u64,
    expected_digest: &str,
    expected_frame_count: u32,
) -> bool {
    proof.generation == ctx_generation
        && proof.recovery_id == ctx_recovery_id
        && proof.boundary_lsn == ctx_boundary_lsn
        && proof.snapshot_digest == expected_digest
        && proof.frame_count == expected_frame_count
        && proof
            .receiver_ack_lsn
            .is_none_or(|lsn| lsn >= ctx_boundary_lsn)
}

fn canonical_snapshot(mut snapshot: AworsetSnapshot) -> Result<AworsetSnapshot, &'static str> {
    snapshot
        .blocks
        .sort_by_key(|d| (d.ip, d.dot.node_id, d.dot.incarnation, d.dot.counter));
    snapshot
        .unblocks
        .sort_by_key(|d| (d.ip, d.dot.node_id, d.dot.incarnation, d.dot.counter));
    snapshot.validate()?;
    Ok(snapshot)
}

fn canonical_snapshot_digest(snapshot: &AworsetSnapshot) -> std::io::Result<String> {
    // F-037: the digest covers exactly the replicated wire projection
    // (blocks + unblocks). Sender-local tombstone epochs and peer
    // acknowledgments are rebuilt by the receiver through its own merges and
    // are not transmitted, so hashing them would make every completion fail
    // the moment unblock/ack state exists.
    let projection = AworsetSnapshot {
        // F-023: attestations are PROOFS, not replicated state. Two nodes
        // that hold identical CRDT state but learned a proof differently
        // (legacy replay vs attested wire) must not diverge on digest.
        blocks: snapshot
            .blocks
            .iter()
            .map(|b| ClusterBlockDelta {
                attestation: None,
                ..b.clone()
            })
            .collect(),
        unblocks: snapshot
            .unblocks
            .iter()
            .map(|u| ClusterUnblockDelta {
                attestation: None,
                ..u.clone()
            })
            .collect(),
        ..AworsetSnapshot::default()
    };
    let canonical = canonical_snapshot(projection)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let encoded = serde_json::to_vec(&canonical).map_err(std::io::Error::other)?;
    let mut digest = Sha256::new();
    digest.update(b"ramshield/mesh-recovery-snapshot/v2\0");
    digest.update((encoded.len() as u64).to_be_bytes());
    digest.update(encoded);
    Ok(hex::encode(digest.finalize()))
}

/// R2/#101: tombstone-coverage digest. The F-037 snapshot digest excludes
/// tombstone epochs and peer acknowledgments (they are receiver-local), so it
/// cannot attest that tombstone bookkeeping survived the receiver's merge.
/// This digest covers the tombstone projection of the receiver's post-merge
/// snapshot. Evidence only: the cursor gate stays on `snapshot_digest`.
fn canonical_tombstone_digest(snapshot: &AworsetSnapshot) -> std::io::Result<String> {
    let projection = AworsetSnapshot {
        tombstone_epochs: snapshot.tombstone_epochs.clone(),
        tombstone_peer_epochs: snapshot.tombstone_peer_epochs.clone(),
        peer_acks: snapshot.peer_acks.clone(),
        ..AworsetSnapshot::default()
    };
    let mut canonical = projection;
    canonical.tombstone_epochs.sort();
    canonical.tombstone_peer_epochs.sort();
    canonical.peer_acks.sort();
    let encoded = serde_json::to_vec(&canonical).map_err(std::io::Error::other)?;
    let mut digest = Sha256::new();
    digest.update(b"ramshield/mesh-recovery-tombstones/v1\0");
    digest.update((encoded.len() as u64).to_be_bytes());
    digest.update(encoded);
    Ok(hex::encode(digest.finalize()))
}

/// Split anti-entropy state into small independently authenticated frames.
fn chunk_sync(blocks: &[ClusterBlockDelta], unblocks: &[ClusterUnblockDelta]) -> Vec<MeshMessage> {
    let block_chunks = blocks.len().div_ceil(MAX_SYNC_FRAME_ENTRIES);
    let unblock_chunks = unblocks.len().div_ceil(MAX_SYNC_FRAME_ENTRIES);
    let mut messages = Vec::with_capacity(block_chunks + unblock_chunks);

    messages.extend(
        blocks
            .chunks(MAX_SYNC_FRAME_ENTRIES)
            .map(|chunk| MeshMessage::Sync {
                blocks: chunk.to_vec(),
                unblocks: Vec::new(),
            }),
    );
    messages.extend(
        unblocks
            .chunks(MAX_SYNC_FRAME_ENTRIES)
            .map(|chunk| MeshMessage::Sync {
                blocks: Vec::new(),
                unblocks: chunk.to_vec(),
            }),
    );
    messages
}

/// A peer that never reads its ACK must not pin a reader slot forever.
async fn write_ack_with_timeout<W: AsyncWrite + Unpin>(
    stream: &mut W,
    frame: &[u8],
    timeout: Duration,
) -> std::io::Result<()> {
    with_timeout(timeout, async {
        stream.write_all(frame).await?;
        stream.write_all(b"\n").await
    })
    .await
}

async fn with_timeout<F, T>(timeout: Duration, future: F) -> std::io::Result<T>
where
    F: Future<Output = std::io::Result<T>>,
{
    tokio::time::timeout(timeout, future).await.map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::TimedOut, "mesh outbound send timed out")
    })?
}

fn push_frame_bytes(line: &mut Vec<u8>, bytes: &[u8]) -> std::io::Result<bool> {
    if let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
        if line.len() + end > MAX_FRAME {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "mesh frame too large",
            ));
        }
        line.extend_from_slice(&bytes[..=end]);
        return Ok(true);
    }
    if line.len() + bytes.len() > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "mesh frame too large",
        ));
    }
    line.extend_from_slice(bytes);
    Ok(false)
}

async fn read_bounded_frame_with_timeout<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> std::io::Result<Option<Vec<u8>>> {
    tokio::time::timeout(timeout, read_bounded_frame(reader))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "mesh frame read timed out")
        })?
}

async fn read_bounded_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            if line.is_empty() {
                return Ok(None);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "incomplete mesh frame",
            ));
        }
        if push_frame_bytes(&mut line, &chunk[..read])? {
            return Ok(Some(line));
        }
    }
}

fn sign(key: &SigningKey, payload: &[u8]) -> std::io::Result<String> {
    Ok(hex::encode(key.sign(payload).to_bytes()))
}
fn verify(key: &VerifyingKey, payload: &[u8], signature: &str) -> bool {
    let bytes = match hex::decode(signature) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let sig = match Signature::from_slice(&bytes) {
        Ok(sig) => sig,
        Err(_) => return false,
    };
    key.verify(payload, &sig).is_ok()
}

/// Domain-separated transcript head + raw body bytes (F55/#99): the signature
/// binds protocol domain, freshness, sender, recipient, kind, sequence and the
/// exact body serialization.
fn frame_transcript(
    ts_ms: u64,
    nonce: u64,
    seq: u64,
    node_id: u32,
    recipient: u32,
    kind: &str,
    body_bytes: &[u8],
) -> std::io::Result<Vec<u8>> {
    let mut payload =
        serde_json::to_vec(&(SIG_DOMAIN, ts_ms, nonce, seq, node_id, recipient, kind))
            .map_err(std::io::Error::other)?;
    payload.extend_from_slice(body_bytes);
    Ok(payload)
}

/// Kind tag bound into the frame transcript; must match the body variant.
fn kind_tag(message: &WireMessage) -> &'static str {
    match message {
        WireMessage::Standard(MeshMessage::Block(_)) => "block",
        WireMessage::Standard(MeshMessage::Unblock(_)) => "unblock",
        WireMessage::Standard(MeshMessage::Sync { .. }) => "sync",
        WireMessage::Standard(MeshMessage::WalBatch { .. }) => "wal_batch",
        WireMessage::Recovery(RecoveryWireMessage::Frame { .. }) => "recovery_frame",
        WireMessage::Recovery(RecoveryWireMessage::Complete { .. }) => "recovery_complete",
        WireMessage::Recovery(RecoveryWireMessage::Resync { .. }) => "resync",
    }
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Number of recent frame nonces remembered per peer. A replay cache only
/// has to outlive the acceptance window: a nonce older than
/// MAX_CLOCK_SKEW_MS can never pass the timestamp check anyway.
/// F-036: capacity must cover every legal recovery frame, the trailing
/// Complete frame, and concurrent ordinary traffic. MAX_RECOVERY_FRAMES
/// alone is not enough: the completion frame used to be the 4097th nonce.
const MAX_REPLAY_CACHE: usize = MAX_RECOVERY_FRAMES + 4_096;

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Per-process random seed so a restart cannot reproduce another process's
/// nonce stream. N4: `nanos ^ counter` alone could repeat after a restart
/// inside a receiver's replay window (same subsec_nanos + same counter),
/// causing a fail-closed drop. `RandomState` is the stdlib entropy source that
/// needs no extra crate.
static NONCE_SEED: OnceLock<u64> = OnceLock::new();

fn nonce_seed() -> u64 {
    *NONCE_SEED.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    })
}

/// Low 40 bits of `seq` are a monotonic counter; the high 24 bits carry a
/// per-process epoch (F55/#99 F2). `seq` is already inside the signed
/// transcript, so packing the epoch here authenticates a sender restart
/// without a new wire field. A receiver that sees a new epoch knows the
/// sender restarted and rebases instead of rejecting forever.
/// ponytail: 32-bit epoch of 16 ms windows (~2.2 y wrap, resync+restart
/// recovers) + 32-bit counter (~4 G frames per epoch). 16 ms granularity
/// guarantees a restarted sender's epoch is strictly newer than the previous
/// boot's, so receiver/ACK gates never reject a legitimate restart.
const SEQ_COUNTER_BITS: u32 = 32;

/// Boot-time epoch (MESH-08): unix time divided into 16 ms windows over 32
/// bits. Two boots at least 16 ms apart therefore always produce strictly
/// ordered epochs, so restarts rebase without a resync round-trip. A clock
/// step backwards or the ~2.2-year wrap is recovered by the resync
/// handshake, which bumps past the receiver's observed epoch.
fn boot_epoch() -> u64 {
    (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
        >> 4)
        & 0xFFFF_FFFF
}

/// Highest representable epoch in `SEQ_COUNTER_BITS` headroom.
const EPOCH_MAX: u64 = 0xFFFF_FFFF;

/// Largest forward sequence jump accepted within one sender epoch. A frame
/// further ahead is treated as sequence poisoning: it is rejected and the
/// receiver asks the sender to resync into a fresh epoch (F55/#99 F1).
/// ponytail: 2^20 signed frames is the poisoning cost; lower it if abuse
/// shows up, raise it if concurrent sender streams overflow it.
const SEQ_MAX_JUMP: u64 = 1 << 20;

/// Minimum interval between resync requests to the same peer, so a
/// pathological sender cannot turn the resync path into a packet amplifier.
const RESYNC_COOLDOWN: Duration = Duration::from_secs(5);

/// Unique-per-process nonce. Combined with the millisecond timestamp and the
/// Ed25519 transcript over (domain, ts, nonce, seq, sender, recipient, kind,
/// body), a captured frame is distinguishable from a fresh one for as long as
/// the timestamp window is open.
fn next_nonce() -> u64 {
    let count = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or_default();
    // Mix so two processes started in the same nanosecond still differ.
    (nonce_seed() ^ nanos.rotate_left(17) ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1
}

/// Bounded per-peer nonce replay cache.
#[derive(Default)]
struct ReplayCache {
    seen: HashMap<u32, VecDeque<(u64, u64)>>,
    /// O(1) nonce membership per peer, kept in sync with `seen` eviction.
    nonces: HashMap<u32, HashSet<u64>>,
}

/// F-10 Part A: admission outcome distinguishes a plain duplicate (normal
/// steady-state replay defence) from CACHE_FULL — the honest-peer stall cliff
/// (sustained ~136 frames/s for one skew window fills the cache and every
/// further frame fails closed until the window slides). Only CacheFull drives
/// the observable metric; duplicates stay warn-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayAdmission {
    Accepted,
    Duplicate,
    CacheFull,
}

/// F-10 Part A: count of frames rejected because the per-peer replay cache was
/// full inside the skew window (the cliff signal — see ReplayAdmission).
static REPLAY_CACHE_FULL_REJECTIONS: AtomicU64 = AtomicU64::new(0);

/// F-10 Part A: observability hook for dashboards/tests.
pub fn replay_cache_full_rejections() -> u64 {
    REPLAY_CACHE_FULL_REJECTIONS.load(Ordering::Relaxed)
}

impl ReplayCache {
    /// `ts_ms` is the frame timestamp: entries older than the skew window are
    /// evicted on insert, so the cache cannot grow without bound.
    fn insert(&mut self, node_id: u32, ts_ms: u64, nonce: u64, now: u64) -> ReplayAdmission {
        let entries = self.seen.entry(node_id).or_default();
        let nonces = self.nonces.entry(node_id).or_default();
        let cutoff = now.saturating_sub(MAX_CLOCK_SKEW_MS);
        while let Some((ts, old_nonce)) = entries.front().copied() {
            if ts >= cutoff {
                break;
            }
            entries.pop_front();
            nonces.remove(&old_nonce);
        }
        if !nonces.insert(nonce) {
            return ReplayAdmission::Duplicate;
        }
        if entries.len() >= MAX_REPLAY_CACHE {
            // All remaining entries are inside the skew window; dropping one
            // would let its replay pass the timestamp check.
            nonces.remove(&nonce);
            REPLAY_CACHE_FULL_REJECTIONS.fetch_add(1, Ordering::Relaxed);
            return ReplayAdmission::CacheFull;
        }
        entries.push_back((ts_ms, nonce));
        ReplayAdmission::Accepted
    }
}

#[cfg(test)]
mod frame_tests {
    // Golden digest vector (backlog item 3): pins canonical_snapshot_digest.
    // Any change to canonical form or digest construction fails here instead
    // of silently shifting production recovery cursors.
    #[test]
    fn canonical_snapshot_digest_is_pinned() {
        let snapshot = crate::aworset::AworsetSnapshot {
            blocks: vec![ClusterBlockDelta {
                ip: std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)),
                dot: ClusterDot {
                    node_id: 1,
                    incarnation: uuid::Uuid::from_u128(0x1234),
                    counter: 7,
                },
                created_at_ms: 1_700_000_000_000,
                expires_at_ms: u64::MAX,
                tier: 1,
                attestation: None,
            }],
            unblocks: vec![ClusterUnblockDelta {
                ip: std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 2)),
                dot: ClusterDot {
                    node_id: 2,
                    incarnation: uuid::Uuid::from_u128(0x5678),
                    counter: 3,
                },
                removed_by: 0,
                attestation: None,
            }],
            ..Default::default()
        };
        let canonical = super::canonical_snapshot(snapshot).expect("canonical");
        let digest = super::canonical_snapshot_digest(&canonical).expect("digest");
        // Determinism: identical input, identical digest.
        let snapshot2 = crate::aworset::AworsetSnapshot {
            blocks: canonical.blocks.clone(),
            unblocks: canonical.unblocks.clone(),
            ..Default::default()
        };
        let canonical2 = super::canonical_snapshot(snapshot2).expect("canonical 2");
        let digest2 = super::canonical_snapshot_digest(&canonical2).expect("digest 2");
        assert_eq!(digest, digest2, "digest must be deterministic");
        assert_eq!(digest.len(), 64, "sha256 hex length");
        // Pinned vector: recomputed for F-023 (removed_by field added to
        // ClusterUnblockDelta; digest domain bumped to ...-snapshot/v2).
        // If this fails, a serializer or digest change shifted the wire
        // contract — do NOT update the constant without a migration note.
        assert_eq!(
            digest, "eb54b6a430aa5195f90a38c744ae247b5e4c07c1625eca29b1688d30e4df2851",
            "golden digest vector drifted"
        );
    }

    use super::{
        AckEnvelope, Envelope, MAX_CONFIGURED_PEERS, MAX_FRAME, MAX_PEER_READERS,
        MAX_READERS_PER_IP, MAX_SYNC_FRAME_ENTRIES, MeshHandle, MeshMessage, MeshMutationKind,
        MeshPeer, PeerSendOutcome, ReceivedMeshMessage, ReceivedRecovery, RecoveryAssembly,
        RecoveryProof, RecoveryWireMessage, ReplicatedMeshMutation, TombstoneAck, WireMessage,
        canonical_tombstone_acks, chunk_sync, frame_transcript, kind_tag, next_nonce, now_ms,
        push_frame_bytes, read_bounded_frame, read_bounded_frame_with_timeout, sign, valid_message,
        valid_tombstone_acks, validate_bind_args, verify, with_timeout, write_ack_with_timeout,
    };
    use crate::aworset::{
        AworsetBlocklist, ClusterBlockDelta, ClusterDot, ClusterUnblockDelta, PeerEpoch,
    };
    use ed25519_dalek::{SigningKey, VerifyingKey};
    use std::time::Duration;
    use std::{
        collections::HashMap,
        net::{IpAddr, Ipv6Addr},
        sync::Arc,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// Bind a pair of mesh handles to two distinct local ports.
    ///
    /// The ports are reserved first because each handle needs the
    /// other's address in its peer list, and a handle cannot report the
    /// port it got until it is bound. Between the reservation and the
    /// bind, the port can be taken by another test running in parallel
    /// in this same binary - on a kernel that recycles a just-released
    /// ephemeral port, which is what a CI runner does. The failure is
    /// `AddrInUse` and it says nothing about what the test checks.
    ///
    /// So the pair is bound under a retry: a bind that loses the race
    /// releases the port it holds and the pair is reserved again.
    async fn bind_pair(
        state_a: Arc<AworsetBlocklist>,
        state_b: Arc<AworsetBlocklist>,
    ) -> (
        MeshHandle,
        MeshHandle,
        std::net::SocketAddr,
        std::net::SocketAddr,
    ) {
        for _ in 0..8 {
            let addrs = reserve_ports(2).await;
            let (addr_a, addr_b) = (addrs[0], addrs[1]);
            // F-023: attested states — the blocklists sign their ops with the
            // same Ed25519 seeds the transport uses.
            state_a.set_signing_seed(node_keys(TAG_A).0.try_into().expect("seed"));
            state_b.set_signing_seed(node_keys(TAG_B).0.try_into().expect("seed"));
            let a = MeshHandle::bind(
                1,
                state_a.clone(),
                addr_a,
                vec![MeshPeer::new(2, addr_b, node_keys(TAG_B).1)],
                node_keys(TAG_A).0,
            )
            .await;
            let b = MeshHandle::bind(
                2,
                state_b.clone(),
                addr_b,
                vec![MeshPeer::new(1, addr_a, node_keys(TAG_A).1)],
                node_keys(TAG_B).0,
            )
            .await;
            match (a, b) {
                (Ok(a), Ok(b)) => return (a, b, addr_a, addr_b),
                (Err(e), _) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                (Err(e), _) => panic!("bind node A: {e}"),
                (_, Err(e)) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                (_, Err(e)) => panic!("bind node B: {e}"),
            }
        }
        panic!("could not bind a pair of mesh handles");
    }

    /// Reserve `n` distinct free ports.
    ///
    /// Binding to :0 and dropping the probe to learn a free port is a
    /// TOCTOU race: if one probe is released before the next is taken, the
    /// OS can hand the just-released port straight back to the next
    /// probe, and the two handles then want the same port. The second
    /// bind fails with `AddrInUse`, and the test fails for a reason that
    /// has nothing to do with what it tests.
    ///
    /// Every probe is held until every address is known, so the OS cannot
    /// give the same port twice.
    async fn reserve_ports(n: usize) -> Vec<std::net::SocketAddr> {
        let mut probes = Vec::with_capacity(n);
        let mut addrs = Vec::with_capacity(n);
        for _ in 0..n {
            let probe = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("reserve port");
            addrs.push(probe.local_addr().expect("port address"));
            probes.push(probe);
        }
        // Release them all at once, now that every address is known.
        drop(probes);
        addrs
    }

    #[test]
    fn reserved_ports_are_distinct() {
        // The pair-binding tests reserve two ports and then bind both. If
        // the two reservations can come back with the same port, the
        // second bind fails with `AddrInUse` and the test fails for a
        // reason that has nothing to do with what it checks. Holding
        // every probe until every address is known is what makes that
        // impossible: a bound port is not handed out twice.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            for _ in 0..200 {
                let addrs = reserve_ports(2).await;
                assert_ne!(
                    addrs[0], addrs[1],
                    "two reservations returned the same port"
                );
            }
        });
    }

    /// Deterministic Ed25519 test keypairs: every node signs with its own
    /// private key only; peers configure the matching public key.
    /// Returns (private signing key, public verification key).
    pub(super) const TAG_A: u8 = 0xA1;
    pub(super) const TAG_B: u8 = 0xB2;
    pub(super) const TAG_C: u8 = 0xC3;
    pub(super) fn node_keys(tag: u8) -> (Vec<u8>, Vec<u8>) {
        let signing = SigningKey::from_bytes(&[tag; 32]);
        (
            signing.to_bytes().to_vec(),
            signing.verifying_key().as_bytes().to_vec(),
        )
    }

    /// An application ACK is only accepted when it comes from the peer the
    /// request was actually sent to: the claimed node id must be that peer,
    /// and the MAC must verify under that peer's own configured key.
    ///
    /// Without that binding, any configured peer could answer on behalf of
    /// another one and let the sender advance state the intended peer never
    /// received.
    #[test]
    fn application_ack_is_bound_to_the_intended_peer() {
        /// Spawn a fake peer that answers one request with an ACK claiming
        /// `claimed_node_id`, signed with `signing_key`.
        async fn fake_peer(claimed_node_id: u32, signing_key: Vec<u8>) -> std::net::SocketAddr {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("fake peer");
            let address = listener.local_addr().expect("fake peer address");
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept request");
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.contains(&b'\n') {
                    let read = stream.read(&mut chunk).await.expect("read request");
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                }
                // Echo the request nonce and bind the ACK to the requester
                // (recipient): a real peer cannot know the nonce, and the
                // signature covers the requester's identity.
                let request_nonce = serde_json::from_slice::<Envelope>(&request)
                    .map(|env| (env.nonce, env.node_id))
                    .unwrap_or((0, 0));
                let (request_nonce, recipient) = request_nonce;
                let ack_seq = 1u64;
                let ts_ms = now_ms();
                let ack_body =
                    serde_json::to_vec(&(&true, &Some(7u64), &Option::<RecoveryProof>::None))
                        .expect("encode ack body");
                let payload = frame_transcript(
                    ts_ms,
                    request_nonce,
                    ack_seq,
                    claimed_node_id,
                    recipient,
                    "ack",
                    &ack_body,
                )
                .expect("encode ack transcript");
                let sig = sign(
                    &SigningKey::from_bytes(
                        signing_key.as_slice().try_into().expect("32-byte key"),
                    ),
                    &payload,
                )
                .expect("sign ack");
                let ack = AckEnvelope {
                    ts_ms,
                    nonce: request_nonce,
                    seq: ack_seq,
                    node_id: claimed_node_id,
                    recipient,
                    accepted: true,
                    ack_lsn: Some(7),
                    recovery_proof: None,
                    sig,
                };
                let mut frame = serde_json::to_vec(&ack).expect("encode ack");
                frame.push(b'\n');
                let _ = stream.write_all(&frame).await;
            });
            address
        }

        /// Bind a mesh handle whose peer 2 lives at `peer_address` and whose
        /// peer 3 has its own distinct key.
        async fn handle_for(peer_address: std::net::SocketAddr) -> MeshHandle {
            MeshHandle::bind(
                1,
                Arc::new(AworsetBlocklist::new(1)),
                "127.0.0.1:0".parse().expect("listen address"),
                vec![
                    MeshPeer::new(2, peer_address, node_keys(TAG_B).1),
                    MeshPeer::new(
                        3,
                        "127.0.0.1:2".parse().expect("peer address"),
                        node_keys(TAG_C).1,
                    ),
                ],
                node_keys(TAG_A).0,
            )
            .await
            .expect("bind mesh")
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let body = MeshMessage::Sync {
                blocks: Vec::new(),
                unblocks: Vec::new(),
            };

            // Positive control: the intended peer's own key is accepted.
            let honest = fake_peer(2, node_keys(TAG_B).0).await;
            let handle = handle_for(honest).await;
            let acknowledged = handle
                .send_wal_batch(honest, body.clone())
                .await
                .expect("the intended peer's ACK must be accepted");
            assert_eq!(acknowledged, Some(7));
            handle.shutdown();

            // An ACK that claims the intended peer but carries a MAC made
            // with another configured peer's key must be rejected.
            let wrong_key = fake_peer(2, node_keys(TAG_C).0).await;
            let handle = handle_for(wrong_key).await;
            let error = handle
                .send_wal_batch(wrong_key, body.clone())
                .await
                .expect_err("an ACK signed with another peer's key must be rejected");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(
                error.to_string().contains("authentication failed"),
                "unexpected error: {error}"
            );
            handle.shutdown();

            // An ACK that is correctly signed by another configured peer but
            // claims that peer's identity must be rejected as well: the ACK
            // has to come from the peer the request was sent to.
            let other_peer = fake_peer(3, node_keys(TAG_C).0).await;
            let handle = handle_for(other_peer).await;
            let error = handle
                .send_wal_batch(other_peer, body)
                .await
                .expect_err("an ACK from another peer must be rejected");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(
                error.to_string().contains("authentication failed"),
                "unexpected error: {error}"
            );
            handle.shutdown();
        });
    }

    #[test]
    fn two_peer_condition_sync_converges_after_remote_merge() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let blocklist_a = Arc::new(AworsetBlocklist::new(1));
            let blocklist_b = Arc::new(AworsetBlocklist::new(2));
            let (a, b, _addr_a, addr_b) = bind_pair(blocklist_a.clone(), blocklist_b.clone()).await;

            let ip_a = IpAddr::V6(Ipv6Addr::from(0xabcdu128));
            let delta_a = blocklist_a
                .record_ban(ip_a, 60_000, 1)
                .expect("dot counter available");
            let sender = {
                let a = a.clone();
                tokio::spawn(async move { a.broadcast(MeshMessage::Block(delta_a)).await })
            };

            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    for received in b.drain_with_ack().await {
                        match received.message.clone() {
                            MeshMessage::Block(delta) => {
                                blocklist_b.merge_delta(&delta);
                            }
                            MeshMessage::Unblock(delta) => {
                                blocklist_b.merge_unblock_delta(&delta);
                            }
                            MeshMessage::Sync { blocks, unblocks } => {
                                for delta in blocks {
                                    blocklist_b.merge_delta(&delta);
                                }
                                for delta in unblocks {
                                    blocklist_b.merge_unblock_delta(&delta);
                                }
                            }
                            _ => {}
                        }
                        received.acknowledge(true);
                    }
                    if blocklist_b.is_blocked(&ip_a, now_ms()) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("node B should apply node A's state");
            let report = sender.await.expect("sender task");
            assert!(
                report.all_written(),
                "node A should receive an application ACK"
            );

            let ip_b = IpAddr::V6(Ipv6Addr::from(0xdef01234u128));
            blocklist_b
                .record_ban(ip_b, 60_000, 2)
                .expect("dot counter available");
            // The transport must be notified only after the service merges
            // incoming CRDT messages. This condition should schedule repair.
            b.notify_remote_state_applied().await;

            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    for received in a.drain_with_ack().await {
                        match received.message.clone() {
                            MeshMessage::Block(delta) => {
                                blocklist_a.merge_delta(&delta);
                            }
                            MeshMessage::Unblock(delta) => {
                                blocklist_a.merge_unblock_delta(&delta);
                            }
                            MeshMessage::Sync { blocks, unblocks } => {
                                for delta in blocks {
                                    blocklist_a.merge_delta(&delta);
                                }
                                for delta in unblocks {
                                    blocklist_a.merge_unblock_delta(&delta);
                                }
                            }
                            _ => {}
                        }
                        received.acknowledge(true);
                    }
                    if blocklist_a.is_blocked(&ip_b, now_ms()) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("condition-driven repair should converge node A with node B");

            let incarnation = uuid::Uuid::new_v4();
            let wal_batch = MeshMessage::WalBatch {
                source_node_id: 1,
                start_lsn: 10,
                end_lsn: 11,
                mutations: vec![ReplicatedMeshMutation {
                    source_lsn: 11,
                    origin_node_id: 1,
                    origin_incarnation: incarnation.to_string(),
                    origin_counter: 1,
                    ip: IpAddr::V6(Ipv6Addr::from(0xfeed1234u128)),
                    action: MeshMutationKind::Block,
                    created_at_ms: now_ms(),
                    expires_at_ms: None,
                    tier: 2,
                    removed_by: 0,
                    attestation: None,
                }],
            };
            let sender = {
                let a = a.clone();
                tokio::spawn(async move { a.send_wal_batch(addr_b, wal_batch).await })
            };
            let mut wal_ack_seen = false;
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    for received in b.drain_with_ack().await {
                        match received.message.clone() {
                            MeshMessage::WalBatch { end_lsn, .. } => {
                                received.acknowledge_with_lsn(true, Some(end_lsn));
                                wal_ack_seen = true;
                            }
                            _ => received.acknowledge(true),
                        }
                    }
                    if wal_ack_seen {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("receiver should acknowledge the WAL batch boundary");
            assert_eq!(
                sender.await.expect("WAL sender task").expect("WAL ACK"),
                Some(11)
            );

            let rejected = MeshMessage::WalBatch {
                source_node_id: 1,
                start_lsn: 12,
                end_lsn: 12,
                mutations: Vec::new(),
            };
            let rejected_sender = {
                let a = a.clone();
                tokio::spawn(async move { a.send_wal_batch(addr_b, rejected).await })
            };
            let mut rejection_seen = false;
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    for received in b.drain_with_ack().await {
                        match received.message.clone() {
                            MeshMessage::WalBatch { .. } => {
                                received.acknowledge(false);
                                rejection_seen = true;
                            }
                            _ => received.acknowledge(true),
                        }
                    }
                    if rejection_seen {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("receiver should reject the WAL batch");
            assert!(
                rejected_sender
                    .await
                    .expect("rejected WAL sender task")
                    .is_err(),
                "a negative application ACK must not advance the WAL cursor"
            );

            a.shutdown();
            b.shutdown();
        });
    }

    #[test]
    fn delimiter_free_oversized_frame_is_rejected_while_reading() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (mut writer, mut reader) = tokio::io::duplex(MAX_FRAME + 2);
            writer
                .write_all(&vec![b'x'; MAX_FRAME + 1])
                .await
                .expect("write oversized delimiter-free frame");
            let error = read_bounded_frame(&mut reader)
                .await
                .expect_err("oversized frame must be rejected before a delimiter arrives");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        });
    }

    #[test]
    fn incomplete_peer_frame_times_out() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (_writer, mut reader) = tokio::io::duplex(8);
            let error = read_bounded_frame_with_timeout(&mut reader, Duration::from_millis(10))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        });
    }

    #[test]
    fn bind_rejects_invalid_node_key_and_peer_configuration() {
        let valid_key = [7u8; 32];
        let error = validate_bind_args(0, &[], &valid_key).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let error = validate_bind_args(1, &[], &[7u8; 15]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let peers: Vec<MeshPeer> = (0..=MAX_CONFIGURED_PEERS)
            .map(|index| {
                MeshPeer::new(
                    u32::try_from(index + 1).expect("peer node id"),
                    "127.0.0.1:1234".parse().expect("peer address"),
                    vec![9u8; 32],
                )
            })
            .collect();
        let error = validate_bind_args(1, &peers, &valid_key).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let invalid_peer = [MeshPeer::new(
            2,
            "0.0.0.0:1234".parse().expect("unspecified peer"),
            vec![9u8; 32],
        )];
        let error = validate_bind_args(1, &invalid_peer, &valid_key).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn bind_rejects_duplicate_peer_identity_and_reused_keys() {
        let local_seed = [7u8; 32];
        // What a peer must put in `auth_key` to reuse the local identity is
        // the local VERIFYING key (not the private seed).
        let local_key = SigningKey::from_bytes(&local_seed)
            .verifying_key()
            .as_bytes()
            .to_vec();
        let peer_key = SigningKey::from_bytes(&[9u8; 32])
            .verifying_key()
            .as_bytes()
            .to_vec();
        let address = "127.0.0.1:1234".parse().expect("peer address");

        // A peer may not reuse the local verifying key: it would authenticate as us.
        let error = validate_bind_args(
            1,
            &[MeshPeer::new(2, address, local_key.clone())],
            &local_seed,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        // A peer may not claim the local node identity.
        let error = validate_bind_args(
            1,
            &[MeshPeer::new(1, address, peer_key.clone())],
            &local_seed,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        // Peer node identities must be unique.
        let error = validate_bind_args(
            1,
            &[
                MeshPeer::new(2, address, peer_key.clone()),
                MeshPeer::new(2, "127.0.0.1:1235".parse().expect("peer address"), peer_key),
            ],
            &local_seed,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn broadcast_reports_connection_failure_per_peer() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let unavailable_peer = reserve_ports(1).await.remove(0);

            let handle = MeshHandle::bind(
                1,
                Arc::new(AworsetBlocklist::new(1)),
                "127.0.0.1:0".parse().expect("listen address"),
                vec![MeshPeer::new(2, unavailable_peer, vec![9u8; 32])],
                vec![7; 32],
            )
            .await
            .expect("mesh listener");

            let report = handle
                .broadcast(MeshMessage::Sync {
                    blocks: Vec::new(),
                    unblocks: Vec::new(),
                })
                .await;

            assert_eq!(report.peers.len(), 1);
            assert_eq!(report.written_count(), 0);
            assert_eq!(report.failed_count(), 1);
            assert!(!report.all_written());
            assert!(matches!(
                &report.peers[0].outcome,
                PeerSendOutcome::Failed { .. }
            ));
            handle.shutdown();
        });
    }

    #[test]
    fn shutdown_releases_mesh_listener() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let address = reserve_ports(1).await.remove(0);

            let handle = MeshHandle::bind(
                1,
                Arc::new(AworsetBlocklist::new(1)),
                address,
                Vec::new(),
                vec![7; 32],
            )
            .await
            .expect("mesh listener");
            handle.shutdown();

            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    match TcpListener::bind(address).await {
                        Ok(listener) => {
                            drop(listener);
                            break;
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                    }
                }
            })
            .await
            .expect("mesh listener should release its socket after shutdown");
        });
    }

    #[test]
    fn rejects_future_creation_time_that_would_poison_hlc() {
        let delta = ClusterBlockDelta {
            ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
            dot: ClusterDot {
                node_id: 7,
                incarnation: uuid::Uuid::new_v4(),
                counter: 1,
            },
            created_at_ms: u64::MAX,
            expires_at_ms: u64::MAX,
            tier: 1,
            attestation: None,
        };
        assert!(!valid_message(&MeshMessage::Block(delta), 1_000));
    }

    #[test]
    fn rejects_missing_incarnation_in_block_and_unblock_messages() {
        let ip = IpAddr::V6(Ipv6Addr::LOCALHOST);
        let now = now_ms();
        let block = ClusterBlockDelta {
            ip,
            dot: ClusterDot {
                node_id: 7,
                incarnation: uuid::Uuid::nil(),
                counter: 1,
            },
            created_at_ms: now,
            expires_at_ms: now.saturating_add(60_000),
            tier: 1,
            attestation: None,
        };
        assert!(!valid_message(&MeshMessage::Block(block.clone()), now));
        assert!(!valid_message(
            &MeshMessage::Unblock(ClusterUnblockDelta {
                ip,
                dot: block.dot,
                removed_by: 0,
                attestation: None,
            }),
            now
        ));
    }

    #[test]
    fn rejects_sync_messages_over_entry_budget() {
        let blocks: Vec<_> = (0..=MAX_SYNC_FRAME_ENTRIES)
            .map(|counter| ClusterBlockDelta {
                ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                dot: ClusterDot {
                    node_id: 7,
                    incarnation: uuid::Uuid::new_v4(),
                    counter: counter as u64,
                },
                created_at_ms: 0,
                expires_at_ms: u64::MAX,
                tier: 1,
                attestation: None,
            })
            .collect();
        assert!(!valid_message(
            &MeshMessage::Sync {
                blocks,
                unblocks: Vec::new()
            },
            1_000,
        ));
    }

    #[test]
    fn sync_chunking_preserves_all_deltas_and_bounds_each_message() {
        let blocks: Vec<_> = (0..300u128)
            .map(|ip| ClusterBlockDelta {
                ip: IpAddr::V6(Ipv6Addr::from(ip)),
                dot: ClusterDot {
                    node_id: 7,
                    incarnation: uuid::Uuid::new_v4(),
                    counter: ip as u64,
                },
                created_at_ms: u64::MAX,
                expires_at_ms: u64::MAX,
                tier: 3,
                attestation: None,
            })
            .collect();
        let unblocks: Vec<_> = (300..570u128)
            .map(|ip| ClusterUnblockDelta {
                ip: IpAddr::V6(Ipv6Addr::from(ip)),
                dot: ClusterDot {
                    node_id: 8,
                    incarnation: uuid::Uuid::new_v4(),
                    counter: ip as u64,
                },
                removed_by: 0,
                attestation: None,
            })
            .collect();

        let messages = chunk_sync(&blocks, &unblocks);
        let mut block_count = 0;
        let mut unblock_count = 0;
        for message in messages {
            if let MeshMessage::Sync { blocks, unblocks } = message {
                assert!(blocks.len() + unblocks.len() <= MAX_SYNC_FRAME_ENTRIES);
                block_count += blocks.len();
                unblock_count += unblocks.len();
            } else {
                panic!("chunk_sync must emit only Sync messages");
            }
        }
        assert_eq!(block_count, 300);
        assert_eq!(unblock_count, 270);
    }

    #[test]
    fn maximum_sync_chunk_fits_authenticated_wire_frame() {
        let blocks: Vec<_> = (0..MAX_SYNC_FRAME_ENTRIES)
            .map(|_| ClusterBlockDelta {
                ip: IpAddr::V6(Ipv6Addr::from(u128::MAX)),
                dot: ClusterDot {
                    node_id: u32::MAX,
                    incarnation: uuid::Uuid::new_v4(),
                    counter: u64::MAX,
                },
                created_at_ms: u64::MAX,
                expires_at_ms: u64::MAX,
                tier: u8::MAX,
                attestation: None,
            })
            .collect();
        let message = MeshMessage::Sync {
            blocks,
            unblocks: Vec::new(),
        };
        let envelope = Envelope {
            ts_ms: u64::MAX,
            nonce: u64::MAX,
            seq: u64::MAX,
            node_id: u32::MAX,
            recipient: u32::MAX,
            kind: "sync".to_string(),
            body: WireMessage::Standard(message),
            sig: "0".repeat(128),
        };
        let encoded = serde_json::to_vec(&envelope).expect("serialize worst-case sync frame");
        assert!(
            encoded.len() <= MAX_FRAME,
            "encoded frame is {} bytes",
            encoded.len()
        );
    }

    #[test]
    fn outbound_send_deadline_releases_stalled_send() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let error = with_timeout(
                Duration::from_millis(10),
                std::future::pending::<std::io::Result<()>>(),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        });
    }

    #[test]
    fn accepts_frame_at_limit_with_delimiter() {
        let mut frame = Vec::new();
        assert!(!push_frame_bytes(&mut frame, &vec![b'x'; MAX_FRAME]).unwrap());
        assert!(push_frame_bytes(&mut frame, b"\n").unwrap());
        assert_eq!(frame.len(), MAX_FRAME + 1);
        assert_eq!(frame.last(), Some(&b'\n'));
    }

    #[test]
    fn rejects_oversized_frame_before_appending_more_bytes() {
        let mut frame = Vec::new();
        assert!(!push_frame_bytes(&mut frame, &vec![b'x'; MAX_FRAME]).unwrap());
        let error = push_frame_bytes(&mut frame, b"x").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(frame.len(), MAX_FRAME);
    }

    #[test]
    fn rejects_oversized_frame_when_delimiter_arrives_late() {
        let mut frame = vec![b'x'; MAX_FRAME];
        let error = push_frame_bytes(&mut frame, b"x\n").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(frame.len(), MAX_FRAME);
    }

    /// F-07 (chat reshape): the ticket as written (tests/ corpus over a private
    /// decode fn) is unlandable — `Envelope` is crate-private, so a tests/
    /// harness cannot reach decode. The landed shape is the guard property,
    /// asserted IN-CRATE over deterministic garbage: arbitrary byte lines fed
    /// through `push_frame_bytes` (chunked, delimiter split arbitrarily) must
    /// only ever produce Ok/Err(InvalidData|UnexpectedEof-style) — never panic,
    /// never grow past MAX_FRAME. serde enum/nesting classes are dead here: the
    /// payload is a typed struct with `cidr: None` (enforce.rs debug_assert)
    /// and serde_json's recursion limit fires at 128.
    #[test]
    fn f07_garbage_lines_never_panic_and_respect_max_frame() {
        // xorshift deterministic "corpus" — no proptest dep, reproducible.
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _case in 0..2048 {
            let len = (next() % (MAX_FRAME as u64 + 64)) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| (next() & 0xFF) as u8).collect();
            // split at an arbitrary point; halves may contain the delimiter
            let split = (next() as usize) % (len + 1);
            let mut line = Vec::with_capacity(4096);
            let a = push_frame_bytes(&mut line, &bytes[..split]);
            let b = push_frame_bytes(&mut line, &bytes[split..]);
            for res in [a, b] {
                if let Err(e) = res {
                    assert_eq!(
                        e.kind(),
                        std::io::ErrorKind::InvalidData,
                        "only the MAX_FRAME bound may reject"
                    );
                }
            }
            assert!(
                line.len() <= MAX_FRAME,
                "frame buffer must never exceed MAX_FRAME"
            );
        }
        // Random halves almost always contain a newline (each push takes the
        // frame-complete branch and stops at it), so the corpus above cannot
        // reach the rejection path by chance. Pin it directly, both ways:
        // (1) a single oversized newline-free input, (2) cumulative overflow
        // across pushes — the no-op-Ok impl passes every per-case assert.
        let oversized = vec![b'x'; MAX_FRAME + 1];
        let mut line = Vec::with_capacity(MAX_FRAME + 16);
        let err = push_frame_bytes(&mut line, &oversized)
            .expect_err("MAX_FRAME+1 input must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        let half = vec![b'y'; MAX_FRAME / 2 + 8];
        let mut line = Vec::new();
        assert!(!push_frame_bytes(&mut line, &half).expect("first half fits"));
        let err = push_frame_bytes(&mut line, &half)
            .expect_err("cumulative push overflow must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(line.len() <= MAX_FRAME);
    }

    #[test]
    fn full_sync_recovery_requires_receiver_digest_proof_before_cursor_release() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let sender_state = Arc::new(AworsetBlocklist::new(1));
            let receiver_state = Arc::new(AworsetBlocklist::new(2));
            // F-023: seed BEFORE creating ops so the unblock tombstone is
            // attested by its remover (bind_pair seeds idempotently later).
            sender_state.set_signing_seed(node_keys(TAG_A).0.try_into().expect("seed"));
            receiver_state.set_signing_seed(node_keys(TAG_B).0.try_into().expect("seed"));
            let ip = IpAddr::V6(Ipv6Addr::from(0xfeedbeefu128));
            sender_state
                .record_ban(ip, 60_000, 2)
                .expect("dot counter available");
            // F-037: an unblock creates tombstone metadata and a peer
            // acknowledgment. The completion digest must still match, because
            // that metadata is local and never travels on the wire.
            sender_state.record_unban(ip);
            let (sender, receiver, _sender_addr, receiver_addr) =
                bind_pair(sender_state.clone(), receiver_state.clone()).await;
            sender
                .request_full_sync(receiver_addr, 17, sender_state.export_snapshot())
                .await;
            sender
                .request_full_sync(receiver_addr, 99, sender_state.export_snapshot())
                .await;
            assert!(sender.completed_recovery(receiver_addr).await.is_none());
            let completed = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    for received in receiver.drain_with_ack().await {
                        match received.message.clone() {
                            MeshMessage::Block(d) => {
                                receiver_state.merge_delta(&d);
                            }
                            MeshMessage::Unblock(d) => {
                                receiver_state.merge_unblock_delta(&d);
                            }
                            MeshMessage::Sync { blocks, unblocks } => {
                                for d in blocks {
                                    receiver_state.merge_delta(&d);
                                }
                                for d in unblocks {
                                    receiver_state.merge_unblock_delta(&d);
                                }
                            }
                            _ => {}
                        }
                        // The test applies the full snapshot before this acknowledgement;
                        // it has no receiver WAL cursor to report.
                        received.acknowledge_durable(true);
                    }
                    if let Some(done) = sender.completed_recovery(receiver_addr).await {
                        break done;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("receiver confirms fixed snapshot");
            assert!(completed.0 > 0);
            assert_eq!(completed.1, 17);
            assert!(
                sender.recovery_completion_pending(receiver_addr).await,
                "proof must remain gated until cursor owner consumes boundary"
            );
            // The snapshot carries both a block and its tombstone; the
            // receiver applies the unblock, so the address must be cleared
            // and the tombstone metadata must arrive.
            assert!(!receiver_state.is_blocked(&ip, now_ms()));
            assert!(
                !receiver_state.export_snapshot().tombstone_epochs.is_empty(),
                "the unblock tombstone must survive recovery"
            );
            sender
                .acknowledge_recovery_cursor(receiver_addr, completed.0, completed.1)
                .await;
            assert!(!sender.recovery_completion_pending(receiver_addr).await);
            sender.shutdown();
            receiver.shutdown();
        });
    }

    /// A recovery completion body is covered by the frame MAC, and the
    /// receiver re-serializes the deserialized body before verifying it.
    /// The tombstone-ack map must therefore serialize deterministically:
    /// with a hash map the sender and the receiver can compute different
    /// MAC inputs and a valid completion is rejected. The map is also
    /// tamper-evident: changing one acknowledgment must break the MAC.
    #[test]
    fn recovery_completion_mac_is_stable_across_multiple_tombstone_acks() {
        let epoch = |peer_node_id: u32, epoch: u64| PeerEpoch {
            peer_node_id,
            incarnation: uuid::Uuid::from_u128(peer_node_id as u128),
            epoch,
            last_acknowledged_lsn: epoch * 10,
            tombstone_expiry_epoch: epoch + 1,
        };
        let acks = vec![
            TombstoneAck {
                peer_node_id: 3,
                epoch: epoch(3, 9),
            },
            TombstoneAck {
                peer_node_id: 7,
                epoch: epoch(7, 3),
            },
            TombstoneAck {
                peer_node_id: 11,
                epoch: epoch(11, 1),
            },
        ];
        let body = WireMessage::Recovery(RecoveryWireMessage::Complete {
            generation: 4,
            recovery_id: uuid::Uuid::from_u128(0xfeed),
            boundary_lsn: 128,
            snapshot_digest: "a".repeat(64),
            frame_count: 2,
            tombstone_acks: acks.clone(),
        });
        let ts_ms = now_ms();
        let node_id = 2u32;
        let (priv_b, pub_b) = node_keys(TAG_B);
        let vk_b =
            VerifyingKey::from_bytes(&pub_b.as_slice().try_into().expect("32B")).expect("vk");
        // The sender signs the domain-separated transcript: head tuple plus
        // the canonical serialization of the body.
        let nonce = 0x0BAD_C0DE_0BAD_C0DEu64;
        let seq = 1u64;
        let recipient = 1u32;
        let kind = kind_tag(&body);
        let payload = frame_transcript(
            ts_ms,
            nonce,
            seq,
            node_id,
            recipient,
            kind,
            &serde_json::to_vec(&body).expect("canonical body"),
        )
        .expect("canonical payload");
        let sig = sign(
            &SigningKey::from_bytes(&priv_b.as_slice().try_into().expect("32B")),
            &payload,
        )
        .expect("sign");
        let frame = serde_json::to_vec(&Envelope {
            ts_ms,
            nonce,
            seq,
            node_id,
            recipient,
            kind: kind.to_string(),
            body: body.clone(),
            sig,
        })
        .expect("frame");

        // The receiver parses the frame into fresh instances and re-serializes
        // the body for verification: the signature must still verify.
        let envelope: Envelope = serde_json::from_slice(&frame).expect("parse envelope");
        let receiver_payload = frame_transcript(
            envelope.ts_ms,
            envelope.nonce,
            envelope.seq,
            envelope.node_id,
            envelope.recipient,
            &envelope.kind,
            &serde_json::to_vec(&envelope.body).expect("receiver body"),
        )
        .expect("receiver payload");
        assert_eq!(
            receiver_payload, payload,
            "completion body must serialize identically on both sides"
        );
        assert!(
            verify(&vk_b, &receiver_payload, &envelope.sig),
            "a valid multi-entry completion must pass signature verification"
        );

        // Tampering with a single acknowledgment must invalidate the signature.
        let mut tampered = acks.clone();
        tampered[1].epoch = epoch(7, 4);
        assert!(
            valid_tombstone_acks(&tampered),
            "the tampered list is well formed; only the signature may reject it"
        );
        let tampered_body = WireMessage::Recovery(RecoveryWireMessage::Complete {
            generation: 4,
            recovery_id: uuid::Uuid::from_u128(0xfeed),
            boundary_lsn: 128,
            snapshot_digest: "a".repeat(64),
            frame_count: 2,
            tombstone_acks: tampered,
        });
        let tampered_envelope = Envelope {
            body: tampered_body.clone(),
            ..envelope.clone()
        };
        let wire = serde_json::to_vec(&tampered_envelope).expect("tampered wire frame");
        let parsed: Envelope = serde_json::from_slice(&wire).expect("parse tampered frame");
        let tampered_payload = frame_transcript(
            parsed.ts_ms,
            parsed.nonce,
            parsed.seq,
            parsed.node_id,
            parsed.recipient,
            &parsed.kind,
            &serde_json::to_vec(&parsed.body).expect("tampered body"),
        )
        .expect("tampered payload");
        assert_eq!(
            frame_transcript(
                parsed.ts_ms,
                parsed.nonce,
                parsed.seq,
                parsed.node_id,
                parsed.recipient,
                &parsed.kind,
                &serde_json::to_vec(&tampered_body).expect("sender-side body"),
            )
            .expect("sender-side payload"),
            tampered_payload,
            "tampered payload must use the receiver's canonical transcript"
        );
        assert!(
            !verify(&vk_b, &tampered_payload, &envelope.sig),
            "a modified tombstone acknowledgment must fail signature verification"
        );
    }

    #[test]
    fn recovery_completion_tombstone_acks_are_canonically_ordered() {
        let epoch = |peer_node_id: u32, epoch: u64| PeerEpoch {
            peer_node_id,
            incarnation: uuid::Uuid::from_u128(peer_node_id as u128),
            epoch,
            last_acknowledged_lsn: epoch * 10,
            tombstone_expiry_epoch: epoch + 1,
        };
        // The same logical acknowledgments inserted in different orders must
        // produce the same canonical list: the list is part of the MAC-covered
        // completion body, so hash iteration order must not reach the wire.
        let mut first: HashMap<u32, PeerEpoch> = HashMap::new();
        first.insert(11, epoch(11, 1));
        first.insert(3, epoch(3, 9));
        first.insert(7, epoch(7, 3));
        let mut second: HashMap<u32, PeerEpoch> = HashMap::new();
        second.insert(7, epoch(7, 3));
        second.insert(11, epoch(11, 1));
        second.insert(3, epoch(3, 9));

        let canonical_first = canonical_tombstone_acks(first);
        let canonical_second = canonical_tombstone_acks(second);
        assert_eq!(
            canonical_first, canonical_second,
            "acknowledgment order must not depend on hash iteration order"
        );
        assert_eq!(
            canonical_first
                .iter()
                .map(|ack| ack.peer_node_id)
                .collect::<Vec<_>>(),
            vec![3, 7, 11],
            "the MAC-covered list must be ordered by peer node id"
        );

        // Two nodes holding the same acknowledgments sign identical bytes.
        let completion = |acks: Vec<TombstoneAck>| {
            WireMessage::Recovery(RecoveryWireMessage::Complete {
                generation: 4,
                recovery_id: uuid::Uuid::from_u128(0xfeed),
                boundary_lsn: 128,
                snapshot_digest: "a".repeat(64),
                frame_count: 2,
                tombstone_acks: acks,
            })
        };
        assert_eq!(
            serde_json::to_vec(&completion(canonical_first)).expect("body a"),
            serde_json::to_vec(&completion(canonical_second)).expect("body b"),
            "canonical ordering must make the MAC-covered bytes identical"
        );
    }
    /// A captured frame must not be accepted twice inside the skew window.
    /// The timestamp check alone admits it: the MAC is valid and the clock
    /// has not moved. This is the regression test for the replay defence.
    /// F-037: the recovery digest must cover only the replicated projection.
    /// Sender-local tombstone/ack metadata must not change it.
    #[test]
    fn recovery_digest_ignores_sender_local_metadata() {
        use crate::aworset::AworsetSnapshot;
        let dot = ClusterDot {
            node_id: 7,
            incarnation: uuid::Uuid::from_u128(7),
            counter: 3,
        };
        let block = ClusterBlockDelta {
            ip: IpAddr::V6(Ipv6Addr::from(1u128)),
            dot,
            created_at_ms: 1_000,
            expires_at_ms: u64::MAX,
            tier: 1,
            attestation: None,
        };
        let unblock = ClusterUnblockDelta {
            ip: IpAddr::V6(Ipv6Addr::from(1u128)),
            dot,
            removed_by: 0,
            attestation: None,
        };
        let mut with_metadata = AworsetSnapshot {
            blocks: vec![block.clone()],
            unblocks: vec![unblock.clone()],
            tombstone_epochs: vec![((unblock.ip, dot.node_id, dot.incarnation), 9)],
            tombstone_peer_epochs: vec![(
                (unblock.ip, dot.node_id, dot.incarnation),
                vec![(2u32, 4u64)],
            )],
            peer_acks: vec![(2u32, 4u64, 17u64)],
        };
        let without_metadata = AworsetSnapshot {
            blocks: vec![block],
            unblocks: vec![unblock],
            ..AworsetSnapshot::default()
        };
        assert_eq!(
            super::canonical_snapshot_digest(&with_metadata).expect("digest"),
            super::canonical_snapshot_digest(&without_metadata).expect("digest"),
            "sender-local checkpoint metadata must not be part of the wire digest"
        );
        with_metadata.peer_acks.push((3u32, 1u64, 0u64));
        assert_eq!(
            super::canonical_snapshot_digest(&with_metadata).expect("digest"),
            super::canonical_snapshot_digest(&without_metadata).expect("digest"),
        );
    }

    #[test]
    fn replay_cache_rejects_a_duplicated_nonce() {
        use super::ReplayAdmission;
        let mut cache = super::ReplayCache::default();
        let now = 1_000_000;
        assert_eq!(
            cache.insert(7, now, 42, now),
            ReplayAdmission::Accepted,
            "first delivery of a nonce is accepted"
        );
        assert_eq!(
            cache.insert(7, now, 42, now),
            ReplayAdmission::Duplicate,
            "the same frame replayed inside the skew window is rejected"
        );
        assert_eq!(
            cache.insert(7, now, 43, now),
            ReplayAdmission::Accepted,
            "a different nonce from the same peer is accepted"
        );
        assert_eq!(
            cache.insert(8, now, 42, now),
            ReplayAdmission::Accepted,
            "the same nonce from another peer is independent"
        );
    }

    /// The cache is bounded by the skew window: once a frame's timestamp
    /// leaves the window it can never pass verification, so it is evicted
    /// rather than remembered forever.
    #[test]
    fn replay_cache_evicts_entries_outside_the_skew_window() {
        let mut cache = super::ReplayCache::default();
        let now = 10_000_000;
        assert_eq!(
            cache.insert(7, now, 1, now),
            super::ReplayAdmission::Accepted
        );
        let later = now + super::MAX_CLOCK_SKEW_MS + 1;
        assert_eq!(
            cache.insert(7, later, 1, later),
            super::ReplayAdmission::Accepted,
            "an entry older than the skew window is evicted, not replayed"
        );
        let bounded: usize = cache
            .seen
            .values()
            .map(std::collections::VecDeque::len)
            .sum();
        assert!(
            bounded <= super::MAX_REPLAY_CACHE,
            "cache stayed bounded at {bounded}"
        );
    }

    /// Two frames signed by the same node must differ in their MAC-covered
    /// bytes, so a replay is detectable at all.
    #[test]
    fn nonce_changes_the_signed_payload() {
        let body = MeshMessage::Sync {
            blocks: Vec::new(),
            unblocks: Vec::new(),
        };
        let body_bytes = serde_json::to_vec(&body).expect("body");
        let a = frame_transcript(1, 1, 1, 2, 3, "sync", &body_bytes).expect("payload a");
        let b = frame_transcript(1, 2, 1, 2, 3, "sync", &body_bytes).expect("payload b");
        let key = SigningKey::from_bytes(&[7u8; 32]);
        assert_ne!(a, b, "nonce must be inside the signature input");
        assert_ne!(
            sign(&key, &a).expect("sign a"),
            sign(&key, &b).expect("sign b"),
            "the same body signed twice must not produce the same signature"
        );
    }

    #[test]
    fn per_ip_reader_limit_drops_excess_connection_without_reader_permit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let mut bound = None;
            for _ in 0..8 {
                let candidate = reserve_ports(1).await.remove(0);
                let handle = MeshHandle::bind(
                    1,
                    Arc::new(AworsetBlocklist::new(1)),
                    candidate,
                    Vec::new(),
                    node_keys(TAG_A).0,
                )
                .await;
                match handle {
                    Ok(handle) => {
                        bound = Some((handle, candidate));
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
                    Err(error) => panic!("bind: {error}"),
                }
            }
            let (h, address) = bound.expect("bind mesh handle");
            let ip = address.ip();
            for _ in 0..MAX_READERS_PER_IP {
                assert!(h.try_reserve_reader(ip), "per-IP slot available");
            }
            assert!(
                !h.try_reserve_reader(ip),
                "an excess connection from the same IP must be rejected"
            );
            assert_eq!(h.readers.available_permits(), MAX_PEER_READERS);

            let mut extra = TcpStream::connect(address).await.expect("connect");
            let mut buf = [0u8; 8];
            match tokio::time::timeout(Duration::from_millis(500), extra.read(&mut buf)).await {
                Ok(Ok(0)) => {}
                Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                other => panic!("excess connection was not closed: {other:?}"),
            }
            assert_eq!(
                h.readers.available_permits(),
                MAX_PEER_READERS,
                "rejected connection must not take a global reader permit"
            );

            let other_ip: IpAddr = "127.0.0.2".parse().expect("other IP");
            assert!(h.try_reserve_reader(other_ip), "other IPs stay independent");
            h.release_reader(ip);
            assert!(h.try_reserve_reader(ip), "released slot is reusable");
            h.shutdown();
        });
    }

    /// F-021: release must canonicalize the same way reservation does, or a
    /// dual-stack peer leaks its per-IP slot forever.
    /// Mutation: drop the `canonical_ip` in release_reader and the slot
    /// bucket survives the release -> assertion fails.
    #[test]
    fn reader_release_matches_canonical_reservation_key() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let mut bound = None;
            for _ in 0..8 {
                let candidate = reserve_ports(1).await.remove(0);
                match MeshHandle::bind(
                    1,
                    Arc::new(AworsetBlocklist::new(1)),
                    candidate,
                    Vec::new(),
                    node_keys(TAG_A).0,
                )
                .await
                {
                    Ok(handle) => {
                        bound = Some(handle);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
                    Err(error) => panic!("bind: {error}"),
                }
            }
            let h = bound.expect("bind mesh handle");
            let v4: IpAddr = "127.0.0.1".parse().expect("v4 ip");
            let mapped: IpAddr = "::ffff:7f00:1".parse().expect("mapped v6 ip");
            assert!(
                h.try_reserve_reader(v4),
                "reservation uses the canonical v4 bucket"
            );
            h.release_reader(mapped);
            assert!(
                h.reader_ips
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty(),
                "release via the IPv4-mapped form must clear the reservation"
            );
            h.shutdown();
        });
    }

    /// F-022: an unopenable parent directory must surface as an error — the
    /// directory fsync is what makes the rename crash-durable.
    /// Mutation: ignore open/sync errors again and expect_err fails.
    #[test]
    fn sync_parent_dir_surfaces_unopenable_directory() {
        let err = MeshHandle::sync_parent_dir(std::path::Path::new(
            "/nonexistent-ramshield-dir-xyz/state.json",
        ))
        .expect_err("an unopenable parent directory must be an error");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        let tmp = std::env::temp_dir().join(format!("ramshield-sync-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("temp dir");
        MeshHandle::sync_parent_dir(&tmp.join("state.json")).expect("real dir syncs");
        // R-001: a bare relative filename's parent is "" — must sync "." not "".
        MeshHandle::sync_parent_dir(std::path::Path::new("state.json"))
            .expect("empty parent normalizes to the current directory");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn stalled_ack_write_times_out_and_writes_delimiter() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            // Buffer full and no reader: the ACK write cannot complete.
            let (mut writer, _reader) = tokio::io::duplex(1);
            let write = tokio::time::timeout(
                Duration::from_millis(500),
                write_ack_with_timeout(&mut writer, &[b'a'; 64], Duration::from_millis(10)),
            )
            .await
            .expect("stalled ACK write must be bounded");
            assert_eq!(write.unwrap_err().kind(), std::io::ErrorKind::TimedOut);

            let (mut writer, mut reader) = tokio::io::duplex(128);
            write_ack_with_timeout(&mut writer, b"ack", Duration::from_millis(100))
                .await
                .expect("bounded ACK write");
            drop(writer);
            let mut frame = Vec::new();
            reader.read_to_end(&mut frame).await.expect("read ACK");
            assert_eq!(frame, b"ack\n");
        });
    }

    #[test]
    fn f10_cache_full_rejection_drives_the_metric() {
        use super::{ReplayAdmission, replay_cache_full_rejections};
        let mut cache = super::ReplayCache::default();
        let now = 2_000_000;
        for nonce in 1..=super::MAX_REPLAY_CACHE as u64 {
            assert_eq!(cache.insert(9, now, nonce, now), ReplayAdmission::Accepted);
        }
        // duplicate: must NOT drive the cliff metric (no fetch_add on the
        // Duplicate arm — verified by inspection; a global counter read would
        // race with the parallel full-cache test, so no equality assert here).
        assert_eq!(cache.insert(9, now, 1, now), ReplayAdmission::Duplicate);
        // full: must drive it. Parallel tests also bump the global counter, so
        // assert monotonic increase, not an exact delta.
        let before = replay_cache_full_rejections();
        assert_eq!(
            cache.insert(9, now, super::MAX_REPLAY_CACHE as u64 + 1, now),
            ReplayAdmission::CacheFull
        );
        assert!(
            replay_cache_full_rejections() > before,
            "CacheFull rejection must drive the F-10 cliff metric"
        );
    }

    #[test]
    fn replay_cache_rejects_new_frames_when_full_inside_skew_window() {
        use super::ReplayAdmission;
        let mut cache = super::ReplayCache::default();
        let now = 1_000_000;
        for nonce in 1..=super::MAX_REPLAY_CACHE as u64 {
            assert_eq!(cache.insert(7, now, nonce, now), ReplayAdmission::Accepted);
        }
        assert_eq!(
            cache.insert(7, now, super::MAX_REPLAY_CACHE as u64 + 1, now),
            ReplayAdmission::CacheFull,
            "all entries are still fresh; evicting one would admit its replay"
        );
        assert_eq!(
            cache.insert(7, now, 1, now),
            ReplayAdmission::Duplicate,
            "a cached replay stays rejected at capacity"
        );
        let later = now + super::MAX_CLOCK_SKEW_MS + 1;
        assert_eq!(
            cache.insert(7, later, super::MAX_REPLAY_CACHE as u64 + 1, later),
            ReplayAdmission::Accepted,
            "entries outside the skew window are evicted"
        );
        let bounded: usize = cache
            .seen
            .values()
            .map(std::collections::VecDeque::len)
            .sum();
        assert_eq!(bounded, 1);
    }

    /// A recovery completion proof is only valid if the receiver can show a
    /// durable local LSN. Without it the sender could advance its WAL cursor
    /// while the receiver loses the acknowledged state on restart.
    #[test]
    fn recovery_completion_proof_requires_a_durable_ack_lsn() {
        let generation = 7;
        let recovery_id = uuid::Uuid::from_u128(99);
        let boundary_lsn = 128;
        let snapshot_digest = "a".repeat(64);
        let proof = RecoveryProof {
            generation,
            recovery_id,
            boundary_lsn,
            snapshot_digest: snapshot_digest.clone(),
            frame_count: 1,
            receiver_ack_lsn: None,
            tombstone_digest: String::new(),
        };
        let sessions = std::sync::Arc::new(std::sync::Mutex::new(HashMap::from([(
            2u32,
            RecoveryAssembly {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest: snapshot_digest.clone(),
                frame_count: 1,
                frames: vec![None],
                entry_count: 0,
                completed_proof: Some(proof),
            },
        )])));
        let (ack_tx, mut ack_rx) = tokio::sync::oneshot::channel();
        ReceivedMeshMessage {
            message: MeshMessage::Sync {
                blocks: vec![],
                unblocks: vec![],
            },
            sender_node_id: 2,
            recovery: Some(ReceivedRecovery::Complete {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest,
                frame_count: 1,
            }),
            blocklist: Arc::new(AworsetBlocklist::new(1)),
            receiver_recovery: sessions,
            ack: Some(ack_tx),
        }
        .acknowledge_with_lsn(true, None);

        let ack = ack_rx.try_recv().expect("receiver answered");
        assert!(!ack.accepted, "non-durable recovery must not be accepted");
        assert!(
            ack.recovery_proof.is_none(),
            "no completion proof without a durable local LSN"
        );
    }

    /// N4: nonces from next_nonce must never repeat within a window (a repeat
    /// across a sender restart would trip the receiver replay cache).
    #[test]
    fn nonces_never_repeat() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..4096 {
            assert!(seen.insert(next_nonce()), "nonce repeated");
        }
    }

    /// F57-N3: completing a recovery must refund the session's global budget    /// (entry_count + frames) so repeated recoveries cannot permanently
    /// exhaust MAX_RECOVERY_TOTAL_ENTRIES. The proof must stay idempotent.
    #[test]
    fn completed_recovery_refunds_the_global_budget() {
        let generation = 7u64;
        let recovery_id = uuid::Uuid::from_u128(99);
        let boundary_lsn = 128u64;
        let snap = super::canonical_snapshot(super::AworsetSnapshot::default()).expect("canonical");
        let digest = super::canonical_snapshot_digest(&snap).expect("digest");
        let sessions = std::sync::Arc::new(std::sync::Mutex::new(HashMap::from([(
            2u32,
            RecoveryAssembly {
                generation,
                recovery_id,
                boundary_lsn,
                snapshot_digest: digest.clone(),
                frame_count: 1,
                frames: vec![Some(super::RecoveryFramePayload {
                    blocks: vec![],
                    unblocks: vec![],
                })],
                entry_count: super::MAX_RECOVERY_TOTAL_ENTRIES,
                completed_proof: None,
            },
        )])));
        let proof = super::complete_recovery(
            &sessions,
            2,
            generation,
            recovery_id,
            boundary_lsn,
            &digest,
            1,
            None,
            &crate::aworset::AworsetSnapshot::default(),
        )
        .expect("well-formed recovery completes");
        let guard = sessions.lock().unwrap_or_else(|error| error.into_inner());
        let session = guard.get(&2).expect("session present");
        assert!(
            session.completed_proof.is_some(),
            "completion keeps the proof for idempotent replay"
        );
        assert_eq!(
            session.completed_proof.as_ref(),
            Some(&proof),
            "a replayed Complete returns the same proof"
        );
        assert_eq!(
            session.entry_count, 0,
            "completed session must refund the global entry budget (F57-N3)"
        );
        assert!(
            session.frames.is_empty(),
            "completed frames are reclaimed, not held against the frame budget"
        );
    }
}

/// Snapshot cap: the legal maximum recovery transfer (F-020/F-036). The
/// replay cache is sized to hold every frame plus the Complete frame.
pub(crate) fn recovery_snapshot_cap() -> usize {
    MAX_RECOVERY_ENTRIES
}

/// AUD-016: fixed aggregate ceiling on sender-side recovery snapshots
/// retained across all peers. 64 MiB is 8 maximum-size snapshots; more
/// concurrent recoveries than that are deferred (cursor stays pinned)
/// rather than allowing unbounded retention.
pub(crate) const MAX_RECOVERY_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Conservative in-memory size estimate of a retained snapshot. Exact
/// allocations vary with allocator overhead; the constants deliberately
/// over-estimate so the budget check is conservative.
pub(crate) fn snapshot_bytes(snapshot: &AworsetSnapshot) -> usize {
    const BLOCK_BYTES: usize = 128;
    const UNBLOCK_BYTES: usize = 64;
    const TOMBSTONE_EPOCH_BYTES: usize = 64;
    const PEER_ACK_BYTES: usize = 24;
    snapshot
        .blocks
        .len()
        .saturating_mul(BLOCK_BYTES)
        .saturating_add(snapshot.unblocks.len().saturating_mul(UNBLOCK_BYTES))
        .saturating_add(
            snapshot
                .tombstone_epochs
                .len()
                .saturating_mul(TOMBSTONE_EPOCH_BYTES),
        )
        .saturating_add(
            snapshot
                .tombstone_peer_epochs
                .iter()
                .map(|(_, peers)| peers.len().saturating_mul(PEER_ACK_BYTES))
                .fold(0, usize::saturating_add),
        )
        .saturating_add(snapshot.peer_acks.len().saturating_mul(PEER_ACK_BYTES))
}

#[cfg(test)]
mod recovery_cap_tests {
    use super::recovery_snapshot_cap;
    use super::{
        MAX_CONFIGURED_PEERS, MAX_RECOVERY_ENTRIES, MAX_RECOVERY_SNAPSHOT_BYTES, MAX_REPLAY_CACHE,
        MAX_SYNC_FRAME_ENTRIES, snapshot_bytes,
    };
    use crate::aworset::{ClusterBlockDelta, ClusterDot};

    /// AUD-016: per-peer caps alone are insufficient. A fleet-wide recovery
    /// must fit one fixed aggregate budget, so a maximum-size snapshot at
    /// every configured peer cannot be retained simultaneously.
    #[test]
    fn aggregate_recovery_budget_is_below_fleet_maximum() {
        let mut snapshot = super::AworsetSnapshot {
            blocks: Vec::new(),
            unblocks: Vec::new(),
            tombstone_epochs: Vec::new(),
            tombstone_peer_epochs: Vec::new(),
            peer_acks: Vec::new(),
        };
        // MAX_RECOVERY_ENTRIES blocks is the per-peer maximum.
        snapshot.blocks = (0..MAX_RECOVERY_ENTRIES)
            .map(|index| ClusterBlockDelta {
                ip: std::net::IpAddr::from([10, 0, (index >> 8) as u8, index as u8]),
                dot: ClusterDot {
                    node_id: 1,
                    incarnation: uuid::Uuid::nil(),
                    counter: index as u64 + 1,
                },
                created_at_ms: 0,
                expires_at_ms: u64::MAX,
                tier: 0,
                attestation: None,
            })
            .collect();
        let per_snapshot = snapshot_bytes(&snapshot);
        assert!(
            per_snapshot > MAX_RECOVERY_SNAPSHOT_BYTES / MAX_CONFIGURED_PEERS,
            "per-snapshot estimate {per_snapshot} must exceed the per-peer share of the budget"
        );
        assert!(
            per_snapshot.saturating_mul(MAX_CONFIGURED_PEERS) > MAX_RECOVERY_SNAPSHOT_BYTES,
            "fleet maximum must exceed the aggregate budget, proving the budget bounds retention"
        );
    }
    /// F-036: every legal recovery frame plus the Complete frame must fit
    /// in the replay cache, or the completion nonce is rejected.
    #[test]
    fn snapshot_cap_reserves_the_completion_frame() {
        let max_snapshot = recovery_snapshot_cap();
        assert_eq!(max_snapshot, MAX_RECOVERY_ENTRIES);
        assert!(max_snapshot / MAX_SYNC_FRAME_ENTRIES < MAX_REPLAY_CACHE);
    }

    /// F-038: one peer's declared frame count must not reserve the global
    /// frame budget for frames that never arrived.
    #[test]
    fn declared_frame_count_does_not_reserve_the_global_budget() {
        use super::{RecoveryAssembly, record_recovery_frame};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex as StdMutex};
        let sessions: Arc<StdMutex<HashMap<u32, RecoveryAssembly>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let frames = super::MAX_RECOVERY_TOTAL_FRAMES as u32;
        assert!(
            record_recovery_frame(
                &sessions,
                7,
                1,
                uuid::Uuid::nil(),
                10,
                &"a".repeat(64),
                0,
                frames,
                &[],
                &[]
            ),
            "the first frame of a maximum declaration is legal"
        );
        // A second peer must still be able to start its own recovery.
        assert!(
            record_recovery_frame(
                &sessions,
                8,
                1,
                uuid::Uuid::nil(),
                11,
                &"b".repeat(64),
                0,
                1,
                &[],
                &[]
            ),
            "one incomplete transfer must not block another peer's session"
        );
    }
}

#[cfg(test)]
mod f55_security_tests {
    use super::frame_tests::{TAG_A, TAG_B, TAG_C, node_keys};
    use super::{
        AckEnvelope, ReceivedRecovery, RecoveryAssembly, RecoveryProof, RecoveryWireMessage,
        SEQ_COUNTER_BITS, SEQ_MAX_JUMP, canonical_snapshot, canonical_snapshot_digest,
        complete_recovery, record_recovery_frame,
    };
    use crate::aworset::{AworsetBlocklist, ClusterBlockDelta, ClusterDot};
    use crate::transport::{
        Envelope, MeshHandle, MeshMessage, MeshPeer, WireMessage, frame_transcript, kind_tag,
        next_nonce, now_ms, sign,
    };
    use ed25519_dalek::SigningKey;
    use std::{
        collections::HashMap,
        net::IpAddr,
        sync::{Arc, Mutex as StdMutex},
        time::Duration,
    };
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpStream};

    /// F55/#99 security tests: a compromised peer holding only its own key
    /// must not be able to speak for another node.
    fn lane_delta(octet4: [u8; 4]) -> ClusterBlockDelta {
        ClusterBlockDelta {
            ip: IpAddr::V4(std::net::Ipv4Addr::from(octet4)),
            ..valid_block_delta()
        }
    }

    fn valid_block_delta() -> ClusterBlockDelta {
        let created_at_ms = now_ms();
        ClusterBlockDelta {
            ip: IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 10)),
            dot: ClusterDot {
                node_id: 2,
                incarnation: uuid::Uuid::from_u128(0x42),
                counter: 1,
            },
            created_at_ms,
            expires_at_ms: created_at_ms + 60_000,
            tier: 1,
            attestation: None,
        }
    }

    /// Build a signed envelope the way a sender would: transcript head over
    /// (domain, ts, nonce, seq, sender, recipient, kind) + raw body bytes.
    fn signed_envelope(
        signing: &SigningKey,
        sender: u32,
        recipient: u32,
        seq: u64,
        kind_override: Option<&str>,
        body: WireMessage,
    ) -> Envelope {
        let kind = kind_override.unwrap_or_else(|| kind_tag(&body));
        let ts_ms = now_ms();
        let nonce = next_nonce();
        let body_bytes = serde_json::to_vec(&body).expect("body");
        let payload = frame_transcript(ts_ms, nonce, seq, sender, recipient, kind, &body_bytes)
            .expect("transcript");
        Envelope {
            ts_ms,
            nonce,
            seq,
            node_id: sender,
            recipient,
            kind: kind.to_string(),
            body,
            sig: sign(signing, &payload).expect("sign"),
        }
    }

    /// Like `send_raw` but without the settle sleep: for flood-style tests
    /// where only the final frames need to be observed.
    async fn send_raw_no_wait(receiver_addr: std::net::SocketAddr, envelope: &Envelope) {
        let mut stream = TcpStream::connect(receiver_addr)
            .await
            .expect("connect receiver");
        let mut frame = serde_json::to_vec(envelope).expect("encode frame");
        frame.push(b'\n');
        stream.write_all(&frame).await.expect("write frame");
        drop(stream);
    }

    async fn send_raw(receiver_addr: std::net::SocketAddr, envelope: &Envelope) {
        let mut stream = TcpStream::connect(receiver_addr)
            .await
            .expect("connect receiver");
        let mut frame = serde_json::to_vec(envelope).expect("encode frame");
        frame.push(b'\n');
        stream.write_all(&frame).await.expect("write frame");
        drop(stream);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    async fn receiver_for(peers: Vec<MeshPeer>) -> (MeshHandle, std::net::SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind receiver");
        let address = listener.local_addr().expect("receiver address");
        let handle = MeshHandle::bind_from_listener(
            3,
            Arc::new(AworsetBlocklist::new(3)),
            listener,
            peers,
            node_keys(TAG_C).0,
        )
        .await
        .expect("mesh handle");
        (handle, address)
    }

    fn peer_config() -> (MeshPeer, MeshPeer, SigningKey, SigningKey) {
        let (priv_a, pub_a) = node_keys(TAG_A);
        let (priv_b, pub_b) = node_keys(TAG_B);
        (
            MeshPeer::new(1, "127.0.0.1:2".parse().expect("peer address"), pub_a),
            MeshPeer::new(2, "127.0.0.1:3".parse().expect("peer address"), pub_b),
            SigningKey::from_bytes(&priv_a.as_slice().try_into().expect("32B")),
            SigningKey::from_bytes(&priv_b.as_slice().try_into().expect("32B")),
        )
    }

    /// Positive control: a correctly signed frame from a configured peer is
    /// accepted and reaches the receive queue.
    #[test]
    fn valid_peer_frame_reaches_receive_queue() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let envelope = signed_envelope(
                &priv_b,
                2,
                3,
                1,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &envelope).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "a correctly signed frame must reach the receive queue"
            );
            c.shutdown();
        });
    }

    /// F-023: a relay cannot smuggle an operation authored by another node
    /// without that author's attestation. Node A sends a Sync containing a
    /// delta authored by node B: unattested => rejected; attested by B's key
    /// => accepted; attested with a wrong key => rejected.
    #[test]
    fn foreign_origin_requires_author_attestation() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, priv_a, priv_b) = peer_config();
            let signing_b = priv_b.clone();
            let unattested = valid_block_delta(); // authored by node 2, no attestation
            let (c, addr) = receiver_for(vec![peer_a.clone(), peer_b.clone()]).await;
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                1,
                None,
                WireMessage::Standard(MeshMessage::Sync {
                    blocks: vec![unattested.clone()],
                    unblocks: Vec::new(),
                }),
            );
            send_raw(addr, &envelope).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                c.drain().await.is_empty(),
                "unattested foreign-origin delta must be rejected"
            );

            // Attested by the real author (node 2): accepted.
            let mut attested = unattested.clone();
            attested.attestation = Some(crate::attest::sign_block(&signing_b, &attested));
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Sync {
                    blocks: vec![attested.clone()],
                    unblocks: Vec::new(),
                }),
            );
            send_raw(addr, &envelope).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "valid author attestation must be accepted"
            );

            // Attested with the SENDER's key instead of the author's: rejected.
            let mut forged = unattested.clone();
            forged.attestation = Some(crate::attest::sign_block(&priv_a, &forged));
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                3,
                None,
                WireMessage::Standard(MeshMessage::Sync {
                    blocks: vec![forged],
                    unblocks: Vec::new(),
                }),
            );
            send_raw(addr, &envelope).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                c.drain().await.is_empty(),
                "attestation under the relay's key must not vouch for the author"
            );
            c.shutdown();
        });
    }

    /// F-023: legacy tombstones, forged removers and WalBatch mutations obey
    /// the same author-attestation rules as Sync blocks.
    #[test]
    fn legacy_tombstone_and_walbatch_attestation_rules() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a.clone(), peer_b.clone()]).await;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis() as u64;

            // (a) legacy tombstone for the SENDER's own dot: accepted.
            let own_dot = crate::aworset::ClusterUnblockDelta {
                ip: IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 30)),
                dot: crate::aworset::ClusterDot {
                    node_id: 1,
                    incarnation: uuid::Uuid::from_u128(0x5151),
                    counter: 4,
                },
                removed_by: 0,
                attestation: None,
            };
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                1,
                None,
                WireMessage::Standard(MeshMessage::Sync {
                    blocks: Vec::new(),
                    unblocks: vec![own_dot],
                }),
            );
            send_raw(addr, &envelope).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "own-dot legacy tombstone accepted"
            );

            // (b) legacy tombstone claiming a FOREIGN dot: rejected.
            let foreign_dot = crate::aworset::ClusterUnblockDelta {
                ip: IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 31)),
                dot: crate::aworset::ClusterDot {
                    node_id: 2,
                    incarnation: uuid::Uuid::from_u128(0x5252),
                    counter: 4,
                },
                removed_by: 0,
                attestation: None,
            };
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Sync {
                    blocks: Vec::new(),
                    unblocks: vec![foreign_dot.clone()],
                }),
            );
            send_raw(addr, &envelope).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                c.drain().await.is_empty(),
                "unattested foreign-dot legacy tombstone must be rejected"
            );

            // (c) peer B's removal relayed by A with A's signature: rejected
            // (wrong key for the claimed remover).
            let removed_by_b = crate::aworset::ClusterUnblockDelta {
                removed_by: 2,
                attestation: Some(crate::attest::sign_unblock(&priv_a, 2, &foreign_dot)),
                ..foreign_dot.clone()
            };
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                3,
                None,
                WireMessage::Standard(MeshMessage::Sync {
                    blocks: Vec::new(),
                    unblocks: vec![removed_by_b],
                }),
            );
            send_raw(addr, &envelope).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                c.drain().await.is_empty(),
                "relay key must not attest remover"
            );

            // (d) WalBatch mutation attributed to node 2: unattested rejected,
            // attested by node 2 accepted. Fresh receiver: earlier rejected
            // frames must not perturb the sequence window under test.
            c.shutdown();
            let (c, _addr) = receiver_for(vec![peer_a.clone(), peer_b.clone()]).await;
            let mutation = crate::transport::ReplicatedMeshMutation {
                source_lsn: 1,
                origin_node_id: 2,
                origin_incarnation: uuid::Uuid::from_u128(0x6262).to_string(),
                origin_counter: 8,
                ip: IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 32)),
                action: crate::transport::MeshMutationKind::Block,
                created_at_ms: now_ms,
                expires_at_ms: Some(now_ms + 60_000),
                tier: 2,
                removed_by: 0,
                attestation: None,
            };
            // (d) WalBatch mutations obey the same author rule, checked
            // directly on the handle (queue wiring for batches is covered by
            // the WAL cursor tests below).
            let unattested = MeshMessage::WalBatch {
                source_node_id: 1,
                start_lsn: 1,
                end_lsn: 1,
                mutations: vec![mutation.clone()],
            };
            assert!(
                !c.origins_attested(1, &unattested),
                "unattested foreign-origin WalBatch mutation must be rejected"
            );
            let synthetic = crate::aworset::ClusterBlockDelta {
                ip: mutation.ip,
                dot: crate::aworset::ClusterDot {
                    node_id: 2,
                    incarnation: uuid::Uuid::from_u128(0x6262),
                    counter: 8,
                },
                created_at_ms: mutation.created_at_ms,
                expires_at_ms: mutation.expires_at_ms.unwrap(),
                tier: mutation.tier,
                attestation: None,
            };
            let mut attested = mutation.clone();
            attested.attestation = Some(crate::attest::sign_block(&priv_b, &synthetic));
            let attested_msg = MeshMessage::WalBatch {
                source_node_id: 1,
                start_lsn: 1,
                end_lsn: 1,
                mutations: vec![attested],
            };
            assert!(
                c.origins_attested(1, &attested_msg),
                "author-attested WalBatch mutation must be accepted"
            );
            c.shutdown();
        });
    }

    /// F-023 review finding 5.2: recovery frames take the same attestation
    /// path. Direct rule check plus one wire-level negative (an unattested
    /// foreign block inside a recovery Frame is rejected before assembly).
    #[test]
    fn recovery_frame_deltas_obey_attestation_rules() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a.clone(), peer_b.clone()]).await;
            let unattested_foreign = valid_block_delta(); // authored by node 2

            assert!(
                !c.deltas_attested(1, std::slice::from_ref(&unattested_foreign), &[]),
                "recovery frame path: foreign block without proof must fail"
            );
            let mut attested = unattested_foreign.clone();
            attested.attestation = Some(crate::attest::sign_block(&priv_b, &attested));
            assert!(
                c.deltas_attested(1, std::slice::from_ref(&attested), &[]),
                "recovery frame path: author-attested foreign block must pass"
            );
            let mut forged = unattested_foreign.clone();
            forged.attestation = Some(crate::attest::sign_block(&priv_a, &forged));
            assert!(
                !c.deltas_attested(1, std::slice::from_ref(&forged), &[]),
                "recovery frame path: relay key must not attest a foreign author"
            );

            // Wire-level negative: the frame is rejected before assembly.
            let envelope = signed_envelope(
                &priv_a,
                1,
                3,
                1,
                None,
                WireMessage::Recovery(RecoveryWireMessage::Frame {
                    generation: 1,
                    recovery_id: uuid::Uuid::from_u128(0xF023),
                    boundary_lsn: 1,
                    snapshot_digest: "unused".to_string(),
                    frame_index: 0,
                    frame_count: 1,
                    blocks: vec![unattested_foreign],
                    unblocks: Vec::new(),
                }),
            );
            send_raw(addr, &envelope).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                c.drain().await.is_empty(),
                "unattested foreign block in a recovery Frame must be rejected"
            );
            c.shutdown();
        });
    }

    /// Node A (compromised, holds only its own key) cannot impersonate node B
    /// to node C: the signature is verified under B's configured public key.
    #[test]
    fn a_cannot_impersonate_b_to_c() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, priv_a, _priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let envelope = signed_envelope(
                &priv_a,
                2,
                3,
                1,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &envelope).await;
            assert!(
                c.drain().await.is_empty(),
                "a frame signed with A's key but claiming B must be rejected"
            );
            c.shutdown();
        });
    }

    /// A correctly signed frame addressed to a different recipient is refused
    /// (wrong-recipient / reflection defence).
    #[test]
    fn wrong_recipient_frame_is_rejected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let envelope = signed_envelope(
                &priv_b,
                2,
                1,
                1,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &envelope).await;
            assert!(
                c.drain().await.is_empty(),
                "a frame addressed to another recipient must be rejected"
            );
            c.shutdown();
        });
    }

    /// A frame whose kind tag does not match its body is refused
    /// (kind-confusion defence: e.g. smuggling a Block as an Unblock).
    #[test]
    fn kind_mismatch_frame_is_rejected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let envelope = signed_envelope(
                &priv_b,
                2,
                3,
                1,
                Some("unblock"),
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &envelope).await;
            assert!(
                c.drain().await.is_empty(),
                "a frame whose kind tag contradicts its body must be rejected"
            );
            c.shutdown();
        });
    }

    /// A frame whose sequence is not strictly newer than the last accepted one
    /// from that sender is refused (stale-sequence / reorder defence).
    #[test]
    fn stale_sequence_frame_is_rejected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let first = signed_envelope(
                &priv_b,
                2,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &first).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "seq 2 is fresh and must be accepted"
            );
            let stale = signed_envelope(
                &priv_b,
                2,
                3,
                1,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &stale).await;
            assert!(
                c.drain().await.is_empty(),
                "a frame with a sequence older than the last accepted one must be rejected"
            );
            c.shutdown();
        });
    }

    /// A forward jump inside the accept window is accepted (partition-heal /
    /// concurrent-stream case), while a jump beyond SEQ_MAX_JUMP is rejected
    /// as sequence poisoning (F55/#99 F1).
    #[test]
    fn seq_window_bounds_are_enforced() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let first = signed_envelope(
                &priv_b,
                2,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &first).await;
            assert_eq!(c.drain().await.len(), 1, "seq 2 must be accepted");

            let heal = signed_envelope(
                &priv_b,
                2,
                3,
                2 + SEQ_MAX_JUMP / 2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &heal).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "a forward jump within the accept window must be accepted"
            );

            let poisoned = signed_envelope(
                &priv_b,
                2,
                3,
                2 + SEQ_MAX_JUMP * 2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &poisoned).await;
            assert!(
                c.drain().await.is_empty(),
                "a sequence jump beyond the accept window must be rejected"
            );
            c.shutdown();
        });
    }

    /// Full resync handshake (F55/#99 F1/F2): after the receiver rejects a
    /// poisoned sequence jump it sends a signed resync request; the sender
    /// renumbers its per-peer counter into a fresh epoch and the next frame
    /// is accepted through the epoch rebase.
    #[test]
    fn seq_poisoning_triggers_resync_and_recovery() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let c_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind C");
            let c_addr = c_listener.local_addr().expect("C address");
            let s_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind S");
            let s_addr = s_listener.local_addr().expect("S address");
            let (_priv_c, pub_c) = node_keys(TAG_C);
            let (priv_s, pub_s) = node_keys(TAG_B);
            let c = MeshHandle::bind_from_listener(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                c_listener,
                vec![MeshPeer::new(2, s_addr, pub_s)],
                node_keys(TAG_C).0,
            )
            .await
            .expect("bind C");
            let s = MeshHandle::bind_from_listener(
                2,
                Arc::new(AworsetBlocklist::new(2)),
                s_listener,
                vec![MeshPeer::new(3, c_addr, pub_c)],
                priv_s,
            )
            .await
            .expect("bind S");

            // Poisoned jump: signed frame with a sequence far beyond the
            // accept window must be rejected, not accepted.
            let poisoned = signed_envelope(
                &SigningKey::from_bytes(&node_keys(TAG_B).0.as_slice().try_into().expect("32B")),
                2,
                3,
                SEQ_MAX_JUMP * 4,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(c_addr, &poisoned).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            // The poisoned frame itself is refused (covered by
            // seq_window_bounds_are_enforced with an unreachable peer). Post-
            // resync broadcast traffic may already be queued and is
            // legitimate; drain it so the explicit send below is isolated.
            let _ = c.drain().await;

            // The resync request renumbers S's counter into a fresh epoch;
            // the next ordinary frame must be accepted via the epoch rebase.
            // A background drainer must consume the queue and emit the
            // durable application ACK, or the sender times out.
            let drainer_handle = c.clone();
            let drainer = tokio::spawn(async move {
                for _ in 0..10 {
                    let messages = drainer_handle.drain_with_ack().await;
                    for message in messages {
                        message.acknowledge_durable(true);
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });

            let response = s
                .send_to_ack(
                    c_addr,
                    WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
                )
                .await;
            assert!(
                response.is_ok(),
                "post-resync frame must be accepted: {response:?}"
            );
            drainer.abort();
            c.shutdown();
            s.shutdown();
        });
    }

    /// Persisted receive-sequence state (F55/#99 F4): after a receiver
    /// restart, the same frame (same nonce and sequence) is still rejected
    /// from the persisted slot instead of being replayed.
    #[test]
    fn receiver_restart_rejects_replayed_frame_with_persisted_state() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let state_path = std::env::temp_dir().join(format!(
                "mesh_seq_state_test_{}.json",
                uuid::Uuid::new_v4().simple()
            ));
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind C");
            let c = MeshHandle::bind_from_listener_with_state(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                listener,
                vec![peer_a.clone(), peer_b.clone()],
                node_keys(TAG_C).0,
                Some(state_path.clone()),
            )
            .await
            .expect("bind C");
            let envelope = signed_envelope(
                &priv_b,
                2,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(c.local_addr(), &envelope).await;
            assert_eq!(c.drain().await.len(), 1, "first delivery must be accepted");
            c.shutdown();
            // Write-through is synchronous on accept; the file must already
            // carry the accepted slot.
            let persisted =
                std::fs::read_to_string(&state_path).expect("sequence state file exists");
            assert!(
                persisted.contains('2'),
                "persisted state must record the accepted sequence: {persisted}"
            );

            // Restart: a fresh handle on the same state file must refuse the
            // replayed frame.
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("rebind C");
            let c = MeshHandle::bind_from_listener_with_state(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                listener,
                vec![peer_a, peer_b],
                node_keys(TAG_C).0,
                Some(state_path.clone()),
            )
            .await
            .expect("rebind C");
            send_raw(c.local_addr(), &envelope).await;
            assert!(
                c.drain().await.is_empty(),
                "a replayed frame after restart must be rejected from persisted state"
            );
            c.shutdown();
            let _ = std::fs::remove_file(&state_path);
        });
    }

    /// ACK sequence monotonicity (F55/#99 F6): a second ACK reusing an older
    /// sequence number is refused; the gate is per-peer and strictly
    /// increasing. (Direct unit test: the send_to_ack integration path is
    /// polluted by the 25 ms background sync broadcast, which connects to the
    /// same fake peer and consumes its ACK slot.)
    #[test]
    fn stale_ack_sequence_is_rejected() {
        let mut seen = std::collections::HashMap::new();
        assert!(
            MeshHandle::enforce_ack_sequence(&mut seen, 2, 1).is_ok(),
            "the first ACK from a peer must be accepted"
        );
        let error = MeshHandle::enforce_ack_sequence(&mut seen, 2, 1)
            .expect_err("a reused ACK sequence must be refused");
        assert!(
            error.to_string().contains("stale application ACK sequence"),
            "second ACK must fail on sequence monotonicity, got: {error}"
        );
        assert!(
            MeshHandle::enforce_ack_sequence(&mut seen, 2, 2).is_ok(),
            "a strictly newer ACK sequence must be accepted"
        );
        assert!(
            MeshHandle::enforce_ack_sequence(&mut seen, 3, 1).is_ok(),
            "another peer's ACK slot must be independent"
        );
    }

    /// MESH-06: a corrupt sequence-state file must refuse bind (fail closed)
    /// instead of silently resetting replay protection.
    #[test]
    fn corrupt_sequence_state_file_refuses_bind() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let state_path = std::env::temp_dir().join(format!(
                "mesh_seq_corrupt_{}.json",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&state_path, b"\x00\xff not json at all").expect("write corrupt state");
            let (peer_a, peer_b, _priv_a, _priv_b) = peer_config();
            let result = MeshHandle::bind_persistent(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                "127.0.0.1:0".parse().expect("listen address"),
                vec![peer_a, peer_b],
                node_keys(TAG_C).0,
                Some(state_path.clone()),
            )
            .await;
            let error = result
                .map(|handle| handle.shutdown())
                .expect_err("a corrupt state file must refuse bind");
            assert!(
                error
                    .to_string()
                    .contains("refusing to reset replay protection"),
                "corrupt state must fail closed, got: {error}"
            );
            let _ = std::fs::remove_file(&state_path);
        });
    }

    /// MESH-06: a truncated sequence-state file must also refuse bind.
    #[test]
    fn truncated_sequence_state_file_refuses_bind() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let state_path = std::env::temp_dir().join(format!(
                "mesh_seq_trunc_{}.json",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&state_path, b"{\"2\": 2").expect("write truncated state");
            let (peer_a, peer_b, _priv_a, _priv_b) = peer_config();
            let result = MeshHandle::bind_persistent(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                "127.0.0.1:0".parse().expect("listen address"),
                vec![peer_a, peer_b],
                node_keys(TAG_C).0,
                Some(state_path.clone()),
            )
            .await;
            assert!(
                result.is_err(),
                "a truncated state file must refuse bind (fail closed)"
            );
            let _ = std::fs::remove_file(&state_path);
        });
    }

    /// MESH-06: an ABSENT state file is a fresh node and binds normally.
    #[test]
    fn absent_sequence_state_file_binds_fresh() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let state_path = std::env::temp_dir().join(format!(
                "mesh_seq_absent_{}.json",
                uuid::Uuid::new_v4().simple()
            ));
            let (peer_a, peer_b, _priv_a, _priv_b) = peer_config();
            let result = MeshHandle::bind_persistent(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                "127.0.0.1:0".parse().expect("listen address"),
                vec![peer_a, peer_b],
                node_keys(TAG_C).0,
                Some(state_path.clone()),
            )
            .await;
            let handle = result.expect("an absent state file is a fresh node");
            handle.shutdown();
            let _ = std::fs::remove_file(&state_path);
        });
    }

    /// MESH-07: when sequence-state persistence fails, the frame must NOT be
    /// durably accepted (no positive ACK, nothing reaches the queue).
    #[test]
    fn persistence_failure_refuses_durable_acceptance() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            // A path inside a nonexistent directory makes every persist
            // attempt fail with ENOENT.
            let state_path = std::env::temp_dir()
                .join(format!(
                    "mesh_seq_missing_dir_{}",
                    uuid::Uuid::new_v4().simple()
                ))
                .join("state.json");
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind C");
                let address = listener.local_addr().expect("receiver address");
                let handle = MeshHandle::bind_from_listener_with_state(
                    3,
                    Arc::new(AworsetBlocklist::new(3)),
                    listener,
                    vec![peer_a, peer_b],
                    node_keys(TAG_C).0,
                    Some(state_path),
                )
                .await
                .expect("bind C");
                (handle, address)
            };
            let envelope = signed_envelope(
                &priv_b,
                2,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &envelope).await;
            assert!(
                c.drain().await.is_empty(),
                "a frame whose sequence state could not be persisted must be refused, not accepted"
            );
            c.shutdown();
        });
    }

    /// MESH-08: an epoch OLDER than the stored one is a rollback attempt and
    /// must be rejected even with a fresh nonce and higher in-epoch sequence.
    #[test]
    fn lower_epoch_is_rejected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let newer = signed_envelope(
                &priv_b,
                2,
                3,
                (5u64 << SEQ_COUNTER_BITS) | 2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &newer).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "a strictly newer epoch must rebase"
            );
            let rollback = signed_envelope(
                &priv_b,
                2,
                3,
                (3u64 << SEQ_COUNTER_BITS) | 9,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &rollback).await;
            assert!(
                c.drain().await.is_empty(),
                "an older epoch must be rejected, never rebased"
            );
            c.shutdown();
        });
    }

    /// MESH-10: a replayed nonce must not consume accepted sequence state.
    #[test]
    fn duplicate_nonce_does_not_consume_sequence() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let first = signed_envelope(
                &priv_b,
                2,
                3,
                2,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &first).await;
            assert_eq!(c.drain().await.len(), 1, "the first frame must be accepted");

            // Same nonce, NEW sequence: the nonce gate must refuse it without
            // advancing the sequence slot.
            let mut replay_with_new_seq = signed_envelope(
                &priv_b,
                2,
                3,
                3,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            replay_with_new_seq.nonce = first.nonce;
            replay_with_new_seq.ts_ms = first.ts_ms;
            let payload = frame_transcript(
                replay_with_new_seq.ts_ms,
                replay_with_new_seq.nonce,
                3,
                2,
                3,
                "block",
                &serde_json::to_vec(&replay_with_new_seq.body).expect("body"),
            )
            .expect("transcript");
            replay_with_new_seq.sig = sign(&priv_b, &payload).expect("sign");
            send_raw(addr, &replay_with_new_seq).await;
            assert!(
                c.drain().await.is_empty(),
                "a replayed nonce must be refused without consuming sequence state"
            );

            // The next frame with the same sequence but a fresh nonce must
            // still be accepted — proof the rejected replay consumed nothing.
            let follow_up = signed_envelope(
                &priv_b,
                2,
                3,
                3,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &follow_up).await;
            assert_eq!(
                c.drain().await.len(),
                1,
                "sequence 3 must still be acceptable after the rejected replay"
            );
            c.shutdown();
        });
    }

    /// N6 (review lane): after a recovery completes, a replayed recovery
    /// frame must be acknowledged idempotently so a lost Complete ACK cannot
    /// wedge the retry cycle, and the retained proof replays unchanged.
    #[test]
    fn completed_recovery_accepts_frame_replay_and_replays_proof() {
        let sessions: Arc<StdMutex<HashMap<u32, RecoveryAssembly>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        // The session digest must match the canonical digest of the frame
        // payload, exactly as the wire path computes it.
        // One delta instance: the stored frame payload must byte-match the
        // digest input, and valid_block_delta() stamps fresh timestamps per
        // call, so build the digest from the SAME delta that is recorded.
        let delta = valid_block_delta();
        let snapshot = crate::aworset::AworsetSnapshot {
            blocks: vec![delta.clone()],
            ..Default::default()
        };
        let canonical = canonical_snapshot(snapshot).expect("canonical snapshot");
        let digest = canonical_snapshot_digest(&canonical).expect("digest");
        // One-frame recovery session.
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            uuid::Uuid::nil(),
            10,
            &digest,
            0,
            1,
            std::slice::from_ref(&delta),
            &[]
        ));
        // Complete it: proof produced, frames cleared, budget refunded.
        let proof = complete_recovery(
            &sessions,
            2,
            1,
            uuid::Uuid::nil(),
            10,
            &digest,
            1,
            None,
            &crate::aworset::AworsetSnapshot::default(),
        )
        .expect("recovery completes");
        {
            let sessions = sessions.lock().unwrap_or_else(|error| error.into_inner());
            let session = sessions.get(&2).expect("session retained");
            assert!(session.completed_proof.is_some());
            assert_eq!(session.entry_count, 0);
            assert!(session.frames.is_empty());
        }
        // Replay the frame after completion: accepted idempotently, and the
        // retained proof replays unchanged (retry reaches Complete again).
        assert!(
            record_recovery_frame(
                &sessions,
                2,
                1,
                uuid::Uuid::nil(),
                10,
                &digest,
                0,
                1,
                &[valid_block_delta()],
                &[]
            ),
            "a replayed frame after completion must be acknowledged idempotently"
        );
        let replayed = complete_recovery(
            &sessions,
            2,
            1,
            uuid::Uuid::nil(),
            10,
            &digest,
            1,
            None,
            &crate::aworset::AworsetSnapshot::default(),
        )
        .expect("completed session replays its proof");
        assert_eq!(proof, replayed, "the proof must replay unchanged");
    }

    /// R1/#101: the shared proof gate rejects a WAL receiver whose reported
    /// durable cursor is below the recovery boundary, and accepts boundary or
    /// later. Snapshot receivers (None) stay valid.
    #[test]
    fn recovery_proof_gate_requires_ack_lsn_at_or_past_boundary() {
        let proof = |ack_lsn| RecoveryProof {
            generation: 3,
            recovery_id: uuid::Uuid::from_u128(11),
            boundary_lsn: 100,
            snapshot_digest: "a".repeat(64),
            frame_count: 2,
            receiver_ack_lsn: ack_lsn,
            tombstone_digest: String::new(),
        };
        let gate = |p: &RecoveryProof| {
            super::recovery_proof_matches(p, 3, uuid::Uuid::from_u128(11), 100, &"a".repeat(64), 2)
        };
        assert!(
            gate(&proof(None)),
            "snapshot receiver (no WAL cursor) is valid"
        );
        assert!(gate(&proof(Some(100))), "cursor at the boundary is valid");
        assert!(gate(&proof(Some(101))), "cursor past the boundary is valid");
        assert!(
            !gate(&proof(Some(99))),
            "stale WAL cursor must not release the recovery cursor"
        );
        let mut wrong_gen = proof(Some(100));
        wrong_gen.generation = 4;
        assert!(!gate(&wrong_gen), "wrong generation must be rejected");
        let mut wrong_digest = proof(Some(100));
        wrong_digest.snapshot_digest = "b".repeat(64);
        assert!(
            !gate(&wrong_digest),
            "wrong snapshot digest must be rejected"
        );
    }

    /// R2/#101: the tombstone-coverage digest is deterministic and order-
    /// independent over the receiver's tombstone projection, and it changes
    /// when the tombstone bookkeeping changes.
    #[test]
    fn canonical_tombstone_digest_is_deterministic_and_sensitive() {
        let snapshot_with = |epoch: u64| crate::aworset::AworsetSnapshot {
            tombstone_epochs: vec![(
                (
                    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                    9,
                    uuid::Uuid::nil(),
                ),
                epoch,
            )],
            peer_acks: vec![(2, 1, 5)],
            ..crate::aworset::AworsetSnapshot::default()
        };
        let a = super::canonical_tombstone_digest(&snapshot_with(3)).expect("digest");
        let b = super::canonical_tombstone_digest(&snapshot_with(3)).expect("digest");
        assert_eq!(a, b, "same tombstone state must produce the same digest");
        let c = super::canonical_tombstone_digest(&snapshot_with(4)).expect("digest");
        assert_ne!(a, c, "a changed tombstone epoch must change the digest");
        let empty = super::canonical_tombstone_digest(&crate::aworset::AworsetSnapshot::default())
            .expect("digest");
        assert_ne!(
            a, empty,
            "tombstone state must not digest like the empty projection"
        );
        // Order independence: the same entries in reversed order hash equal.
        let mut reversed = crate::aworset::AworsetSnapshot {
            tombstone_epochs: snapshot_with(3).tombstone_epochs.clone(),
            peer_acks: snapshot_with(3).peer_acks.clone(),
            ..crate::aworset::AworsetSnapshot::default()
        };
        reversed.tombstone_epochs.reverse();
        reversed.peer_acks.reverse();
        assert_eq!(
            a,
            super::canonical_tombstone_digest(&reversed).expect("digest")
        );
    }

    /// Key rotation (issue #99 provisioning/rotation): after the operator
    /// rotates a peer key, the OLD key is no longer trusted — a frame signed
    /// with it is rejected as unknown-key.
    #[test]
    fn rotated_peer_key_is_rejected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (_priv_a, pub_a) = node_keys(TAG_A);
            // The operator rotates peer 1's key to a fresh keypair; C now
            // pins the NEW verification key only.
            let rotated = SigningKey::from_bytes(&[0x7Eu8; 32]);
            let (c, addr) = {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind C");
                let address = listener.local_addr().expect("receiver address");
                let handle = MeshHandle::bind_from_listener(
                    3,
                    Arc::new(AworsetBlocklist::new(3)),
                    listener,
                    vec![MeshPeer::new(
                        1,
                        "127.0.0.1:2".parse().expect("peer address"),
                        rotated.verifying_key().as_bytes().to_vec(),
                    )],
                    node_keys(TAG_C).0,
                )
                .await
                .expect("bind C");
                (handle, address)
            };
            // A frame signed with the PRE-rotation key must be refused.
            let stale = signed_envelope(
                &SigningKey::from_bytes(&pub_a.as_slice().try_into().expect("32B")),
                1,
                3,
                1,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &stale).await;
            assert!(
                c.drain().await.is_empty(),
                "a frame signed with the rotated-out key must be rejected"
            );
            c.shutdown();
        });
    }

    /// A forged RESYNC request (A signing as B) must be refused: resync
    /// frames pass through the same authentication path as data frames.
    #[test]
    fn forged_resync_request_is_rejected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, priv_a, _priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let forged = signed_envelope(
                &priv_a,
                2,
                3,
                1,
                None,
                WireMessage::Recovery(RecoveryWireMessage::Resync {
                    observed_epoch: 0,
                    observed_last: 0,
                }),
            );
            send_raw(addr, &forged).await;
            assert!(
                c.drain().await.is_empty(),
                "a resync request signed with the wrong key must be rejected"
            );
            c.shutdown();
        });
    }

    /// Legacy state-file upgrade: a pre-ACK-gate bare {node:seq} map loads
    /// as receive slots (ACK gate starts empty; its replay binding is the
    /// echoed nonce, so this is safe) and the next write-through upgrades
    /// the file to the {"recv":{},"ack":{}} format.
    #[test]
    fn legacy_sequence_state_upgrades_on_first_write() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let state_path = std::env::temp_dir().join(format!(
                "mesh_seq_legacy_{}.json",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&state_path, br#"{"2": 5}"#).expect("write legacy state");
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind C");
            let c = MeshHandle::bind_from_listener_with_state(
                3,
                Arc::new(AworsetBlocklist::new(3)),
                listener,
                vec![peer_a, peer_b],
                node_keys(TAG_C).0,
                Some(state_path.clone()),
            )
            .await
            .expect("legacy state must load as receive slots");
            // seq 5 is below the loaded slot -> stale, no write.
            let stale = signed_envelope(
                &priv_b,
                2,
                3,
                5,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(c.local_addr(), &stale).await;
            assert!(
                c.drain().await.is_empty(),
                "legacy-loaded slot must gate sequences"
            );
            // seq 6 is accepted and triggers the first write-through, which
            // must upgrade the file to the new format.
            let fresh = signed_envelope(
                &priv_b,
                2,
                3,
                6,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(c.local_addr(), &fresh).await;
            assert_eq!(c.drain().await.len(), 1, "seq 6 must be accepted");
            c.shutdown();
            // First write-through must upgrade the format.
            let contents = std::fs::read_to_string(&state_path).expect("state file");
            assert!(
                contents.contains("\"recv\"") && contents.contains("\"ack\""),
                "state file must upgrade to the new format: {contents}"
            );
            let _ = std::fs::remove_file(&state_path);
        });
    }

    /// P2 (issue #17): concurrent blocks from two senders both converge in
    /// the receiver's queue — no lane starves the other.
    #[test]
    fn concurrent_senders_both_converge() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let (_tx, _rx) = std::sync::mpsc::channel::<char>();
            let sender_a = tokio::task::spawn_blocking(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("rt a");
                rt.block_on(async {
                    for seq in 1..=3 {
                        let envelope = signed_envelope(
                            &priv_a,
                            1,
                            3,
                            seq,
                            None,
                            // Distinct IP per lane so "both lanes converge" is
                            // observable — a shared IP would collapse the set.
                            // F-023: the dot's author is the authenticated
                            // sender (node 1), not the shared helper's default.
                            WireMessage::Standard(MeshMessage::Block({
                                let mut d = lane_delta([192, 0, 2, 10]);
                                d.dot.node_id = 1;
                                d
                            })),
                        );
                        send_raw(addr, &envelope).await;
                    }
                });
            });

            let sender_b = tokio::task::spawn_blocking(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("rt b");
                rt.block_on(async {
                    for seq in 1..=3 {
                        let envelope = signed_envelope(
                            &priv_b,
                            2,
                            3,
                            seq,
                            None,
                            WireMessage::Standard(MeshMessage::Block(lane_delta([192, 0, 2, 11]))),
                        );
                        send_raw(addr, &envelope).await;
                    }
                });
            });
            let _ = tokio::join!(sender_a, sender_b);
            // Both lanes' freshest frames must have converged.
            let received = c.drain().await;
            let lanes: std::collections::HashSet<String> = received
                .iter()
                .map(|m| match m {
                    MeshMessage::Block(delta) => delta.ip.to_string(),
                    _ => String::new(),
                })
                .collect();
            // Chat-audit batch 3: this used to assert only !lanes.is_empty(),
            // so a stalled lane passed. Both lanes must converge, every frame.
            assert_eq!(
                lanes.len(),
                2,
                "both peer lanes must converge, got {lanes:?}"
            );
            c.shutdown();
        });
    }

    /// P2 (issue #17): an incoming-queue flood must not wedge the receiver —
    /// after the overflow, fresh frames are still accepted.
    #[test]
    fn queue_overflow_does_not_wedge_receiver() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            // Flood well past MAX_INCOMING_QUEUE without draining: the queue
            // drops the oldest frames but keeps accepting.
            for seq in 1..=(super::MAX_INCOMING_QUEUE as u64 + 64) {
                let envelope = signed_envelope(
                    &priv_b,
                    2,
                    3,
                    seq,
                    None,
                    WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
                );
                send_raw_no_wait(addr, &envelope).await;
            }
            let received = c.drain().await;
            assert!(
                received.len() <= super::MAX_INCOMING_QUEUE,
                "queue must stay bounded"
            );
            // A fresh frame after the flood must still be accepted: no wedge.
            let fresh = signed_envelope(
                &priv_b,
                2,
                3,
                super::MAX_INCOMING_QUEUE as u64 + 65,
                None,
                WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
            );
            send_raw(addr, &fresh).await;
            assert!(
                !c.drain().await.is_empty(),
                "receiver must keep accepting after a queue overflow"
            );
            c.shutdown();
        });
    }

    /// P2 (issue #17): shutdown while a peer is actively writing must
    /// complete bounded — no hang, no panic.
    #[test]
    fn shutdown_under_active_peer_io_is_bounded() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let (peer_a, peer_b, _priv_a, priv_b) = peer_config();
            let (c, addr) = receiver_for(vec![peer_a, peer_b]).await;
            let churn = tokio::spawn(async move {
                for seq in 1..=200u64 {
                    let envelope = signed_envelope(
                        &priv_b,
                        2,
                        3,
                        seq,
                        None,
                        WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
                    );
                    send_raw_no_wait(addr, &envelope).await;
                }
            });
            let shutdown = tokio::spawn(async move {
                c.shutdown();
            });
            let joined = tokio::time::timeout(Duration::from_secs(2), async {
                let _ = churn.await;
                shutdown.await.expect("shutdown task");
            })
            .await;
            assert!(
                joined.is_ok(),
                "shutdown under active peer IO must complete within 2s"
            );
        });
    }

    /// The recovery completion proof is bound to the ACK transcript
    /// (F55/#99 F3): an ACK whose recovery_proof was modified after signing
    /// must fail authentication.
    #[test]
    fn tampered_recovery_proof_ack_is_rejected() {
        async fn fake_peer_tampered_proof() -> std::net::SocketAddr {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("fake peer");
            let address = listener.local_addr().expect("fake peer address");
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept request");
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.contains(&b'\n') {
                    let read = stream.read(&mut chunk).await.expect("read request");
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                }
                let (request_nonce, recipient) = serde_json::from_slice::<Envelope>(&request)
                    .map(|env| (env.nonce, env.node_id))
                    .unwrap_or((0, 0));
                let signing = SigningKey::from_bytes(
                    &node_keys(TAG_B)
                        .0
                        .as_slice()
                        .try_into()
                        .expect("32-byte key"),
                );
                let proof = RecoveryProof {
                    generation: 1,
                    recovery_id: uuid::Uuid::nil(),
                    boundary_lsn: 7,
                    snapshot_digest: "a".repeat(64),
                    frame_count: 1,
                    receiver_ack_lsn: None,
                    tombstone_digest: String::new(),
                };
                let ts_ms = now_ms();
                let ack_body = serde_json::to_vec(&(&true, &Some(7u64), &Some(&proof)))
                    .expect("encode ack body");
                let payload =
                    frame_transcript(ts_ms, request_nonce, 1, 2, recipient, "ack", &ack_body)
                        .expect("encode ack transcript");
                let mut ack = AckEnvelope {
                    ts_ms,
                    nonce: request_nonce,
                    seq: 1,
                    node_id: 2,
                    recipient,
                    accepted: true,
                    ack_lsn: Some(7),
                    recovery_proof: Some(proof),
                    sig: sign(&signing, &payload).expect("sign ack"),
                };
                // Tamper AFTER signing: the signature no longer covers the
                // transmitted proof.
                ack.recovery_proof.as_mut().unwrap().boundary_lsn = 9;
                let mut frame = serde_json::to_vec(&ack).expect("encode ack");
                frame.push(b'\n');
                let _ = stream.write_all(&frame).await;
            });
            address
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let peer_address = fake_peer_tampered_proof().await;
            let handle = MeshHandle::bind(
                1,
                Arc::new(AworsetBlocklist::new(1)),
                "127.0.0.1:0".parse().expect("listen address"),
                vec![MeshPeer::new(2, peer_address, node_keys(TAG_B).1)],
                node_keys(TAG_A).0,
            )
            .await
            .expect("bind mesh");
            let result = handle
                .send_to_ack(
                    peer_address,
                    WireMessage::Standard(MeshMessage::Block(valid_block_delta())),
                )
                .await;
            let error = result.expect_err("a tampered recovery proof must be refused");
            assert!(
                error.to_string().contains("authentication failed"),
                "tampered proof must fail ACK authentication, got: {error}"
            );
            handle.shutdown();
        });
    }

    // ---- WS3: recovery-interruption regression tests ----
    // The receiver assembly is the only source of a completion proof. If it
    // refuses a Complete, `ReceivedMeshMessage::acknowledge` sends accepted=false
    // and the sender never sets `completed_recovery` (never releases its cursor).

    fn recovery_sessions() -> Arc<StdMutex<HashMap<u32, RecoveryAssembly>>> {
        Arc::new(StdMutex::new(HashMap::new()))
    }

    fn recovery_digest(blocks: &[ClusterBlockDelta]) -> String {
        let snapshot = crate::aworset::AworsetSnapshot {
            blocks: blocks.to_vec(),
            ..Default::default()
        };
        let canonical = canonical_snapshot(snapshot).expect("canonical snapshot");
        canonical_snapshot_digest(&canonical).expect("digest")
    }

    fn empty_tombstones() -> crate::aworset::AworsetSnapshot {
        crate::aworset::AworsetSnapshot::default()
    }

    #[test]
    fn recovery_incomplete_frame_set_never_completes() {
        let sessions = recovery_sessions();
        let a = valid_block_delta();
        let mut b = valid_block_delta();
        b.ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 11));
        b.dot.counter = 2;
        let digest = recovery_digest(&[a.clone(), b.clone()]);
        let id = uuid::Uuid::from_u128(0x1001);
        // Frame 0 of 2 arrives with the correct final digest; frame 1 never does.
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            0,
            2,
            std::slice::from_ref(&a),
            &[]
        ));
        assert!(
            complete_recovery(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                2,
                None,
                &empty_tombstones()
            )
            .is_none(),
            "Complete over an incomplete frame set must not produce a proof"
        );
        {
            let guard = sessions.lock().unwrap_or_else(|e| e.into_inner());
            let session = guard.get(&2).expect("session retained");
            assert!(session.completed_proof.is_none(), "no proof for a hole");
            assert!(session.frames[1].is_none(), "missing slot must stay empty");
        }
        // Positive control: only the full set may complete.
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            1,
            2,
            std::slice::from_ref(&b),
            &[]
        ));
        assert!(
            complete_recovery(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                2,
                None,
                &empty_tombstones()
            )
            .is_some(),
            "a full frame set must complete"
        );

        // The hole gate is load-bearing on its own: even if the declared digest
        // equals the digest of the frames received so far, a 2-frame set with
        // one slot missing must never complete.
        let partial = recovery_digest(std::slice::from_ref(&a));
        let hole_id = uuid::Uuid::from_u128(0x0001_0011);
        assert!(record_recovery_frame(
            &sessions,
            3,
            1,
            hole_id,
            10,
            &partial,
            0,
            2,
            std::slice::from_ref(&a),
            &[]
        ));
        assert!(
            complete_recovery(
                &sessions,
                3,
                1,
                hole_id,
                10,
                &partial,
                2,
                None,
                &empty_tombstones()
            )
            .is_none(),
            "a digest match must not bypass the incomplete-frame check"
        );
    }

    #[test]
    fn recovery_tampered_digest_or_frame_count_rejected() {
        let sessions = recovery_sessions();
        let a = valid_block_delta();
        let digest = recovery_digest(std::slice::from_ref(&a));
        let id = uuid::Uuid::from_u128(0x1002);
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            0,
            1,
            std::slice::from_ref(&a),
            &[]
        ));
        assert!(
            complete_recovery(
                &sessions,
                2,
                1,
                id,
                10,
                &"0".repeat(64),
                1,
                None,
                &empty_tombstones()
            )
            .is_none(),
            "tampered snapshot digest must not produce a proof"
        );
        assert!(
            complete_recovery(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                2,
                None,
                &empty_tombstones()
            )
            .is_none(),
            "wrong frame_count must not produce a proof"
        );
        assert!(
            !record_recovery_frame(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                0,
                2,
                std::slice::from_ref(&a),
                &[]
            ),
            "a frame declaring a different count must be rejected"
        );
        assert!(
            complete_recovery(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                1,
                None,
                &empty_tombstones()
            )
            .is_some(),
            "the untouched session must still complete"
        );
    }

    #[test]
    fn recovery_duplicate_complete_is_idempotent() {
        let sessions = recovery_sessions();
        let a = valid_block_delta();
        let digest = recovery_digest(std::slice::from_ref(&a));
        let id = uuid::Uuid::from_u128(0x1003);
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            0,
            1,
            std::slice::from_ref(&a),
            &[]
        ));
        let first = complete_recovery(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            1,
            None,
            &empty_tombstones(),
        )
        .expect("first Complete");
        let second = complete_recovery(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            1,
            None,
            &empty_tombstones(),
        )
        .expect("duplicate Complete");
        assert_eq!(
            first, second,
            "duplicate Complete replays the identical proof"
        );
        let guard = sessions.lock().unwrap_or_else(|e| e.into_inner());
        let session = guard.get(&2).expect("session retained");
        assert!(
            session.frames.is_empty() && session.entry_count == 0,
            "duplicate Complete must not re-apply frames or double-advance state"
        );
    }

    #[test]
    fn recovery_interleaved_generation_stale_complete_rejected() {
        let sessions = recovery_sessions();
        let a = valid_block_delta();
        let mut b = valid_block_delta();
        b.ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 11));
        b.dot.counter = 2;
        let mut c = valid_block_delta();
        c.ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 12));
        c.dot.counter = 3;
        let id1 = uuid::Uuid::from_u128(0x1004);
        let id2 = uuid::Uuid::from_u128(0x2004);
        let d1 = recovery_digest(&[a.clone(), b]);
        let d2 = recovery_digest(std::slice::from_ref(&c));
        // Generation 1 in progress.
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id1,
            10,
            &d1,
            0,
            2,
            std::slice::from_ref(&a),
            &[]
        ));
        // Generation 2 supersedes it (newer generation, frame 0).
        assert!(record_recovery_frame(
            &sessions,
            2,
            2,
            id2,
            10,
            &d2,
            0,
            1,
            std::slice::from_ref(&c),
            &[]
        ));
        assert!(
            complete_recovery(&sessions, 2, 1, id1, 10, &d1, 2, None, &empty_tombstones())
                .is_none(),
            "a stale generation must never complete"
        );
        assert!(
            !record_recovery_frame(&sessions, 2, 1, id1, 10, &d1, 1, 2, &[], &[]),
            "frames from the stale generation must be rejected"
        );
        let proof = complete_recovery(&sessions, 2, 2, id2, 10, &d2, 1, None, &empty_tombstones())
            .expect("the live generation completes");
        assert_eq!(proof.generation, 2);
        assert_eq!(proof.recovery_id, id2);
    }

    #[test]
    fn recovery_reordered_and_duplicate_frames_safe() {
        let sessions = recovery_sessions();
        let a = valid_block_delta();
        let mut b = valid_block_delta();
        b.ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 11));
        b.dot.counter = 2;
        let digest = recovery_digest(&[a.clone(), b.clone()]);
        let id = uuid::Uuid::from_u128(0x1005);
        // Frame 1 before any session exists: rejected, no panic.
        assert!(
            !record_recovery_frame(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                1,
                2,
                std::slice::from_ref(&b),
                &[]
            ),
            "a frame without frame 0 must be rejected"
        );
        assert!(
            sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "a rejected frame must not create a session"
        );
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            0,
            2,
            std::slice::from_ref(&a),
            &[]
        ));
        assert!(
            record_recovery_frame(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                0,
                2,
                std::slice::from_ref(&a),
                &[]
            ),
            "an identical duplicate frame is idempotent"
        );
        let mut tampered = b.clone();
        tampered.dot.counter = 99;
        assert!(
            !record_recovery_frame(
                &sessions,
                2,
                1,
                id,
                10,
                &digest,
                0,
                2,
                std::slice::from_ref(&tampered),
                &[]
            ),
            "a duplicate slot with different content must be rejected"
        );
        assert!(record_recovery_frame(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            1,
            2,
            std::slice::from_ref(&b),
            &[]
        ));
        let proof = complete_recovery(
            &sessions,
            2,
            1,
            id,
            10,
            &digest,
            2,
            None,
            &empty_tombstones(),
        )
        .expect("full reordered set completes");
        assert_eq!(
            proof.snapshot_digest, digest,
            "final state is the complete snapshot"
        );
        assert!(
            sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&2)
                .is_some_and(|s| s.completed_proof.is_some() && s.frames.is_empty())
        );
    }

    /// End-to-end pin: a real sender/receiver pair where frame 1 is refused.
    /// The sender aborts the transfer and `completed_recovery` stays None, so
    /// no cursor may advance. Uses `completed_recovery` directly, not a proxy.
    #[test]
    fn recovery_interrupted_transfer_never_advances_sender_cursor() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        runtime.block_on(async {
            let sender_listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("sender listener");
            let receiver_listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("receiver listener");
            let sender_addr = sender_listener.local_addr().expect("sender addr");
            let receiver_addr = receiver_listener.local_addr().expect("receiver addr");
            let sender_state = Arc::new(AworsetBlocklist::new(1));
            let receiver_state = Arc::new(AworsetBlocklist::new(2));
            sender_state.set_signing_seed(node_keys(TAG_A).0.as_slice().try_into().expect("seed"));
            receiver_state
                .set_signing_seed(node_keys(TAG_B).0.as_slice().try_into().expect("seed"));
            let sender = MeshHandle::bind_from_listener(
                1,
                sender_state.clone(),
                sender_listener,
                vec![MeshPeer::new(2, receiver_addr, node_keys(TAG_B).1)],
                node_keys(TAG_A).0,
            )
            .await
            .expect("sender handle");
            let receiver = MeshHandle::bind_from_listener(
                2,
                receiver_state.clone(),
                receiver_listener,
                vec![MeshPeer::new(1, sender_addr, node_keys(TAG_A).1)],
                node_keys(TAG_B).0,
            )
            .await
            .expect("receiver handle");

            // 17 entries -> chunk_sync produces TWO recovery frames.
            let blocks: Vec<ClusterBlockDelta> = (0..17)
                .map(|i| {
                    let mut d = valid_block_delta();
                    d.ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, i as u8 + 1));
                    d.dot.node_id = 1; // authored by the sender; unattested local deltas
                    d.dot.counter = i as u64 + 1;
                    d
                })
                .collect();
            let snapshot = crate::aworset::AworsetSnapshot {
                blocks,
                ..Default::default()
            };
            sender.request_full_sync(receiver_addr, 1, snapshot).await;
            assert!(sender.completed_recovery(receiver_addr).await.is_none());

            let mut saw_frame1 = false;
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                for received in receiver.drain_with_ack().await {
                    let reject = matches!(
                        &received.recovery,
                        Some(ReceivedRecovery::Frame { frame_index: 1, .. })
                    );
                    if let MeshMessage::Sync { blocks, unblocks } = &received.message {
                        for d in blocks {
                            receiver_state.merge_delta(d);
                        }
                        for u in unblocks {
                            receiver_state.merge_unblock_delta(u);
                        }
                    }
                    if reject {
                        saw_frame1 = true;
                    }
                    received.acknowledge_durable(!reject);
                }
                if saw_frame1 {
                    // Let the sender observe the refusal; its retry never sends Complete.
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    for received in receiver.drain_with_ack().await {
                        let reject = matches!(
                            &received.recovery,
                            Some(ReceivedRecovery::Frame { frame_index: 1, .. })
                        );
                        received.acknowledge_durable(!reject);
                    }
                    break;
                }
                if std::time::Instant::now() > deadline {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                saw_frame1,
                "the two-frame recovery must have been attempted"
            );
            assert!(
                sender.completed_recovery(receiver_addr).await.is_none(),
                "a refused frame must never advance the sender recovery cursor"
            );
            assert!(
                sender.recovery_completion_pending(receiver_addr).await,
                "the interrupted recovery stays pinned, not released"
            );
            {
                let guard = receiver
                    .receiver_recovery
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let session = guard.get(&1).expect("receiver session must exist");
                assert!(
                    session.completed_proof.is_none(),
                    "receiver produced no proof for an interrupted transfer"
                );
                assert!(
                    session.frames.iter().any(Option::is_none),
                    "the refused frame leaves the set provably incomplete"
                );
            }
            sender.shutdown();
            receiver.shutdown();
        });
    }
}
