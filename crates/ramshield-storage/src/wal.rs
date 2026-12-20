//! RamShield WAL adapter over RAMWAL.
//!
//! RamShield owns the semantic record (`WalEntry`) and the snapshot; RAMWAL
//! owns durability, recovery, segment layout and retention. This module is a
//! thin bridge: encode/decode + error mapping + checkpoint protocol. It must
//! NOT contain a second segment writer, CRC, fsync, rotation, recovery
//! scanner, retention algorithm, LSN allocator or MANIFEST implementation.

use ramshield_types::{Durability, IpNetwork, Result, RsError};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

use ramwal::{
    Compression, Config, Durability as RamWalDurability, Error as RamWalError, Lsn, Wal as RamWal,
};

/// Semantic action carried by a replicated CRDT mutation.
/// Kept in storage so WAL records preserve origin identity without making the
/// storage crate depend on the mesh crate.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum MeshMutationAction {
    Block,
    Unblock,
}

/// One decoded mesh event, whatever record shape carried it.
#[derive(Debug, Clone)]
pub struct MeshMutationEvent {
    pub schema_version: u16,
    pub origin_node_id: u32,
    pub origin_incarnation: String,
    pub origin_counter: u64,
    pub ip: String,
    pub action: MeshMutationAction,
    pub created_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub tier: u8,
    /// F-023: the node that performed an Unblock removal.
    pub removed_by: u32,
    /// F-023: detached origin attestation (None for legacy/local records).
    pub signature: Option<String>,
}

/// Origin dot carried by a mesh WAL record.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct MeshDot {
    pub node_id: u32,
    pub incarnation: String,
    pub counter: u64,
    /// F-023: the node that performed an Unblock removal (0/null in legacy
    /// records, which are handled by the explicit legacy path).
    #[serde(default)]
    pub removed_by: u32,
    /// F-023: detached removal attestation, carried so replay can re-export
    /// verifiable tombstones. None in legacy records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum WalEntry {
    BlockIp {
        ip: String,
        reason: String,
        ttl_secs: Option<u64>,
        ts_ns: u64,
    },
    UnblockIp {
        ip: String,
        ts_ns: u64,
    },
    BlockCidr {
        cidr: IpNetwork,
        reason: String,
        ttl_secs: Option<u64>,
        ts_ns: u64,
    },
    UnblockCidr {
        cidr: IpNetwork,
        ts_ns: u64,
    },
    Insert {
        key: String,
        value_json: String,
        ttl_secs: Option<u64>,
        ts_ns: u64,
    },
    Delete {
        key: String,
        ts_ns: u64,
    },
    /// Versioned source-of-truth event for a CRDT mutation. The origin dot survives forwarding and replay; local WAL LSN is only a local cursor.
    MeshMutation {
        schema_version: u16,
        origin_node_id: u32,
        origin_incarnation: String,
        origin_counter: u64,
        ip: String,
        action: MeshMutationAction,
        created_at_ms: u64,
        expires_at_ms: Option<u64>,
        tier: u8,
        /// F-023: the node that performed an Unblock removal (0 = legacy).
        #[serde(default)]
        removed_by: u32,
        /// F-023: detached origin attestation; verification policy is enforced by the mesh layer.
        #[serde(default)]
        signature: Option<String>,
        ts_ns: u64,
    },
    /// One atomic record for a multi-dot unblock. A per-dot record made a
    /// multi-dot unblock N independent commits, so a mid-loop failure left a
    /// durable partial unblock the caller was told failed (F-02).
    MeshUnblockBatch {
        schema_version: u16,
        ip: String,
        dots: Vec<MeshDot>,
        ts_ns: u64,
    },
    Checkpoint {
        snapshot_path: String,
        ts_ns: u64,
    },
}

pub struct CheckpointBoundary {
    /// The LSN this boundary represents (entries <= this are in the snapshot).
    pub lsn: u64,
}

impl CheckpointBoundary {
    pub fn boundary_lsn(&self) -> u64 {
        self.lsn
    }
}

/// RAMWAL adapter — interior-mutable via `Mutex<Option<Arc<RamWal>>>`.
/// The guard is poisoned on rotation failure; `reopen()` replaces it.
pub struct Wal {
    guard: Guard,
}

struct Guard {
    inner: Mutex<Option<Arc<RamWal>>>,
    cfg: Config,
}

impl Guard {
    fn new(cfg: Config) -> Result<Self> {
        let inner = Some(Arc::new(RamWal::open(cfg.clone()).map_err(map_error)?));
        Ok(Self {
            inner: Mutex::new(inner),
            cfg,
        })
    }
}

fn map_durability(durability: Durability) -> RamWalDurability {
    match durability {
        Durability::None => RamWalDurability::Buffered,
        Durability::Flush => RamWalDurability::Explicit,
        Durability::Fsync => RamWalDurability::SyncEach,
        Durability::GroupCommit => RamWalDurability::GroupCommit,
    }
}

fn map_error(error: RamWalError) -> RsError {
    match error {
        RamWalError::Io(e) => RsError::Io(e),
        RamWalError::Poisoned => RsError::Io(std::io::Error::other("WAL poisoned")),
        RamWalError::DiskFull => RsError::Io(std::io::Error::other("disk full")),
        RamWalError::Closed => RsError::Io(std::io::Error::other("WAL closed")),
        RamWalError::InvalidConfiguration(msg) => RsError::Io(std::io::Error::other(msg)),
        RamWalError::RecoveryBudgetExceeded { records, bytes } => {
            RsError::Io(std::io::Error::other(format!(
                "WAL recovery memory budget exceeded: {records} records, {bytes} budgeted bytes"
            )))
        }
        RamWalError::LsnExhausted => RsError::Io(std::io::Error::other("LSN sequence exhausted")),
        RamWalError::Corruption {
            segment: _,
            offset,
            reason: _,
        } => RsError::CorruptWal { offset },
        RamWalError::Tail { segment, state } => RsError::Io(std::io::Error::other(format!(
            "WAL tail state in segment {segment}: {state:?}"
        ))),
        RamWalError::Manifest(msg) => {
            RsError::Io(std::io::Error::other(format!("manifest: {msg}")))
        }
        RamWalError::CheckpointRequired {
            requested,
            checkpoint,
        } => RsError::Io(std::io::Error::other(format!(
            "checkpoint required: requested={requested:?} checkpoint={checkpoint:?}"
        ))),
        RamWalError::CheckpointNotDurable { requested, durable } => {
            RsError::Io(std::io::Error::other(format!(
                "checkpoint not durable: requested={requested:?} durable={durable:?}"
            )))
        }
        RamWalError::CheckpointRegression { current, requested } => {
            RsError::Io(std::io::Error::other(format!(
                "checkpoint regression: current={current:?} requested={requested:?}"
            )))
        }
    }
}

impl Wal {
    pub fn open(
        dir: &str,
        compress: bool,
        durability: Durability,
        seg_bytes: u64,
        retention_max: u64,
    ) -> Result<Self> {
        let mut cfg = Config::new(dir);
        cfg.durability = map_durability(durability);
        cfg.compression = if compress {
            Compression::Lz4
        } else {
            Compression::None
        };
        cfg.seg_max_bytes = seg_bytes;
        cfg.retention_max_bytes = retention_max;
        Ok(Self {
            guard: Guard::new(cfg)?,
        })
    }

    /// Drop the poisoned handle and re-open on the same directory. Records
    /// already on disk survive: RAMWAL's recovery scanner re-reads all
    /// segments on open; the LSN counter resumes from disk state. Callers
    /// must clear the rotation-failure cause first (e.g. remove a stray
    /// directory blocking `create`).
    ///
    /// F-022: the old handle is dropped BEFORE recovery, so its BufWriter
    /// can never flush stale bytes after the new writer has selected its
    /// starting LSN.
    pub fn reopen(&self) -> Result<()> {
        let mut guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        drop(guard.take());
        let new_inner = Arc::new(RamWal::open(self.guard.cfg.clone()).map_err(map_error)?);
        *guard = Some(new_inner);
        Ok(())
    }

    /// Test seam (F-INT-08): make the next `append` fail with injected ENOSPC
    /// and poison the writer. Compiled only for storage unit tests or the
    /// opt-in `test-support` feature (never in the production default API).
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_diskfull_for_testing(&self) {
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(inner) = guard.as_ref() {
            inner.fail_next_diskfull();
        }
    }

    /// True if the underlying handle is poisoned (rotation failure etc.).
    pub fn is_poisoned(&self) -> bool {
        self.guard
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_none_or(|w| w.is_poisoned())
    }

    /// Append a record. Returns its LSN (1-based).
    pub fn append(&self, entry: &WalEntry) -> Result<u64> {
        let payload = encode_entry(entry)?;
        // RAMWAL enforces its own record cap and rejects larger payloads;
        // map that error into RamShield's typed result.
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(inner) => inner
                .append(&payload)
                .map(|lsn| lsn.get())
                .map_err(|e| match e {
                    RamWalError::InvalidConfiguration(msg) if msg.contains("exceeds max") => {
                        RsError::Io(std::io::Error::other(msg))
                    }
                    other => map_error(other),
                }),
            None => Err(RsError::Io(std::io::Error::other("WAL poisoned"))),
        }
    }

    /// Flush userspace buffers (no fsync).
    pub fn flush(&self) -> Result<()> {
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(inner) => inner.flush().map_err(map_error),
            None => Err(RsError::Io(std::io::Error::other("WAL poisoned"))),
        }
    }

    /// Flush + fsync the active segment. On Ok, all prior appends are durable.
    pub fn sync(&self) -> Result<()> {
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(inner) => inner.sync().map_err(map_error),
            None => Err(RsError::Io(std::io::Error::other("WAL poisoned"))),
        }
    }

    /// Whether an `append` is already durable when it returns.
    ///
    /// `SyncEach` fsyncs inside `append`, so a caller that needs the record
    /// to be durable must NOT issue an extra `sync()` afterwards — that would
    /// be a second, redundant fsync on the hot enforcement path. The other
    /// modes batch or defer the fsync, so an explicit `sync()` is what makes
    /// the record durable.
    pub fn append_is_durable(&self) -> bool {
        matches!(
            self.guard.cfg.durability,
            ramwal::config::Durability::SyncEach
        )
    }

    /// Highest LSN confirmed durable (0 = none yet).
    pub fn durable_lsn(&self) -> u64 {
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(inner) => inner.durable_lsn().get(),
            None => 0,
        }
    }

    /// Report an un-repaired torn tail to the operator.
    ///
    /// The read paths are read-only by design: a live reader must not truncate
    /// a segment the writer is still appending to. The consequence is that a
    /// torn tail on the newest segment is *reported* rather than repaired, and
    /// the reader silently sees the valid prefix until the next boot repairs
    /// it. Without a log line that gap is invisible, so surface it.
    fn log_unrepaired_tail(dir: &str, report: &ramwal::recovery::RecoveryReport) {
        if report.truncated_bytes > 0 {
            tracing::warn!(
                dir,
                truncated_bytes = report.truncated_bytes,
                tail = ?report.tail,
                "live WAL read saw an un-repaired torn tail; it is not truncated \
                 until the next boot-time recovery"
            );
        }
    }

    /// Full replay of every segment in the directory this WAL was opened on.
    ///
    /// Read-only. The repairing recovery already ran when this WAL was opened
    /// (`RamWal::open` -> `recover`), so rescanning here must not mutate the
    /// directory underneath the live writer.
    pub fn replay(&self) -> Result<Vec<WalEntry>> {
        let dir = self.guard.cfg.dir.clone();
        let report = ramwal::recovery::verify_dir(&dir).map_err(map_error)?;
        Self::log_unrepaired_tail(&dir, &report);
        decode_all(&report)
    }

    /// Full replay of every segment in an arbitrary directory (independent
    /// of any open handle).
    ///
    /// This entry point REPAIRS: it truncates a torn tail and quarantines an
    /// unusable segment. Use it only for a directory that is not being written
    /// to — a boot-time recovery, not a live read. Live reads must use the
    /// `&self` methods, which are read-only.
    pub fn replay_dir(dir: &str) -> Result<Vec<WalEntry>> {
        let report = ramwal::recovery::recover_dir(dir).map_err(map_error)?;
        decode_all(&report)
    }

    /// Replay entries with LSN > min_lsn. The directory is rescanned so
    /// records appended after the WAL handle was opened are visible.
    pub fn replay_from(&self, min_lsn: u64) -> Result<Vec<WalEntry>> {
        if min_lsn == 0 {
            return self.replay();
        }
        let dir = self.guard.cfg.dir.clone();
        // Read-only: this WAL is open and may be being appended to right now.
        // See `replay` for why the repair must not run here.
        let report = ramwal::recovery::verify_dir(&dir).map_err(map_error)?;
        Self::log_unrepaired_tail(&dir, &report);
        decode_records(report.records.iter().filter(|r| r.lsn.get() > min_lsn))
    }

    /// Replay one bounded page after an exclusive LSN. The continuation is
    /// the final local LSN in the returned records, including non-mesh records,
    /// so callers can advance without confusing local positions across nodes.
    pub fn replay_with_lsn_page(
        &self,
        min_lsn_exclusive: u64,
        limit: usize,
    ) -> Result<(Vec<(u64, WalEntry)>, bool)> {
        if limit == 0 {
            return Err(RsError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "WAL replay page limit must be non-zero",
            )));
        }
        let dir = self.guard.cfg.dir.clone();
        // Read-only, bounded: decode at most `limit` records past the cursor
        // and stop, instead of materializing the whole WAL per page (F-004).
        let (records, has_more) =
            ramwal::recovery::page(&dir, min_lsn_exclusive, limit).map_err(map_error)?;
        let entries = records
            .into_iter()
            .map(|record| {
                serde_json::from_slice::<WalEntry>(&record.payload)
                    .map(|entry| (record.lsn.get(), entry))
                    .map_err(|error| RsError::Serde(error.to_string()))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((entries, has_more))
    }

    /// Replay records after an exclusive LSN, preserving each record's durable
    /// position for replication cursors. The returned LSN belongs to this WAL
    /// only; it must never be compared with another node's LSN.
    ///
    /// This rescans the directory so appends made after this handle was opened
    /// are visible. Callers must establish a checkpoint/bootstrap path when
    /// requested history has been removed by retention.
    pub fn replay_with_lsn_from(&self, min_lsn_exclusive: u64) -> Result<Vec<(u64, WalEntry)>> {
        let dir = self.guard.cfg.dir.clone();
        // Read-only: this WAL is open and may be being appended to right now.
        let report = ramwal::recovery::verify_dir(&dir).map_err(map_error)?;
        Self::log_unrepaired_tail(&dir, &report);
        report
            .records
            .iter()
            .filter(|record| record.lsn.get() > min_lsn_exclusive)
            .map(|record| {
                serde_json::from_slice::<WalEntry>(&record.payload)
                    .map(|entry| (record.lsn.get(), entry))
                    .map_err(|error| RsError::Serde(error.to_string()))
            })
            .collect()
    }

    /// Begin a checkpoint by reading the current WAL boundary. The caller is
    /// responsible for taking the application snapshot and then publishing
    /// this LSN with `finish_checkpoint`.
    pub fn begin_checkpoint(&self) -> CheckpointBoundary {
        let lsn = {
            let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|i| i.current_lsn().get()).unwrap_or(0)
        };
        CheckpointBoundary { lsn }
    }

    /// Complete a checkpoint. The caller must have durably written the
    /// application snapshot through `boundary_lsn` first. RAMWAL owns the
    /// manifest; RamShield owns the snapshot path and contents.
    pub fn finish_checkpoint(&self, boundary_lsn: u64) -> Result<u64> {
        let lsn = Lsn::new(boundary_lsn);
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(inner) => {
                // RAMWAL checkpoints require the boundary LSN to be durable.
                // RamShield's default Flush mode is not an fsync barrier, so
                // checkpoint completion must establish durability here rather
                // than relying on every caller to remember an extra sync().
                inner.sync().map_err(map_error)?;
                inner.checkpoint(lsn).map_err(map_error)?;
                // Retention happens only after the checkpoint manifest is
                // durable. A retention failure must be observable but must not
                // turn an already-durable checkpoint into a failed checkpoint.
                if let Err(err) = inner.truncate_before(lsn) {
                    tracing::warn!(
                        error = %err,
                        checkpoint_lsn = boundary_lsn,
                        "WAL retention failed after checkpoint commit"
                    );
                }
                Ok(boundary_lsn)
            }
            None => Err(RsError::Io(std::io::Error::other("WAL poisoned"))),
        }
    }

    /// Checkpoint LSN recorded by RAMWAL (0 = none).
    pub fn ckpt_lsn(&self) -> u64 {
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(inner) => inner.ckpt_lsn().get(),
            None => 0,
        }
    }

    /// Snapshot boundary LSN — replay starts after this. 0 = no checkpoint.
    /// RAMWAL has a single manifest LSN; RamShield treats it as both.
    pub fn snapshot_lsn(&self) -> u64 {
        self.ckpt_lsn()
    }

    /// Oldest LSN still on disk, or None when no segments exist.
    /// Used by the hard-WAL pruned-history check.
    pub fn oldest_lsn(&self) -> Option<u64> {
        let guard = self.guard.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .and_then(|i| i.recovery_report().first_lsn.map(|l| l.get()))
    }
}

fn encode_entry(entry: &WalEntry) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(entry).map_err(|e| RsError::Serde(e.to_string()))?;
    Ok(raw)
}

fn decode_all(report: &ramwal::recovery::RecoveryReport) -> Result<Vec<WalEntry>> {
    decode_records(report.records.iter())
}

fn decode_records<'a>(
    iter: impl Iterator<Item = &'a ramwal::recovery::RecoveredRecord>,
) -> Result<Vec<WalEntry>> {
    iter.map(|r| {
        serde_json::from_slice::<WalEntry>(&r.payload).map_err(|e| RsError::Serde(e.to_string()))
    })
    .collect()
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn wal_roundtrip_block_ip() {
        let dir = format!(
            "/tmp/rs_test_rt_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let _ = std::fs::remove_dir_all(&dir);

        let wal = Wal::open(&dir, false, Durability::None, 64 * 1024 * 1024, 0)
            .expect("operation failed");
        wal.append(&WalEntry::BlockIp {
            ip: "10.0.0.1".into(),
            reason: "ddos".into(),
            ttl_secs: Some(3600),
            ts_ns: 1,
        })
        .expect("operation failed");
        drop(wal);

        let entries = Wal::replay_dir(&dir).expect("operation failed");
        assert_eq!(entries.len(), 1, "one record must survive round-trip");
        assert!(matches!(entries[0], WalEntry::BlockIp { .. }));

        // Verify append returns monotonically increasing LSNs.
        let wal2 = Wal::open(&dir, false, Durability::None, 64 * 1024 * 1024, 0)
            .expect("operation failed");
        let lsn1 = wal2
            .append(&WalEntry::UnblockIp {
                ip: "10.0.0.1".into(),
                ts_ns: 2,
            })
            .expect("operation failed");
        let lsn2 = wal2
            .append(&WalEntry::BlockCidr {
                cidr: "192.168.0.0/24".parse().expect("operation failed"),
                reason: "scan".into(),
                ttl_secs: None,
                ts_ns: 3,
            })
            .expect("operation failed");
        assert!(lsn2 > lsn1);
        drop(wal2);

        let entries = Wal::replay_dir(&dir).expect("operation failed");
        assert_eq!(entries.len(), 3, "original + reopened appends");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_recovery_keeps_exact_synced_prefix_after_power_loss() {
        let dir = tempfile::tempdir().expect("operation failed");
        let wal = Wal::open(
            dir.path().to_str().expect("operation failed"),
            false,
            Durability::Flush,
            64 * 1024 * 1024,
            0,
        )
        .expect("operation failed");

        for i in 1..=2u64 {
            wal.append(&WalEntry::BlockIp {
                ip: format!("10.0.0.{i}"),
                reason: "durable-prefix".into(),
                ttl_secs: None,
                ts_ns: i,
            })
            .expect("operation failed");
        }
        wal.sync().expect("operation failed");

        let segment = std::fs::read_dir(dir.path())
            .expect("operation failed")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("segment-") && name.ends_with(".rwl"))
            })
            .expect("WAL active segment must exist");
        let synced_len = std::fs::metadata(&segment).expect("operation failed").len();

        // This append is deliberately not synced. Truncating the segment to
        // the previously synced byte length models loss of the volatile tail
        // after power loss, independent of the host page cache.
        wal.append(&WalEntry::BlockIp {
            ip: "10.0.0.3".into(),
            reason: "unsynced-tail".into(),
            ttl_secs: None,
            ts_ns: 3,
        })
        .expect("operation failed");
        // Dropping a buffered writer may flush its userspace buffer. That
        // is deliberately not treated as durability: the simulated crash
        // below removes every byte beyond the last explicit sync boundary.
        drop(wal);

        let segment_file = std::fs::OpenOptions::new()
            .write(true)
            .open(&segment)
            .expect("operation failed");
        segment_file.set_len(synced_len).expect("operation failed");
        segment_file.sync_all().expect("operation failed");

        let recovered = Wal::open(
            dir.path().to_str().expect("operation failed"),
            false,
            Durability::Flush,
            64 * 1024 * 1024,
            0,
        )
        .expect("operation failed");
        let entries = recovered.replay_from(0).expect("operation failed");
        let blocks: Vec<_> = entries
            .iter()
            .filter_map(|entry| match entry {
                WalEntry::BlockIp { ip, reason, .. } => Some((ip.as_str(), reason.as_str())),
                _ => None,
            })
            .collect();

        assert_eq!(
            blocks,
            vec![
                ("10.0.0.1", "durable-prefix"),
                ("10.0.0.2", "durable-prefix"),
            ],
            "recovery must retain the synced prefix and exclude the unsynced tail"
        );
        drop(recovered);
    }

    #[test]
    fn wal_replay_from_min_lsn_sees_records_appended_after_open() {
        let dir = format!(
            "/tmp/rs_test_rfl_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let _ = std::fs::remove_dir_all(&dir);

        let wal = Wal::open(&dir, false, Durability::None, 64 * 1024 * 1024, 0)
            .expect("operation failed");
        for i in 1..=2u64 {
            wal.append(&WalEntry::BlockIp {
                ip: format!("10.0.0.{i}"),
                reason: "test".into(),
                ttl_secs: None,
                ts_ns: i,
            })
            .expect("operation failed");
        }
        wal.sync().expect("operation failed");

        let first = wal.replay_from(0).expect("operation failed");
        assert_eq!(first.len(), 2, "current WAL contents must be visible");

        for i in 3..=4u64 {
            wal.append(&WalEntry::BlockIp {
                ip: format!("10.0.0.{i}"),
                reason: "test".into(),
                ttl_secs: None,
                ts_ns: i,
            })
            .expect("operation failed");
        }
        wal.sync().expect("operation failed");

        let tail = wal.replay_from(2).expect("operation failed");
        assert_eq!(
            tail.len(),
            2,
            "records appended after open must be replayed"
        );
        assert!(matches!(&tail[0], WalEntry::BlockIp { ip, .. } if ip == "10.0.0.3"));
        assert!(matches!(&tail[1], WalEntry::BlockIp { ip, .. } if ip == "10.0.0.4"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mesh_mutation_wal_entry_roundtrips_origin_and_expiry() {
        let entry = WalEntry::MeshMutation {
            schema_version: 1,
            origin_node_id: 17,
            origin_incarnation: "9dff7b8e-9a2d-4bb3-8b9e-fd37b4d9d6a1".into(),
            origin_counter: 42,
            ip: "192.0.2.17".into(),
            action: MeshMutationAction::Block,
            created_at_ms: 1_800_000_000_000,
            expires_at_ms: Some(1_800_000_060_000),
            tier: 3,
            removed_by: 0,
            signature: None,
            ts_ns: 1_800_000_000_000_000_000,
        };
        let encoded = serde_json::to_vec(&entry).unwrap();
        let decoded: WalEntry = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, entry);
    }

    #[test]
    fn wal_replay_with_lsn_preserves_replication_positions() {
        let dir = tempfile::tempdir().unwrap();
        let wal = Wal::open(
            dir.path().to_str().unwrap(),
            false,
            Durability::Fsync,
            64 * 1024 * 1024,
            0,
        )
        .unwrap();

        let first = wal
            .append(&WalEntry::BlockIp {
                ip: "192.0.2.1".into(),
                reason: "replication-test".into(),
                ttl_secs: None,
                ts_ns: 1,
            })
            .unwrap();
        let second = wal
            .append(&WalEntry::UnblockIp {
                ip: "192.0.2.1".into(),
                ts_ns: 2,
            })
            .unwrap();
        wal.sync().unwrap();

        let all = wal.replay_with_lsn_from(0).unwrap();
        assert_eq!(
            all.iter().map(|(lsn, _)| *lsn).collect::<Vec<_>>(),
            vec![first, second]
        );
        let tail = wal.replay_with_lsn_from(first).unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].0, second);
        assert!(matches!(tail[0].1, WalEntry::UnblockIp { .. }));

        let (page, has_more) = wal.replay_with_lsn_page(0, 1).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].0, first);
        assert!(has_more);
        let (page, has_more) = wal.replay_with_lsn_page(first, 1).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].0, second);
        assert!(!has_more);
    }

    #[test]
    fn wal_checkpoint_flow() {
        let dir = format!(
            "/tmp/rs_test_ckpt_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let _ = std::fs::remove_dir_all(&dir);

        let wal = Wal::open(&dir, false, Durability::Flush, 64 * 1024 * 1024, 0)
            .expect("operation failed");
        // Write pre-checkpoint records.
        for i in 1..=3u64 {
            wal.append(&WalEntry::BlockIp {
                ip: format!("10.0.0.{i}"),
                reason: "pre".into(),
                ttl_secs: None,
                ts_ns: i,
            })
            .expect("operation failed");
        }
        // finish_checkpoint establishes the WAL durability barrier itself.
        let boundary = wal.begin_checkpoint();
        // Simulate snapshot write (caller's job).
        let snap_path = std::path::PathBuf::from(&dir)
            .join(format!("snapshot.{:020}.ckpt", boundary.lsn))
            .to_string_lossy()
            .to_string();
        let snap_content = serde_json::json!({ "lsn": boundary.lsn });
        let tmp = format!("{snap_path}.tmp");
        {
            let mut f = std::fs::File::create(&tmp).expect("operation failed");
            use std::io::Write;
            f.write_all(&serde_json::to_vec(&snap_content).expect("operation failed"))
                .expect("operation failed");
            f.sync_all().expect("operation failed");
        }
        std::fs::rename(&tmp, &snap_path).expect("operation failed");
        std::fs::File::open(&dir)
            .expect("operation failed")
            .sync_all()
            .expect("operation failed");

        // Complete checkpoint at RAMWAL.
        let ckpt_lsn = wal
            .finish_checkpoint(boundary.lsn)
            .expect("operation failed");
        assert!(ckpt_lsn > 0);

        // Verify manifest exists.
        let manifest = std::path::PathBuf::from(&dir).join("MANIFEST");
        assert!(manifest.exists(), "MANIFEST should exist after checkpoint");
        let content = std::fs::read_to_string(&manifest).expect("operation failed");
        assert!(content.contains("lsn="));

        // Reopen: RAMWAL recovers up to checkpoint.
        let wal2 = Wal::open(&dir, false, Durability::Fsync, 64 * 1024 * 1024, 0)
            .expect("operation failed");
        assert!(
            wal2.snapshot_lsn() > 0 || wal2.ckpt_lsn() > 0,
            "checkpoint should persist across reopen"
        );

        // Post-checkpoint records.
        for i in 4..=5u64 {
            wal2.append(&WalEntry::BlockIp {
                ip: format!("10.0.0.{i}"),
                reason: "post".into(),
                ttl_secs: None,
                ts_ns: i,
            })
            .expect("operation failed");
        }
        drop(wal2);

        // Full replay should get all 5 + possibly checkpoint marker.
        let all = Wal::replay_dir(&dir).expect("operation failed");
        // At least the 5 BlockIp records must be present.
        let block_ips = all
            .iter()
            .filter(|e| matches!(e, WalEntry::BlockIp { .. }))
            .count();
        assert_eq!(block_ips, 5, "all 5 block records must survive full replay");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_entry_roundtrip_all_variants() {
        let net = IpNetwork::new("10.0.0.0".parse().expect("operation failed"), 8)
            .expect("operation failed");
        let variants: Vec<WalEntry> = vec![
            WalEntry::BlockIp {
                ip: "1.2.3.4".into(),
                reason: "attack".into(),
                ttl_secs: Some(100),
                ts_ns: 1,
            },
            WalEntry::UnblockIp {
                ip: "1.2.3.4".into(),
                ts_ns: 2,
            },
            WalEntry::BlockCidr {
                cidr: net,
                reason: "subnet".into(),
                ttl_secs: None,
                ts_ns: 3,
            },
            WalEntry::UnblockCidr {
                cidr: net,
                ts_ns: 4,
            },
            WalEntry::Insert {
                key: "k".into(),
                value_json: "{}".into(),
                ttl_secs: Some(60),
                ts_ns: 5,
            },
            WalEntry::Delete {
                key: "k".into(),
                ts_ns: 6,
            },
        ];
        let _ = net;
        for entry in &variants {
            let encoded = encode_entry(entry).expect("operation failed");
            let decoded = serde_json::from_slice::<WalEntry>(&encoded).expect("operation failed");
            assert_eq!(entry, &decoded, "round-trip failed for {:?}", entry);
        }
    }

    /// P1: a live WAL read must NOT repair (truncate) the segment it reads.
    ///
    /// `replay_from` / `replay_with_lsn_from` / `replay_with_lsn_page` are
    /// called on a WAL that is OPEN and being appended to (the mesh sync path
    /// pages WAL history while the enforcement actor is still writing). They
    /// must therefore be read-only.
    ///
    /// The repair path truncates the active segment to the last valid record
    /// boundary and fsyncs that truncation — while a writer holds an open file
    /// descriptor with its own file offset. The writer's next append then lands
    /// past the truncation point, leaving a hole in the log and a gap in the
    /// LSN sequence, which the next recovery rejects.
    ///
    /// This test pins the read-only contract: the segment must be byte-for-byte
    /// unchanged after a live read.
    #[test]
    fn live_replay_does_not_mutate_the_segment() {
        let dir = tempfile::tempdir().expect("operation failed");
        let dir_path = dir.path().to_str().expect("operation failed");

        let wal = Wal::open(dir_path, false, Durability::Fsync, 64 * 1024 * 1024, 0)
            .expect("operation failed");
        wal.append(&WalEntry::BlockIp {
            ip: "10.0.0.1".into(),
            reason: "live".into(),
            ttl_secs: None,
            ts_ns: 1,
        })
        .expect("operation failed");

        let segment = std::fs::read_dir(dir.path())
            .expect("operation failed")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("segment-") && name.ends_with(".rwl"))
            })
            .expect("WAL active segment must exist");

        // Simulate a torn write at the tail: a partial record header with no
        // payload behind it. A recovery scan must REPORT this, not repair it
        // underneath the live writer.
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&segment)
                .expect("operation failed");
            f.write_all(&[0xABu8; 10]).expect("operation failed");
            f.sync_all().expect("operation failed");
        }
        let len_before = std::fs::metadata(&segment).expect("operation failed").len();

        // A live read of a live WAL.
        let entries = wal.replay_from(0).expect("operation failed");
        assert_eq!(
            entries.len(),
            1,
            "the committed record must still be visible"
        );

        let len_after = std::fs::metadata(&segment).expect("operation failed").len();
        assert_eq!(
            len_after, len_before,
            "a live replay must not truncate or otherwise mutate the active segment"
        );
    }

    /// F-022: buffered records in the old writer must be flushed before the
    /// replacement recovers its LSN boundary. Reopening with the old handle
    /// still alive produced duplicate LSNs when that handle's BufWriter
    /// flushed after recovery.
    #[test]
    fn reopen_flushes_old_buffered_writer_before_recovery() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wal = Wal::open(
            dir.path().to_str().expect("path"),
            false,
            Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .expect("open");
        for i in 1..=2u64 {
            wal.append(&WalEntry::BlockIp {
                ip: format!("10.9.0.{i}"),
                reason: "buffered".into(),
                ttl_secs: None,
                ts_ns: i,
            })
            .expect("append");
        }
        // No sync: both records are still in the old BufWriter.
        wal.reopen().expect("reopen");
        let third = wal
            .append(&WalEntry::BlockIp {
                ip: "10.9.0.3".into(),
                reason: "post-reopen".into(),
                ttl_secs: None,
                ts_ns: 3,
            })
            .expect("append after reopen");
        assert_eq!(
            third, 3,
            "recovered LSN boundary must include both buffered records"
        );
        drop(wal);

        let entries = Wal::replay_dir(dir.path().to_str().expect("path")).expect("replay");
        let ips: Vec<_> = entries
            .iter()
            .filter_map(|e| match e {
                WalEntry::BlockIp { ip, .. } => Some(ip.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ips, vec!["10.9.0.1", "10.9.0.2", "10.9.0.3"]);
        let positions = Wal::open(
            dir.path().to_str().expect("path"),
            false,
            Durability::None,
            64 * 1024 * 1024,
            0,
        )
        .expect("reopen")
        .replay_with_lsn_from(0)
        .expect("replay with lsn");
        let lsns: Vec<_> = positions.iter().map(|(lsn, _)| *lsn).collect();
        assert_eq!(lsns, vec![1, 2, 3], "LSNs must stay strictly increasing");
    }
}
