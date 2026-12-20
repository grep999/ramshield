//! Checkpoint snapshot: durable image of enforcement state at an LSN.
//! Written by the engine on a periodic loop; loaded at boot to skip
//! replaying historical WAL entries before the checkpoint boundary.
//!
//! Expirations are persisted as ABSOLUTE Unix-epoch ns deadlines, not
//! remaining seconds — a restored checkpoint's remaining TTL is computed
//! at recovery time against the recovery clock, so downtime shrinks (and
//! can expire) temporary blocks exactly like live operation would.

use ramshield_storage::{
    BlockState as StorageBlockState, IpRecord as StorageIpRecord, Store, Value,
    checkpoint_shared::{CheckpointState, CidrSnapshot},
};
use ramshield_types::{BlockReason, IpNetwork, Result, RsError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::IpAddr;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Instant;

/// Per-IP block state carried in a checkpoint.
#[derive(Debug, Serialize, Deserialize)]
pub struct IpBlockSnapshot {
    pub ip: IpAddr,
    pub reason: String,
    pub since_ns: u64,
    /// None → permanent block. Some(ns) → absolute Unix-epoch deadline ns.
    pub expires_at_ns: Option<u64>,
}

/// Snapshot of enforcement state at a given LSN.
/// On recovery: load snapshot, then replay WAL entries > lsn.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct CheckpointSnapshot {
    pub lsn: u64,
    pub ts_ns: u64,
    pub blocked_ips: Vec<IpBlockSnapshot>,
    pub active_cidrs: Vec<CidrSnapshot>,
    /// Complete mesh provenance, including tombstones. Older snapshots decode
    /// as None and require retained WAL history for safe mesh recovery.
    #[cfg(feature = "mesh")]
    #[serde(default)]
    pub mesh_state: Option<ramshield_mesh::aworset::AworsetSnapshot>,
}

/// Build snapshot path from WAL base dir and LSN.
pub fn snapshot_path(wal_dir: &str, lsn: u64) -> String {
    PathBuf::from(wal_dir)
        .join(format!("snapshot.{lsn:020}.ckpt"))
        .to_string_lossy()
        .to_string()
}

/// Write snapshot atomically: tmp + fsync + rename.
pub fn write_snapshot(dir: &str, snap: &CheckpointSnapshot, lsn: u64) -> Result<String> {
    let path = snapshot_path(dir, lsn);
    let tmp = format!("{path}.tmp");
    let json = serde_json::to_vec(snap).map_err(|e| RsError::Serde(e.to_string()))?;
    // The loader refuses anything larger than MAX_SNAPSHOT_BYTES. A snapshot
    // that cannot be loaded must never be committed: the caller would advance
    // the checkpoint and let the WAL history it depends on be pruned, leaving
    // nothing recoverable. Refuse BEFORE touching the filesystem; the caller
    // then skips `finish_checkpoint` and the WAL is retained.
    if json.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "checkpoint snapshot is {} bytes, exceeding the loadable limit of {MAX_SNAPSHOT_BYTES}; checkpoint not committed",
                json.len()
            ),
        )
        .into());
    }
    {
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    fsync_dir(dir)?;
    Ok(path)
}

/// F-005: prune obsolete snapshots after a checkpoint is durably committed.
/// Keeps `keep_lsn` (the snapshot just committed) plus the newest other
/// generation as a fallback, removes the rest, then syncs the directory so
/// the deletions survive a crash. WAL retention never touched these files,
/// so they accumulated one per checkpoint without bound.
pub fn prune_snapshots(dir: &str, keep_lsn: u64) -> Result<usize> {
    let mut keep: Vec<u64> = vec![keep_lsn];
    let mut others: Vec<u64> = std::fs::read_dir(dir)
        .map_err(RsError::Io)?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(|n| n.to_string()))
        .filter_map(|n| {
            let rest = n.strip_prefix("snapshot.")?;
            let lsn = rest.strip_suffix(".ckpt")?.parse::<u64>().ok()?;
            Some(lsn)
        })
        .filter(|lsn| *lsn != keep_lsn)
        .collect();
    others.sort_unstable();
    if let Some(newest) = others.pop() {
        keep.push(newest);
    }
    let mut removed = 0usize;
    for lsn in others {
        let path = snapshot_path(dir, lsn);
        match std::fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RsError::Io(e)),
        }
    }
    if removed > 0 {
        fsync_dir(dir)?;
    }
    Ok(removed)
}

/// Load snapshot from file. Returns Ok(None) when file does not exist.
/// Corrupt content returns an error — the caller decides whether to fall
/// back to full WAL replay.
pub fn load_snapshot(path: &str) -> Result<Option<CheckpointSnapshot>> {
    load_snapshot_bounded(path, MAX_SNAPSHOT_BYTES)
}

/// Upper bound on a checkpoint file read into memory at startup. A corrupt or
/// hostile file larger than this is rejected before it can exhaust RAM; the
/// caller falls back to full WAL replay, exactly as for any other bad snapshot.
/// B-11: load-time ceiling for a checkpoint snapshot. Structural, not
/// operational: it bounds a single read, independent of `wal.retention_max_bytes`
/// (a snapshot is not a WAL segment). Raise only with the loader.
pub const MAX_SNAPSHOT_BYTES: u64 = 512 * 1024 * 1024;

fn load_snapshot_bounded(path: &str, max_bytes: u64) -> Result<Option<CheckpointSnapshot>> {
    let p = PathBuf::from(path);
    if !p.exists() {
        return Ok(None);
    }
    let f = File::open(path)?;
    let mut bytes = Vec::new();
    // Read at most max_bytes + 1 so an oversized file is detected without
    // trusting metadata (the file may grow between stat and read).
    f.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("checkpoint snapshot exceeds {max_bytes} bytes"),
        )
        .into());
    }
    let snap = serde_json::from_slice::<CheckpointSnapshot>(&bytes)
        .map_err(|e| RsError::Serde(e.to_string()))?;
    Ok(Some(snap))
}

pub fn snapshot_exists(wal_dir: &str, lsn: u64) -> bool {
    PathBuf::from(snapshot_path(wal_dir, lsn)).exists()
}

fn fsync_dir(dir: &str) -> Result<()> {
    let d = File::open(dir)?;
    d.sync_all()?;
    Ok(())
}

pub fn now_unix_ns() -> u64 {
    ramshield_types::unix_now_ns()
}

/// Build a snapshot from the live store + explicit checkpoint state.
///
/// `state` carries the enforcement-owned absolute deadlines (IP + CIDR);
/// the snapshot MUST represent actual enforcement state, never a guessed
/// TTL. Permanent blocks carry `expires_at_ns: None`; temporary ones carry
/// the live deadline from the mirror.
pub fn build_snapshot(store: &Store, state: &CheckpointState, lsn: u64) -> CheckpointSnapshot {
    let now_ns = now_unix_ns();
    let blocked_ips: Vec<IpBlockSnapshot> = store
        .get_all_blocked_ips()
        .into_iter()
        .filter_map(|ip| {
            let value = store.get(&ip)?;
            let Value::IpRecord(record) = value else {
                return None;
            };
            let StorageBlockState::Blocked {
                ref reason,
                since_ns,
            } = record.block_state
            else {
                return None;
            };
            Some(IpBlockSnapshot {
                ip,
                reason: reason.as_str().to_string(),
                since_ns,
                expires_at_ns: state.ip_expirations.get(&ip).copied(),
            })
        })
        .collect();
    let active_cidrs: Vec<CidrSnapshot> = state
        .cidrs
        .iter()
        .map(|c| CidrSnapshot {
            network: c.network,
            expires_at_ns: c.expires_at_ns,
        })
        .collect();
    CheckpointSnapshot {
        lsn,
        ts_ns: now_ns,
        blocked_ips,
        active_cidrs,
        #[cfg(feature = "mesh")]
        mesh_state: None,
    }
}

#[cfg(feature = "mesh")]
pub fn build_snapshot_with_mesh(
    store: &Store,
    state: &CheckpointState,
    lsn: u64,
    mesh_state: ramshield_mesh::aworset::AworsetSnapshot,
) -> CheckpointSnapshot {
    let mut snapshot = build_snapshot(store, state, lsn);
    snapshot.mesh_state = Some(mesh_state);
    snapshot
}

/// Expired-snapshot-block policy for `restore_from_snapshot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpiryVerdict {
    /// Block is live; carry the remaining deadline (ns).
    Live { remaining_ns: u64 },
    /// Deadline already passed (or clock went backwards past it).
    Expired,
    /// No deadline — permanent.
    Permanent,
}

fn classify(expires_at_ns: Option<u64>, now_ns: u64) -> ExpiryVerdict {
    match expires_at_ns {
        None => ExpiryVerdict::Permanent,
        Some(deadline) if deadline > now_ns => ExpiryVerdict::Live {
            remaining_ns: deadline - now_ns,
        },
        Some(_) => ExpiryVerdict::Expired,
    }
}

/// Restore store block records from a snapshot.
///
/// IP records are inserted as Blocked (permanent for `None` deadlines;
/// temporary ones re-inserted with their remaining TTL so Store's passive
/// expiry wheel matches enforcement's schedule). CIDR membership is written
/// into `store.active_cidrs` — the single userspace authority.
///
/// Returns `SnapshotRestoreState`: the absolute deadlines that enforcement
/// must re-arm (`restore_expirations` / `restore_cidr_blocks`), plus the
/// snapshot LSN for the WAL tail replay. Expired snapshot entries are
/// dropped here (they must not resurrect as live blocks).
/// A-001: undo only what a failed restore changed. Newly created IPs are
/// removed; IPs this restore REPLACED are put back exactly (same value and
/// same absolute expiry). CIDRs come from the ownership-scoped Reserved list.
/// Boot calls restore before any worker threads start, so nothing concurrent
/// can observe or race this intermediate state.
fn rollback_owned(
    store: &Store,
    owned_ips: &[IpAddr],
    prior_ips: &HashMap<IpAddr, Option<(Value, Option<Instant>)>>,
    owned_cidrs: &[IpNetwork],
    ram_lim: usize,
) -> Result<()> {
    let mut first_err: Option<RsError> = None;
    for ip in owned_ips.iter().rev() {
        // Free the snapshot slot first: the original record fit the RAM
        // budget at baseline, so restoring it after removing its replacement
        // cannot exceed the limit.
        store.remove(ip);
        if let Some((value, expires_at)) = prior_ips.get(ip).and_then(|p| p.as_ref()) {
            let res = if rollback_reinsert_fails_once() {
                Err(RsError::InvalidState(
                    "injected rollback reinsertion failure".into(),
                ))
            } else {
                store.insert_entry_exact(*ip, value.clone(), *expires_at, ram_lim)
            };
            if let Err(e) = res {
                tracing::error!(ip = %ip, error = %e, "rollback failed to restore replaced record");
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    for net in owned_cidrs {
        store.remove_active_cidr(net);
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// A-001-R1 test seam: force one rollback reinsertion failure.
#[cfg(test)]
static FAIL_ROLLBACK_REINSERT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
fn rollback_reinsert_fails_once() -> bool {
    FAIL_ROLLBACK_REINSERT.swap(false, std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(test))]
fn rollback_reinsert_fails_once() -> bool {
    false
}

/// Combine the restore failure with the rollback outcome. A failed rollback
/// is a distinct fatal error (SnapshotRollbackFailed): the Store is NOT back
/// at its pre-restore state and callers must not treat this as an ordinary
/// rejected snapshot.
fn rollback_outcome(original: RsError, rollback: Result<()>) -> RsError {
    match rollback {
        Ok(()) => original,
        Err(rb) => RsError::SnapshotRollbackFailed {
            original: original.to_string(),
            rollback: rb.to_string(),
        },
    }
}

/// Restore a checkpoint snapshot into `store`.
///
/// A-001 boot contract: call ONLY during boot before any worker threads,
/// enforcement actor, or other Store writer starts. Capture-replace-rollback
/// is not atomic; concurrent writers would race `capture_live_entry` against
/// replacement/rollback. Expired physical entries read as absent
/// (`capture_live_entry`), so rollback restores the logical (live) state.
pub fn restore_from_snapshot(store: &Store, snap: &CheckpointSnapshot) -> Result<SnapshotRestore> {
    let now_ns = now_unix_ns();
    let ram_lim = store
        .get_stats()
        .ram_limit_mb
        .max(1)
        .saturating_mul(1024 * 1024);
    // F-01/A-001: ALL snapshot-wide constraints are validated BEFORE any
    // Store mutation (preferred remediation: validate before mutate). The
    // comment once claimed the limit check precedes mutation while the code
    // inserted IP records first — a rejected snapshot then surfaced as
    // partial store state. Validation now happens first, and the later
    // CIDR-admission loop additionally rolls back the IP records it follows
    // (all-or-nothing restore contract).
    let live_cidrs = snap
        .active_cidrs
        .iter()
        .filter(|c| !matches!(classify(c.expires_at_ns, now_ns), ExpiryVerdict::Expired))
        .count();
    if live_cidrs > Store::MAX_ACTIVE_CIDRS {
        return Err(RsError::InvalidState(format!(
            "snapshot carries {live_cidrs} live active CIDRs, exceeds MAX_ACTIVE_CIDRS ({})",
            Store::MAX_ACTIVE_CIDRS
        )));
    }
    let mut snapshot_blocked_ips = Vec::new();
    let mut ip_states = Vec::new();
    let mut ip_expirations = Vec::new();
    let mut cidr_expirations = Vec::new();
    let mut cidr_states = Vec::new();
    // A-001 (reopen): ownership-scoped rollback. owned_ips = keys this
    // restore created or replaced (prior_ips holds the exact pre-restore
    // entry to put back, None = key did not exist). owned_cidrs = only
    // CidrReservation::Reserved entries. Duplicate snapshot keys: first
    // occurrence wins for seeds and ownership.
    let mut owned_ips: Vec<IpAddr> = Vec::new();
    let mut prior_ips: HashMap<IpAddr, Option<(Value, Option<Instant>)>> = HashMap::new();
    let mut seen_ips: HashSet<IpAddr> = HashSet::new();
    let mut owned_cidrs: Vec<IpNetwork> = Vec::new();
    let mut seen_cidrs: HashSet<IpNetwork> = HashSet::new();
    for snap_ip in snap.blocked_ips.iter() {
        let verdict = classify(snap_ip.expires_at_ns, now_ns);
        if let ExpiryVerdict::Expired = verdict {
            // Dead before recovery — drop entirely (never restore, never seed).
            continue;
        }
        // Duplicate snapshot keys: deterministic — first occurrence wins.
        if !seen_ips.insert(snap_ip.ip) {
            continue;
        }
        // Capture the exact pre-restore entry (None = new key) before this
        // restore replaces it, so rollback can put it back unchanged.
        prior_ips.insert(snap_ip.ip, store.capture_live_entry(&snap_ip.ip));
        snapshot_blocked_ips.push(snap_ip.ip);
        ip_states.push((
            snap_ip.ip,
            snap_ip.reason.clone(),
            snap_ip.since_ns,
            snap_ip.expires_at_ns,
        ));
        {
            let rec = StorageIpRecord {
                ip: snap_ip.ip,
                request_count: 0,
                ewma_rps: 0.0,
                cusum_s: 0.0,
                baseline_rps: 0.0,
                prev_sample_hot: false,
                sample_count: 0,
                relative_breach_streak: 0,
                pulse_samples_in_window: 0,
                pulse_window_start_ns: 0,
                first_seen_ns: snap_ip.since_ns,
                last_seen_ns: snap_ip.since_ns,
                bytes_in: 0,
                status_dist: [0; 5],
                proto_fingerprint: 0,
                threat_score: 0.0,
                block_state: StorageBlockState::Blocked {
                    reason: BlockReason::from_reason_str(&snap_ip.reason)
                        .unwrap_or(BlockReason::ManualBlock),
                    since_ns: snap_ip.since_ns,
                },
                variance: 0.1,
                last_bucket_ns: 0,
                last_flush_ns: 0,
                adaptive_sample_count: 0,
                recovery_count: 0,
                bucket_accum_pps: 0.0,
                detector_mode: 0,
            };
            // Store-level TTL (secs) for its passive expiry wheel; the
            // enforcement ring re-arms below from the same deadline.
            let ttl_secs = match verdict {
                ExpiryVerdict::Live { remaining_ns } => {
                    let secs = remaining_ns.div_ceil(1_000_000_000);
                    if let Some(deadline) = snap_ip.expires_at_ns {
                        ip_expirations.push((snap_ip.ip, deadline));
                    }
                    Some(secs)
                }
                _ => None,
            };
            // RS-AUD-002/A-001: a mid-restore capacity failure must not leave
            // partial state behind — boot falls back to full replay with NO
            // seed. undo ONLY entries this restore created/replaced.
            if let Err(e) = store.insert(snap_ip.ip, Value::IpRecord(rec), ttl_secs, ram_lim) {
                let rb = rollback_owned(store, &owned_ips, &prior_ips, &owned_cidrs, ram_lim);
                return Err(rollback_outcome(e, rb));
            }
            owned_ips.push(snap_ip.ip);
        }
    }
    for c in snap.active_cidrs.iter() {
        let verdict = classify(c.expires_at_ns, now_ns);
        if matches!(verdict, ExpiryVerdict::Expired) {
            continue;
        }
        // RS-AUD-003: route through the bounded admission method so the
        // active_cidrs_len counter matches the restored set (a direct insert
        // left the counter at 0 while the set was non-empty, defeating the
        // MAX_ACTIVE_CIDRS ceiling after restart).
        // F-01: propagate admission failure instead of dropping the prefix
        // silently. The bound above makes a false return unreachable for a
        // well-formed snapshot; if it still fires, refuse restore so boot does
        // not continue with an incomplete authoritative CIDR set.
        // A-001: ownership comes from the reservation outcome. AlreadyActive
        // CIDRs precede this restore and MUST NOT be removed by rollback.
        match store.reserve_active_cidr(c.network) {
            crate::storage::CidrReservation::Reserved => {
                owned_cidrs.push(c.network);
                seen_cidrs.insert(c.network);
            }
            crate::storage::CidrReservation::AlreadyActive => {
                // Duplicate snapshot entry already handled this restore.
                if !seen_cidrs.insert(c.network) {
                    continue;
                }
            }
            crate::storage::CidrReservation::Full => {
                let rb = rollback_owned(store, &owned_ips, &prior_ips, &owned_cidrs, ram_lim);
                return Err(rollback_outcome(
                    RsError::InvalidState(format!(
                        "CIDR admission failed during restore at {}, exceeds MAX_ACTIVE_CIDRS ({})",
                        c.network,
                        Store::MAX_ACTIVE_CIDRS
                    )),
                    rb,
                ));
            }
        }
        if let (ExpiryVerdict::Live { .. }, Some(deadline)) = (&verdict, c.expires_at_ns) {
            cidr_expirations.push((c.network, deadline));
        }
        if !matches!(verdict, ExpiryVerdict::Expired) {
            cidr_states.push((c.network, c.expires_at_ns));
        }
    }
    Ok(SnapshotRestore {
        snapshot_blocked_ips,
        ip_states,
        ip_expirations,
        cidr_expirations,
        cidr_states,
        lsn: snap.lsn,
    })
}

/// Expiration schedules + LSN handed back by `restore_from_snapshot`.
pub struct SnapshotRestore {
    /// All IPs that were blocked in the snapshot (permanent + temporary).
    /// Used to clean store state before tail replay — without it, a snapshot
    /// IP unblocked in the tail stays blocked because the tail fold doesn't
    /// touch it.
    pub snapshot_blocked_ips: Vec<IpAddr>,
    /// Exact semantic snapshot state: (ip, reason, since_ns, absolute_expiry).
    /// None expiry means permanent. Used to seed WAL tail replay without
    /// reconstructing history from recovery-time clocks.
    pub ip_states: Vec<(IpAddr, String, u64, Option<u64>)>,
    /// (ip, absolute Unix-ns deadline) — enforcement converts to remaining
    /// seconds only when re-arming the monotonic TTL ring.
    pub ip_expirations: Vec<(IpAddr, u64)>,
    /// (network, absolute Unix-ns deadline) — enforcement converts to
    /// remaining seconds only when re-arming the CIDR TTL index.
    pub cidr_expirations: Vec<(IpNetwork, u64)>,
    /// Exact semantic CIDR snapshot state: (network, absolute deadline).
    /// None means permanent. Used to seed WAL tail replay.
    pub cidr_states: Vec<(IpNetwork, Option<u64>)>,
    /// Snapshot LSN — WAL tail replay starts after it.
    pub lsn: u64,
}

/// Convert an absolute Unix-ns deadline back into a monotonic Instant for
/// enforcement's TTL ring. Checked: a deadline before "now" clamps to now.
pub fn instant_from_unix_ns(deadline_ns: u64, now_unix_ns: u64) -> std::time::Instant {
    let ahead_ns = deadline_ns.saturating_sub(now_unix_ns);
    std::time::Instant::now() + std::time::Duration::from_nanos(ahead_ns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(oct: [u8; 4]) -> IpNetwork {
        IpNetwork::new(IpAddr::from(oct), 24).unwrap()
    }

    #[test]
    fn classify_verdicts() {
        let now = 1_000_000_000u64;
        assert_eq!(classify(None, now), ExpiryVerdict::Permanent);
        assert_eq!(
            classify(Some(now + 5), now),
            ExpiryVerdict::Live { remaining_ns: 5 }
        );
        assert_eq!(classify(Some(now), now), ExpiryVerdict::Expired);
        assert_eq!(classify(Some(now - 5), now), ExpiryVerdict::Expired);
    }

    #[test]
    fn oversized_snapshot_is_rejected_without_full_read() {
        let dir = std::env::temp_dir().join(format!("rs-snap-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("snap.json");
        std::fs::write(&path, vec![b' '; 65]).unwrap();
        let err = load_snapshot_bounded(path.to_str().unwrap(), 64).unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
        // Within the limit the content is parsed (and fails as corrupt JSON,
        // not as oversized).
        std::fs::write(&path, vec![b' '; 64]).unwrap();
        let err = load_snapshot_bounded(path.to_str().unwrap(), 64).unwrap_err();
        assert!(!err.to_string().contains("exceeds"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P2 (76/100 audit): malformed snapshot bytes must fail load with an
    /// error, never a partial `Some` snapshot. Boot falls back only on
    /// `Ok(None)`/Err handling upstream; a silently-truncated parse would
    /// resurrect incomplete enforcement state.
    #[test]
    fn malformed_snapshot_is_rejected() {
        let dir = std::env::temp_dir().join(format!("rs-snap-malformed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("snap.json");
        for payload in [
            b"{\"lsn\":".as_slice(),
            b"not json".as_slice(),
            b"[]".as_slice(),
            b"{\"lsn\":\"x\"}".as_slice(),
        ] {
            std::fs::write(&path, payload).unwrap();
            assert!(
                load_snapshot_bounded(path.to_str().unwrap(), 1024).is_err(),
                "malformed snapshot must be rejected: {:?}",
                String::from_utf8_lossy(payload)
            );
        }
        // Missing file stays Ok(None): that is the first-boot path, distinct
        // from corruption.
        assert!(
            load_snapshot_bounded(dir.join("missing.json").to_str().unwrap(), 1024)
                .unwrap()
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_roundtrip_preserves_deadlines() {
        let store = Store::new(16);
        let ip = IpAddr::from([10, 4, 4, 4]);
        let deadline = now_unix_ns() + 30_000_000_000;
        let mut ip_exp = std::collections::HashMap::new();
        ip_exp.insert(ip, deadline);
        let state = CheckpointState {
            ip_expirations: ip_exp,
            cidrs: vec![CidrSnapshot {
                network: net([172, 16, 9, 0]),
                expires_at_ns: None,
            }],
        };
        // Seed a blocked record.
        let rec = StorageIpRecord {
            ip,
            request_count: 0,
            ewma_rps: 0.0,
            cusum_s: 0.0,
            baseline_rps: 0.0,
            prev_sample_hot: false,
            sample_count: 0,
            relative_breach_streak: 0,
            pulse_samples_in_window: 0,
            pulse_window_start_ns: 0,
            first_seen_ns: now_unix_ns(),
            last_seen_ns: now_unix_ns(),
            bytes_in: 0,
            status_dist: [0; 5],
            proto_fingerprint: 0,
            threat_score: 0.0,
            block_state: StorageBlockState::Blocked {
                reason: BlockReason::ManualBlock,
                since_ns: now_unix_ns(),
            },
            variance: 0.1,
            last_bucket_ns: 0,
            last_flush_ns: 0,
            adaptive_sample_count: 0,
            recovery_count: 0,
            bucket_accum_pps: 0.0,
            detector_mode: 0,
        };
        store
            .insert(ip, Value::IpRecord(rec), None, 256 * 1024 * 1024)
            .unwrap();
        let snap = build_snapshot(&store, &state, 42);
        assert_eq!(snap.blocked_ips[0].expires_at_ns, Some(deadline));
        assert_eq!(snap.active_cidrs.len(), 1);
        assert_eq!(snap.active_cidrs[0].expires_at_ns, None);

        // Restore into a fresh store.
        let store2 = Store::new(16);
        let restored = restore_from_snapshot(&store2, &snap).unwrap();
        assert!(store2.get(&ip).unwrap().is_blocked());
        assert!(store2.active_cidrs.get(&net([172, 16, 9, 0])).is_some());
        assert_eq!(restored.lsn, 42);
        assert_eq!(restored.ip_states.len(), 1);
        assert_eq!(restored.ip_states[0].0, ip);
        assert_eq!(restored.ip_states[0].2, snap.blocked_ips[0].since_ns);
        assert_eq!(restored.ip_states[0].3, Some(deadline));
        // Restore keeps the authoritative absolute deadline intact.
        let (_, restored_deadline) = restored.ip_expirations[0];
        assert_eq!(restored_deadline, deadline);
        assert!(
            restored.cidr_expirations.is_empty(),
            "permanent CIDR has no deadline"
        );
    }

    #[cfg(feature = "mesh")]
    #[test]
    fn checkpoint_roundtrip_preserves_mesh_dots_and_tombstones() {
        let mesh = ramshield_mesh::aworset::AworsetBlocklist::new(7);
        let ip = IpAddr::from([192, 0, 2, 101]);
        let first = mesh
            .record_ban(ip, 60_000, 1)
            .expect("dot counter available");
        let peer = ramshield_mesh::aworset::AworsetBlocklist::new(8);
        let concurrent = peer
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        mesh.merge_delta(&concurrent);
        mesh.merge_unblock_delta(&ramshield_mesh::aworset::ClusterUnblockDelta {
            ip,
            dot: first.dot,
            removed_by: 7,
            attestation: None,
        });
        let mesh_state = mesh.export_snapshot();

        let store = Store::new(16);
        let snapshot =
            build_snapshot_with_mesh(&store, &CheckpointState::default(), 99, mesh_state.clone());
        let encoded = serde_json::to_vec(&snapshot).unwrap();
        let decoded: CheckpointSnapshot = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.mesh_state, Some(mesh_state.clone()));

        let restored = ramshield_mesh::aworset::AworsetBlocklist::new(9);
        restored.restore_snapshot(decoded.mesh_state.as_ref().unwrap());
        assert_eq!(restored.export_snapshot(), mesh_state);
        assert!(restored.is_blocked(&ip, now_unix_ns() / 1_000_000));
    }

    #[test]
    fn expired_snapshot_blocks_are_dropped() {
        let store = Store::new(16);
        let ip = IpAddr::from([10, 5, 5, 5]);
        let past = now_unix_ns().saturating_sub(10_000_000_000);
        let snap = CheckpointSnapshot {
            lsn: 7,
            ts_ns: past,
            blocked_ips: vec![IpBlockSnapshot {
                ip,
                reason: "manual".into(),
                since_ns: past,
                expires_at_ns: Some(past + 2_000_000_000), // expired 8s ago
            }],
            active_cidrs: vec![],
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        let restored = restore_from_snapshot(&store, &snap).unwrap();
        assert!(store.get(&ip).is_none(), "expired block must not resurrect");
        assert!(restored.ip_expirations.is_empty());
    }

    #[test]
    fn build_snapshot_without_deadline_is_permanent() {
        let store = Store::new(16);
        let ip = IpAddr::from([10, 6, 6, 6]);
        let rec = StorageIpRecord {
            ip,
            request_count: 0,
            ewma_rps: 0.0,
            cusum_s: 0.0,
            baseline_rps: 0.0,
            prev_sample_hot: false,
            sample_count: 0,
            relative_breach_streak: 0,
            pulse_samples_in_window: 0,
            pulse_window_start_ns: 0,
            first_seen_ns: now_unix_ns(),
            last_seen_ns: now_unix_ns(),
            bytes_in: 0,
            status_dist: [0; 5],
            proto_fingerprint: 0,
            threat_score: 0.0,
            block_state: StorageBlockState::Blocked {
                reason: BlockReason::ManualBlock,
                since_ns: now_unix_ns(),
            },
            variance: 0.1,
            last_bucket_ns: 0,
            last_flush_ns: 0,
            adaptive_sample_count: 0,
            recovery_count: 0,
            bucket_accum_pps: 0.0,
            detector_mode: 0,
        };
        store
            .insert(ip, Value::IpRecord(rec), None, 256 * 1024 * 1024)
            .unwrap();
        let state = CheckpointState::default();
        let snap = build_snapshot(&store, &state, 1);
        assert_eq!(snap.blocked_ips[0].expires_at_ns, None);
        let store2 = Store::new(16);
        let restored = restore_from_snapshot(&store2, &snap).unwrap();
        assert!(store2.get(&ip).unwrap().is_blocked());
        assert!(restored.ip_expirations.is_empty(), "permanent → no re-arm");
    }

    /// RS-AUD-003: snapshot CIDR restore must maintain active_cidrs_len.
    #[test]
    fn snapshot_restore_maintains_cidr_counter() {
        let store = Store::new(16);
        let snap = CheckpointSnapshot {
            active_cidrs: vec![CidrSnapshot {
                network: net([10, 0, 0, 0]),
                expires_at_ns: None,
            }],
            ..CheckpointSnapshot::default()
        };
        restore_from_snapshot(&store, &snap).unwrap();
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            1,
            "counter must equal the restored set size"
        );
    }

    /// F-01: a snapshot carrying more active CIDRs than the Store can admit
    /// (MAX_ACTIVE_CIDRS) must be rejected with an error, not silently
    /// truncated. The old code did `let _ = insert_active_cidr(..)`, dropping
    /// excess prefixes while startup reported healthy — the restored CIDR set
    /// (authoritative for XDP reconcile) was incomplete with no signal.
    #[test]
    fn oversized_cidr_snapshot_is_rejected() {
        // MAX_ACTIVE_CIDRS +1 distinct /24s. Build via second/third octet so
        // every entry is a unique network after /24 masking.
        let n = Store::MAX_ACTIVE_CIDRS + 1;
        let mut cidrs = Vec::with_capacity(n);
        for i in 0..n {
            let a = 10u8.wrapping_add((i >> 16) as u8);
            let b = ((i >> 8) & 0xff) as u8;
            let c = (i & 0xff) as u8;
            cidrs.push(CidrSnapshot {
                network: net([a, b, c, 0]),
                expires_at_ns: None, // permanent → all survive classify()
            });
        }
        let store = Store::new(16);
        let snap = CheckpointSnapshot {
            active_cidrs: cidrs,
            ..CheckpointSnapshot::default()
        };
        let err = match restore_from_snapshot(&store, &snap) {
            Ok(_) => panic!("oversized CIDR snapshot must be rejected"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("MAX_ACTIVE_CIDRS"),
            "error must name the ceiling: {err}"
        );
        // Rejected BEFORE mutation: the store must be untouched.
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "oversized snapshot must not partially populate the store"
        );
    }

    /// RS-AUD-002: a mid-restore capacity failure leaves no partial records.
    #[test]
    fn failed_restore_cleans_partial_records() {
        let store = Store::new(16);
        store
            .traffic
            .ram_limit_mb
            .store(1, std::sync::atomic::Ordering::Relaxed);
        // Pre-fill to the RAM ceiling so the snapshot insert fails.
        let mut i = 0u32;
        while store
            .insert(
                IpAddr::from([10, 1, (i >> 8) as u8, i as u8]),
                Value::IpRecord(StorageIpRecord {
                    ip: IpAddr::from([10, 1, (i >> 8) as u8, i as u8]),
                    request_count: 0,
                    ewma_rps: 0.0,
                    cusum_s: 0.0,
                    baseline_rps: 0.0,
                    prev_sample_hot: false,
                    sample_count: 0,
                    relative_breach_streak: 0,
                    pulse_samples_in_window: 0,
                    pulse_window_start_ns: 0,
                    first_seen_ns: 0,
                    last_seen_ns: 0,
                    bytes_in: 0,
                    status_dist: [0; 5],
                    proto_fingerprint: 0,
                    threat_score: 0.0,
                    block_state: StorageBlockState::Clean,
                    variance: 0.1,
                    last_bucket_ns: 0,
                    last_flush_ns: 0,
                    adaptive_sample_count: 0,
                    recovery_count: 0,
                    bucket_accum_pps: 0.0,
                    detector_mode: 0,
                }),
                None,
                1 << 20,
            )
            .is_ok()
        {
            i += 1;
        }
        // Free exactly one slot so the FIRST snapshot insert succeeds and the
        // second fails — the partial-restore case the cleanup must handle.
        let freed = IpAddr::from([10, 1, ((i - 1) >> 8) as u8, (i - 1) as u8]);
        store.remove(&freed);
        let snap = CheckpointSnapshot {
            blocked_ips: vec![
                IpBlockSnapshot {
                    ip: IpAddr::from([10, 9, 9, 1]),
                    reason: "manual".into(),
                    since_ns: 0,
                    expires_at_ns: None,
                },
                IpBlockSnapshot {
                    ip: IpAddr::from([10, 9, 9, 2]),
                    reason: "manual".into(),
                    since_ns: 0,
                    expires_at_ns: None,
                },
            ],
            ..CheckpointSnapshot::default()
        };
        assert!(
            restore_from_snapshot(&store, &snap).is_err(),
            "restore must fail at capacity"
        );
        for ip in ["10.9.9.1", "10.9.9.2"] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(
                !matches!(store.get(&ip), Some(Value::IpRecord(r)) if matches!(r.block_state, StorageBlockState::Blocked { .. })),
                "partial restore left {ip} blocked"
            );
        }
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;

    /// F-005: snapshots accumulated one per checkpoint; prune keeps the
    /// committed one plus a single fallback generation.
    #[test]
    fn prune_keeps_current_and_one_fallback() {
        let dir = std::env::temp_dir().join(format!("rs-ckpt-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for lsn in [10u64, 20, 30, 40] {
            std::fs::write(snapshot_path(dir.to_str().unwrap(), lsn), b"{}").unwrap();
        }
        let removed = prune_snapshots(dir.to_str().unwrap(), 40).unwrap();
        assert_eq!(removed, 2, "keep 40 and newest fallback 30");
        assert!(std::path::Path::new(&snapshot_path(dir.to_str().unwrap(), 40)).exists());
        assert!(std::path::Path::new(&snapshot_path(dir.to_str().unwrap(), 30)).exists());
        assert!(!std::path::Path::new(&snapshot_path(dir.to_str().unwrap(), 10)).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A-001: a snapshot rejected for exceeding MAX_ACTIVE_CIDRS must leave the
    /// Store byte-for-byte unchanged — no partially restored IP records, no
    /// CIDR membership, no counter drift.
    #[test]
    fn rejected_snapshot_leaves_store_untouched() {
        use crate::storage::{BlockState, IpRecord, Value};
        let store = Store::new(64);
        store.set_ram_limit_mb_for_testing(64);
        // Pre-existing state that must survive untouched.
        let existing: IpAddr = "198.51.100.200".parse().unwrap();
        store
            .insert(
                existing,
                Value::IpRecord(IpRecord {
                    ip: existing,
                    request_count: 7,
                    ewma_rps: 1.5,
                    cusum_s: 0.25,
                    baseline_rps: 1.0,
                    prev_sample_hot: true,
                    sample_count: 9,
                    relative_breach_streak: 1,
                    pulse_samples_in_window: 0,
                    pulse_window_start_ns: 0,
                    first_seen_ns: 1,
                    last_seen_ns: 2,
                    bytes_in: 33,
                    status_dist: [1, 2, 3, 4, 5],
                    proto_fingerprint: 6,
                    threat_score: 0.5,
                    block_state: BlockState::Clean,
                    variance: 0.1,
                    last_bucket_ns: 0,
                    last_flush_ns: 0,
                    adaptive_sample_count: 0,
                    recovery_count: 0,
                    bucket_accum_pps: 0.0,
                    detector_mode: 0,
                }),
                None,
                64 * 1024 * 1024,
            )
            .unwrap();

        let mut blocked = Vec::new();
        for n in 0..3u32 {
            blocked.push(IpBlockSnapshot {
                ip: IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 10 + n as u8)),
                reason: "manual".into(),
                since_ns: 5,
                expires_at_ns: None,
            });
        }
        // One CIDR beyond the admission ceiling.
        let mut cidrs = Vec::new();
        for n in 0..=Store::MAX_ACTIVE_CIDRS {
            let a = 0x0a00_0000u32.wrapping_add(n as u32);
            cidrs.push(CidrSnapshot {
                network: IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::from(a)), 32).unwrap(),
                expires_at_ns: None,
            });
        }
        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: blocked,
            active_cidrs: cidrs,
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        let err = match restore_from_snapshot(&store, &snap) {
            Ok(_) => panic!("oversized CIDR snapshot must be rejected"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("MAX_ACTIVE_CIDRS"), "{err}");

        // Store unchanged: the existing record survives with its values, no
        // snapshot IP was inserted, and no CIDR membership leaked.
        match store.get(&existing) {
            Some(Value::IpRecord(rec)) => {
                assert_eq!(rec.request_count, 7);
                assert_eq!(rec.bytes_in, 33);
                assert!(matches!(rec.block_state, BlockState::Clean));
            }
            other => panic!("pre-existing record must be untouched, got {other:?}"),
        }
        for n in 0..3u8 {
            let ip: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 10 + n));
            assert!(
                store.get(&ip).is_none(),
                "rejected snapshot must not insert {ip}"
            );
        }
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "rejected snapshot must not leave CIDR membership behind"
        );
        assert!(store.active_cidrs.is_empty());
    }
    fn blocked_record(ip: IpAddr, reason: &str, since: u64) -> StorageIpRecord {
        StorageIpRecord {
            ip,
            request_count: 0,
            ewma_rps: 0.0,
            cusum_s: 0.0,
            baseline_rps: 0.0,
            prev_sample_hot: false,
            sample_count: 0,
            relative_breach_streak: 0,
            pulse_samples_in_window: 0,
            pulse_window_start_ns: 0,
            first_seen_ns: since,
            last_seen_ns: since,
            bytes_in: 0,
            status_dist: [0; 5],
            proto_fingerprint: 0,
            threat_score: 0.0,
            block_state: StorageBlockState::Blocked {
                reason: BlockReason::from_reason_str(reason).unwrap_or(BlockReason::ManualBlock),
                since_ns: since,
            },
            variance: 0.1,
            last_bucket_ns: 0,
            last_flush_ns: 0,
            adaptive_sample_count: 0,
            recovery_count: 0,
            bucket_accum_pps: 0.0,
            detector_mode: 0,
        }
    }

    /// A-001 (reopen): a failed restore must not remove state it did not
    /// create — pre-existing IPs and AlreadyActive CIDRs must survive even
    /// when the defensive rollback branch fires. Reaches the CIDR-admission
    /// Full branch deterministically: pre-fill the Store to MAX_ACTIVE_CIDRS
    /// with the snapshot's existing CIDR included, then a single new CIDR
    /// must be refused and rolled back.
    #[test]
    fn failed_restore_preserves_preexisting_state() {
        let store = Store::new(64);
        store.set_ram_limit_mb_for_testing(64);

        // Pre-existing IP (must survive untouched).
        let existing_ip: IpAddr = "198.51.100.200".parse().unwrap();
        let baseline_rec = StorageIpRecord {
            ip: existing_ip,
            request_count: 7,
            ewma_rps: 1.5,
            cusum_s: 0.25,
            baseline_rps: 1.0,
            prev_sample_hot: true,
            sample_count: 9,
            relative_breach_streak: 1,
            pulse_samples_in_window: 0,
            pulse_window_start_ns: 0,
            first_seen_ns: 1,
            last_seen_ns: 2,
            bytes_in: 33,
            status_dist: [1, 2, 3, 4, 5],
            proto_fingerprint: 6,
            threat_score: 0.5,
            block_state: StorageBlockState::Clean,
            variance: 0.1,
            last_bucket_ns: 0,
            last_flush_ns: 0,
            adaptive_sample_count: 0,
            recovery_count: 0,
            bucket_accum_pps: 0.0,
            detector_mode: 0,
        };
        store
            .insert(
                existing_ip,
                Value::IpRecord(baseline_rec.clone()),
                Some(60),
                64 * 1024 * 1024,
            )
            .unwrap();
        let (_, baseline_expiry) = store.capture_live_entry(&existing_ip).unwrap();
        assert!(
            baseline_expiry.is_some(),
            "baseline record should carry a TTL"
        );

        // Pre-existing CIDR that the snapshot will ALSO carry (AlreadyActive).
        let existing_cidr =
            IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 90, 0, 0)), 24).unwrap();
        assert!(store.insert_active_cidr(existing_cidr));

        // Fill the Store to the ceiling with networks distinct from the
        // snapshot's set.
        for n in 0..(Store::MAX_ACTIVE_CIDRS - 1) {
            let a = 0x0a64_0000u32.wrapping_add(n as u32);
            let net = IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::from(a)), 32)
                .expect("valid v4 prefix");
            assert!(store.insert_active_cidr(net), "prefill {n} refused");
        }
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            Store::MAX_ACTIVE_CIDRS
        );
        let baseline_cidrs = store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed);
        let baseline_stats = store.get_stats();

        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            // Existing IP (with DIFFERENT data) plus one fresh IP.
            blocked_ips: vec![
                IpBlockSnapshot {
                    ip: existing_ip,
                    reason: "snapshot".into(),
                    since_ns: 5,
                    expires_at_ns: None,
                },
                IpBlockSnapshot {
                    ip: "203.0.113.77".parse().unwrap(),
                    reason: "manual".into(),
                    since_ns: 5,
                    expires_at_ns: None,
                },
            ],
            // AlreadyActive CIDR + one NEW CIDR that must be refused.
            active_cidrs: vec![
                CidrSnapshot {
                    network: existing_cidr,
                    expires_at_ns: None,
                },
                CidrSnapshot {
                    network: IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 91, 0, 0)), 24)
                        .unwrap(),
                    expires_at_ns: None,
                },
            ],
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        let err = match restore_from_snapshot(&store, &snap) {
            Ok(_) => panic!("restore must fail at the defensive CIDR branch"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("MAX_ACTIVE_CIDRS"), "{err}");

        // Pre-existing IP record intact (NOT replaced, NOT removed).
        match store.get(&existing_ip) {
            Some(Value::IpRecord(rec)) => {
                assert_eq!(rec.request_count, 7, "pre-existing record clobbered");
                assert_eq!(rec.bytes_in, 33);
                assert!(matches!(rec.block_state, StorageBlockState::Clean));
            }
            other => panic!("pre-existing record missing after failed restore: {other:?}"),
        }
        // Fresh IP rolled back (it was owned by the failed restore).
        assert!(
            store
                .get(&"203.0.113.77".parse::<IpAddr>().unwrap())
                .is_none()
        );
        // Existing CIDR preserved; new CIDR gone; count back to baseline.
        assert!(
            store.active_cidrs.contains_key(&existing_cidr),
            "AlreadyActive CIDR was removed by rollback"
        );
        assert!(!store.active_cidrs.contains_key(
            &IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 91, 0, 0)), 24).unwrap()
        ));
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            baseline_cidrs
        );
        // Replaced IP is restored EXACTLY: same value AND same absolute expiry.
        let (_, restored_expiry) = store.capture_live_entry(&existing_ip).unwrap();
        assert_eq!(
            restored_expiry, baseline_expiry,
            "TTL expiry must be restored exactly"
        );
        // Full accounting equal to baseline.
        let after_stats = store.get_stats();
        assert_eq!(after_stats.ips_tracked, baseline_stats.ips_tracked);
        assert_eq!(after_stats.blocked, baseline_stats.blocked);
        assert_eq!(after_stats.ram_bytes, baseline_stats.ram_bytes);
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            baseline_cidrs
        );
    }

    /// A-001 (reopen): several new CIDRs inserted before admission fails —
    /// ONLY those owned entries are rolled back; nothing pre-existing moves.
    #[test]
    fn partial_cidr_restore_rolls_back_only_owned_entries() {
        let store = Store::new(64);
        store.set_ram_limit_mb_for_testing(64);
        // Leave exactly one free slot.
        for n in 0..(Store::MAX_ACTIVE_CIDRS - 1) {
            let a = 0x0ac8_0000_u32.wrapping_add(n as u32);
            let net = IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::from(a)), 32).unwrap();
            assert!(store.insert_active_cidr(net));
        }
        let baseline = store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed);
        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: vec![],
            active_cidrs: (0..3u32)
                .map(|i| CidrSnapshot {
                    network: IpNetwork::new(
                        IpAddr::V4(std::net::Ipv4Addr::new(10, 92, i as u8, 0)),
                        24,
                    )
                    .unwrap(),
                    expires_at_ns: None,
                })
                .collect(),
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        assert!(restore_from_snapshot(&store, &snap).is_err());
        // Only the first (Reserved) network was inserted, then rolled back.
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            baseline
        );
        for i in 0..3u8 {
            let net =
                IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 92, i, 0)), 24).unwrap();
            assert!(!store.active_cidrs.contains_key(&net));
        }
    }

    /// A-001-R1: a rollback that cannot reinsert a replaced record must be
    /// reported as a distinct fatal error carrying BOTH failures, not folded
    /// into an ordinary restore rejection. Uses the test seam to fail
    /// insert_entry_exact once during rollback.
    #[test]
    fn rollback_reinsert_failure_is_reported_as_fatal() {
        let store = Store::new(16);
        store.set_ram_limit_mb_for_testing(64);
        let existing_ip: IpAddr = "198.51.100.201".parse().unwrap();
        let mut rec = blocked_record(existing_ip, "manual", 1);
        rec.request_count = 7;
        store
            .insert(existing_ip, Value::IpRecord(rec), None, 64 * 1024 * 1024)
            .unwrap();
        let existing_cidr =
            IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 96, 0, 0)), 24).unwrap();
        assert!(store.insert_active_cidr(existing_cidr));
        for n in 0..(Store::MAX_ACTIVE_CIDRS - 1) {
            let a = 0x0af0_0000_u32.wrapping_add(n as u32);
            let net = IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::from(a)), 32).unwrap();
            assert!(store.insert_active_cidr(net));
        }
        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: vec![IpBlockSnapshot {
                ip: existing_ip,
                reason: "manual".into(),
                since_ns: 9,
                expires_at_ns: None,
            }],
            active_cidrs: vec![
                CidrSnapshot {
                    network: existing_cidr,
                    expires_at_ns: None,
                },
                CidrSnapshot {
                    network: IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 97, 0, 0)), 24)
                        .unwrap(),
                    expires_at_ns: None,
                },
            ],
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        super::FAIL_ROLLBACK_REINSERT.store(true, std::sync::atomic::Ordering::Relaxed);
        let err = match restore_from_snapshot(&store, &snap) {
            Ok(_) => panic!("rollback failure must surface"),
            Err(e) => e,
        };
        match err {
            RsError::SnapshotRollbackFailed { original, rollback } => {
                assert!(
                    original.contains("MAX_ACTIVE_CIDRS"),
                    "original restore failure preserved: {original}"
                );
                assert!(
                    rollback.contains("injected rollback reinsertion failure"),
                    "rollback failure preserved: {rollback}"
                );
            }
            other => panic!("expected SnapshotRollbackFailed, got {other:?}"),
        }
        // The failure was real: the replaced record is gone, which is why
        // this must be fatal and never treated as a clean rejection.
        assert!(store.get(&existing_ip).is_none());
    }

    /// A-001-R1: ordinary snapshot rejections still propagate unchanged (not
    /// wrapped as fatal rollback failures).
    #[test]
    fn ordinary_restore_rejection_is_not_a_rollback_failure() {
        let store = Store::new(8);
        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: vec![],
            active_cidrs: (0..=(Store::MAX_ACTIVE_CIDRS as u32))
                .map(|i| CidrSnapshot {
                    network: IpNetwork::new(
                        IpAddr::V4(std::net::Ipv4Addr::from(
                            0x0b00_0000u32.wrapping_add(i << 8),
                        )),
                        24,
                    )
                    .unwrap(),
                    expires_at_ns: None,
                })
                .collect(),
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        match restore_from_snapshot(&store, &snap) {
            Err(RsError::SnapshotRollbackFailed { .. }) => {
                panic!("early validation rejection must not be fatal")
            }
            Err(other) => assert!(other.to_string().contains("MAX_ACTIVE_CIDRS"), "{other}"),
            Ok(_) => panic!("oversized snapshot accepted"),
        }
    }

    /// A-001 (reopen): mid-IP-insertion failure rolls back ONLY the entries
    /// this restore created; baseline accounting is restored exactly.
    #[test]
    fn mid_ip_insertion_failure_restores_exact_baseline() {
        // Probe the per-entry RAM growth with the same record shape the
        // restore path uses.
        let probe = Store::new(8);
        probe.set_ram_limit_mb_for_testing(1);
        let probe_ip: IpAddr = "203.0.113.1".parse().unwrap();
        probe
            .insert(
                probe_ip,
                Value::IpRecord(blocked_record(probe_ip, "manual", 1)),
                None,
                1024 * 1024,
            )
            .expect("probe insert");
        let entry_size = probe.get_stats().ram_bytes;
        assert!(entry_size > 0);

        // Main store: leave room for exactly ONE more snapshot entry.
        let store = Store::new(8);
        store.set_ram_limit_mb_for_testing(1);
        let room = 1024 * 1024usize;
        // One pre-existing record that the snapshot REPLACES (same entry
        // size, so the replacement itself costs zero net RAM).
        let replaced_ip: IpAddr = "203.0.115.9".parse().unwrap();
        let mut base_rec = blocked_record(replaced_ip, "manual", 1);
        base_rec.request_count = 7;
        base_rec.bytes_in = 33;
        store
            .insert(
                replaced_ip,
                Value::IpRecord(base_rec),
                Some(60),
                1024 * 1024,
            )
            .expect("baseline record");
        let (_, baseline_expiry) = store.capture_live_entry(&replaced_ip).unwrap();
        // Leave room for exactly ONE more fresh snapshot entry.
        let prefill = room / entry_size - 2;
        for n in 0..prefill {
            // Distinct keys: vary the third octet across /8 blocks.
            let ip: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(
                198,
                51,
                (n / 254) as u8,
                (n % 254 + 1) as u8,
            ));
            store
                .insert(
                    ip,
                    Value::IpRecord(blocked_record(ip, "manual", 1)),
                    None,
                    1024 * 1024,
                )
                .expect("prefill");
        }
        let baseline = store.get_stats();
        let baseline_cidrs = store
            .active_cidrs_len
            .load(std::sync::atomic::Ordering::Relaxed);

        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: vec![
                IpBlockSnapshot {
                    ip: replaced_ip,
                    reason: "manual".into(),
                    since_ns: 9,
                    expires_at_ns: None,
                },
                IpBlockSnapshot {
                    ip: "203.0.114.1".parse().unwrap(),
                    reason: "manual".into(),
                    since_ns: 5,
                    expires_at_ns: None,
                },
                IpBlockSnapshot {
                    ip: "203.0.114.2".parse().unwrap(),
                    reason: "manual".into(),
                    since_ns: 5,
                    expires_at_ns: None,
                },
            ],
            active_cidrs: vec![],
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        let err = match restore_from_snapshot(&store, &snap) {
            Ok(_) => panic!("second IP insert must fail at the RAM ceiling"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("CapacityExceeded") || err.to_string().contains("capacity"),
            "{err}"
        );

        // Fresh IP that fit before the failure is rolled back; the failing
        // one was never inserted; the REPLACED pre-existing record is put
        // back exactly (value + absolute expiry), and accounting is
        // byte-identical to the baseline.
        assert!(store.get(&"203.0.114.1".parse().unwrap()).is_none());
        assert!(store.get(&"203.0.114.2".parse().unwrap()).is_none());
        match store.get(&replaced_ip) {
            Some(Value::IpRecord(rec)) => {
                assert_eq!(rec.request_count, 7, "replaced record clobbered");
                assert_eq!(rec.bytes_in, 33);
            }
            other => panic!("replaced baseline record missing: {other:?}"),
        }
        let (_, restored_expiry) = store.capture_live_entry(&replaced_ip).unwrap();
        assert_eq!(
            restored_expiry, baseline_expiry,
            "TTL expiry must be restored exactly"
        );
        let after = store.get_stats();
        assert_eq!(after.ips_tracked, baseline.ips_tracked);
        assert_eq!(after.blocked, baseline.blocked);
        assert_eq!(after.ram_bytes, baseline.ram_bytes);
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            baseline_cidrs
        );
    }

    /// A-001 (reopen): duplicate snapshot keys are handled deterministically —
    /// first occurrence wins; a later failure rolls back each key exactly once.
    #[test]
    fn duplicate_snapshot_keys_restore_and_roll_back_deterministically() {
        let store = Store::new(8);
        store.set_ram_limit_mb_for_testing(64);
        let live_ip: IpAddr = "198.51.100.250".parse().unwrap();
        let cidr_a = IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 93, 0, 0)), 24).unwrap();
        // Success path: duplicates collapse to one record and one CIDR.
        let snap = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: vec![
                IpBlockSnapshot {
                    ip: live_ip,
                    reason: "manual".into(),
                    since_ns: 5,
                    expires_at_ns: None,
                },
                IpBlockSnapshot {
                    ip: live_ip,
                    reason: "scan".into(),
                    since_ns: 6,
                    expires_at_ns: None,
                },
            ],
            active_cidrs: vec![
                CidrSnapshot {
                    network: cidr_a,
                    expires_at_ns: None,
                },
                CidrSnapshot {
                    network: cidr_a,
                    expires_at_ns: None,
                },
            ],
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        let restored = restore_from_snapshot(&store, &snap).expect("duplicate snapshot restores");
        assert_eq!(restored.snapshot_blocked_ips, vec![live_ip]);
        assert_eq!(restored.cidr_states.len(), 1);
        assert_eq!(store.get_stats().ips_tracked, 1);
        assert_eq!(
            store
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );

        // Rollback path with duplicates: fill to the ceiling leaving one slot,
        // snapshot repeats an existing CIDR and repeats a new CIDR whose second
        // occurrence is refused.
        let store2 = Store::new(8);
        store2.set_ram_limit_mb_for_testing(64);
        let existing_cidr =
            IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 94, 0, 0)), 24).unwrap();
        assert!(store2.insert_active_cidr(existing_cidr));
        for n in 0..(Store::MAX_ACTIVE_CIDRS - 1) {
            let a = 0x0ae0_0000_u32.wrapping_add(n as u32);
            let net = IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::from(a)), 32).unwrap();
            assert!(store2.insert_active_cidr(net));
        }
        let baseline = store2.get_stats();
        let new_cidr =
            IpNetwork::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 95, 0, 0)), 24).unwrap();
        let snap2 = CheckpointSnapshot {
            lsn: 1,
            ts_ns: 1,
            blocked_ips: vec![
                IpBlockSnapshot {
                    ip: "203.0.116.1".parse().unwrap(),
                    reason: "manual".into(),
                    since_ns: 5,
                    expires_at_ns: None,
                },
                IpBlockSnapshot {
                    ip: "203.0.116.1".parse().unwrap(),
                    reason: "scan".into(),
                    since_ns: 6,
                    expires_at_ns: None,
                },
            ],
            active_cidrs: vec![
                CidrSnapshot {
                    network: existing_cidr,
                    expires_at_ns: None,
                },
                CidrSnapshot {
                    network: new_cidr,
                    expires_at_ns: None,
                },
                CidrSnapshot {
                    network: new_cidr,
                    expires_at_ns: None,
                },
            ],
            #[cfg(feature = "mesh")]
            mesh_state: None,
        };
        assert!(restore_from_snapshot(&store2, &snap2).is_err());
        assert!(
            store2.active_cidrs.contains_key(&existing_cidr),
            "pre-existing CIDR removed"
        );
        assert!(
            !store2.active_cidrs.contains_key(&new_cidr),
            "new CIDR survived rollback"
        );
        assert!(
            store2.get(&"203.0.116.1".parse().unwrap()).is_none(),
            "fresh IP survived rollback"
        );
        let after = store2.get_stats();
        assert_eq!(after.ips_tracked, baseline.ips_tracked);
        assert_eq!(after.blocked, baseline.blocked);
        assert_eq!(after.ram_bytes, baseline.ram_bytes);
        assert_eq!(
            store2
                .active_cidrs_len
                .load(std::sync::atomic::Ordering::Relaxed),
            Store::MAX_ACTIVE_CIDRS
        );
    }
}
