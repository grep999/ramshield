/// Recovery state machine — authoritative scanner.
use std::io::{ErrorKind, Read, Seek};
use std::path::PathBuf;

use crate::error::{Corruption, Error, TailState};
use crate::lsn::{Lsn, Position};
use crate::record::{HEADER_SIZE, MAX_RECORD_SIZE, RecordHeader, decode_payload, verify_crc};
use crate::segment::{QUARANTINE_DIR, fsync_dir, list_segs, open_segment_read, open_segment_write};

/// Per-segment metadata produced by the scan.
///
/// Deliberately crate-private: retention needs it, consumers do not.
pub(crate) struct SegmentReport {
    pub segment: u64,
    pub last_lsn: Option<Lsn>,
}

/// Maximum records a recovery scan materializes.
///
/// The writer may retain up to `retention_max_bytes` (default 512 MiB); at the
/// 24-byte minimum record that is ~22.4 M records, so the old 10 k ceiling made
/// a valid WAL unrecoverable on restart. This bound now matches what the writer
/// is permitted to produce; memory is bounded by retention, not by this count.
const MAX_RECOVERY_RECORDS: usize = 25_000_000;

/// F-005: aggregate recovery MEMORY budget for one scan — payload bytes PLUS
/// the per-record struct/index overhead accounted at admission. The count
/// ceiling alone let `retention_max_bytes = 0` (unlimited) retain unbounded
/// memory; this caps it so a restart either completes or fails closed.
/// ponytail: linear estimate (size_of::<RecoveredRecord>() per entry + payload
/// capacity), not allocator-exact, not streaming; stream records to the
/// consumer if recovery memory ever becomes the real constraint.
const MAX_RECOVERY_MEMORY_BYTES: usize = 1024 * 1024 * 1024;

/// F-005: what one retained record is charged against the budget: the struct
/// itself (LSN + Vec header) plus the payload allocation.
fn record_budget_cost(payload_len: usize) -> Option<usize> {
    std::mem::size_of::<RecoveredRecord>().checked_add(payload_len)
}

/// Outcome of a full recovery scan — what happened, not where to write.
pub struct RecoveryReport {
    pub first_lsn: Option<Lsn>,
    pub last_lsn: Option<Lsn>,
    pub records: Vec<RecoveredRecord>,
    pub segments: usize,

    /// Valid byte offset within the final active segment. This is the
    /// offset a new record may be appended at, not a grand total.
    pub append_offset: u64,

    pub tail: TailState,
    pub repaired: bool,
    pub truncated_bytes: u64,

    pub(crate) segment_reports: Vec<SegmentReport>,
}

/// Recovery result plus the authoritative append boundary.
///
/// The writer is only permitted to append at this position.
pub struct Recovery {
    pub report: RecoveryReport,

    /// Exact physical location at which a new record may be appended.
    pub(crate) append_position: Position,
}

/// One recovered record with decoded payload.
pub struct RecoveredRecord {
    pub lsn: Lsn,
    pub payload: Vec<u8>,
}

/// Scan a single segment. Returns (last_valid_offset, needs_truncate, tail_state).
///
/// Reports only; whether an incomplete tail is legal is decided by the
/// directory-level scanner, not here.
pub(crate) fn scan_segment<R: Read + Seek>(
    file: &mut R,
    segment_id: u64,
    prev_lsn: &mut Option<Lsn>,
    out: &mut Vec<RecoveredRecord>,
    decoded_bytes: &mut usize,
) -> Result<(u64, bool, TailState), Error> {
    let mut payload_buf = vec![0u8; MAX_RECORD_SIZE as usize];
    let mut last_valid: u64 = 0;
    let mut tail = TailState::Clean;
    let mut needs_truncate = false;

    loop {
        let mut peek = [0u8; 1];
        let n = loop {
            match file.read(&mut peek) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::from_io(e)),
                Ok(n) => break n,
            }
        };
        if n == 0 {
            break;
        }

        let mut hdr_buf = [0u8; HEADER_SIZE];
        hdr_buf[0] = peek[0];
        // Only EOF is evidence of an incomplete final write. Recovery may
        // mutate the filesystem only on that evidence — an arbitrary I/O
        // failure is not proof that the record never reached the disk.
        match file.read_exact(&mut hdr_buf[1..]) {
            Ok(()) => {}

            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                tail = TailState::PartialHeader { offset: last_valid };
                needs_truncate = true;
                break;
            }

            Err(e) => return Err(Error::from_io(e)),
        }

        let hdr = match RecordHeader::decode(&hdr_buf) {
            Some(Ok(h)) => h,
            Some(Err(c)) => {
                return Err(Error::Corruption {
                    segment: segment_id,
                    offset: last_valid,
                    reason: c,
                });
            }
            None => {
                tail = TailState::PartialHeader { offset: last_valid };
                needs_truncate = true;
                break;
            }
        };

        let plen = hdr.payload_len as usize;

        let mut available = 0usize;
        while available < plen {
            let n = match file.read(&mut payload_buf[available..plen]) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::from_io(e)),
                Ok(n) => n,
            };

            if n == 0 {
                break;
            }

            available += n;
        }

        if available != plen {
            tail = TailState::PartialPayload {
                offset: last_valid,
                expected: hdr.payload_len,
                available: available as u32,
            };
            needs_truncate = true;
            break;
        }

        let payload = &payload_buf[..plen];

        // A complete record whose checksum fails is corruption. There is no
        // position-based exception: completeness is not in doubt here.
        if let Err(c) = verify_crc(&hdr, payload) {
            return Err(Error::Corruption {
                segment: segment_id,
                offset: last_valid,
                reason: c,
            });
        }

        // F-007: monotonicity alone accepted a hole (1 then 3). Appends take
        // one LSN per record under the writer lock and a failed write poisons
        // the log, so a retained history may only be missing a PREFIX
        // (retention), never a middle record. `first_lsn` distinguishes the
        // two: the first retained record may be > 1, every later one must be
        // exactly prev + 1.
        if let Some(prev) = *prev_lsn {
            let next_lsn = prev.get().checked_add(1);
            if let Some(nls) = next_lsn {
                if hdr.lsn.get() != nls {
                    return Err(Error::Corruption {
                        segment: segment_id,
                        offset: last_valid,
                        reason: Corruption::LsnViolation {
                            previous: prev,
                            current: hdr.lsn,
                        },
                    });
                }
            } else {
                // Overflow: prev was max value, so this is a wrap-around
                return Err(Error::Corruption {
                    segment: segment_id,
                    offset: last_valid,
                    reason: Corruption::LsnViolation {
                        previous: prev,
                        current: hdr.lsn,
                    },
                });
            }
        }
        *prev_lsn = Some(hdr.lsn);

        let decoded =
            decode_payload(payload, hdr.flags, MAX_RECORD_SIZE as usize).map_err(|reason| {
                Error::Corruption {
                    segment: segment_id,
                    offset: last_valid,
                    reason: Corruption::PayloadDecode {
                        offset: last_valid,
                        lsn: hdr.lsn,
                        reason,
                    },
                }
            })?;

        last_valid = file.stream_position().map_err(Error::from_io)?;
        // F-004: the record ceiling was checked only after a whole segment
        // had been appended, so one large segment could allocate far past
        // MAX_RECOVERY_RECORDS before anything ran. Check per record.
        if out.len() >= MAX_RECOVERY_RECORDS {
            return Err(Error::Manifest(format!(
                "WAL recovery exceeds {MAX_RECOVERY_RECORDS} records — failing closed to avoid silent truncation"
            )));
        }
        // F-005 (review): account the RecoveredRecord struct overhead as
        // well as the payload bytes, before the payload is retained.
        let new_total = record_budget_cost(decoded.len())
            .and_then(|cost| decoded_bytes.checked_add(cost))
            .ok_or(Error::RecoveryBudgetExceeded {
                records: out.len(),
                bytes: *decoded_bytes,
            })?;
        if new_total > MAX_RECOVERY_MEMORY_BYTES {
            return Err(Error::RecoveryBudgetExceeded {
                records: out.len(),
                bytes: new_total,
            });
        }
        *decoded_bytes = new_total;
        out.push(RecoveredRecord {
            lsn: hdr.lsn,
            payload: decoded,
        });
    }

    Ok((last_valid, needs_truncate, tail))
}

/// Read at most `limit` records with `lsn > after_lsn` from one segment,
/// stopping as soon as the page is full. Returns `(records, last_lsn, stopped)`.
///
/// `stopped` is true when the page filled before the segment ended, so the
/// caller knows a continuation exists without scanning the rest of the WAL.
/// The LSN>after_lsn filter is applied before the limit, so a page never
/// returns records at or below the caller's cursor. Read-only: no repair.
pub(crate) fn page_segment<R: Read + Seek>(
    file: &mut R,
    segment_id: u64,
    after_lsn: Lsn,
    limit: usize,
) -> Result<(Vec<RecoveredRecord>, Option<Lsn>, bool), Error> {
    let mut payload_buf = vec![0u8; MAX_RECORD_SIZE as usize];
    let mut out: Vec<RecoveredRecord> = Vec::new();
    let mut last_lsn: Option<Lsn> = None;

    loop {
        if out.len() >= limit {
            return Ok((out, last_lsn, true));
        }
        let mut peek = [0u8; 1];
        let n = loop {
            match file.read(&mut peek) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::from_io(e)),
                Ok(n) => break n,
            }
        };
        if n == 0 {
            return Ok((out, last_lsn, false));
        }

        let mut hdr_buf = [0u8; HEADER_SIZE];
        hdr_buf[0] = peek[0];
        match file.read_exact(&mut hdr_buf[1..]) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                return Ok((out, last_lsn, false));
            }
            Err(e) => return Err(Error::from_io(e)),
        }
        let hdr = match RecordHeader::decode(&hdr_buf) {
            Some(Ok(h)) => h,
            Some(Err(c)) => {
                return Err(Error::Corruption {
                    segment: segment_id,
                    offset: 0,
                    reason: c,
                });
            }
            None => return Ok((out, last_lsn, false)),
        };

        let plen = hdr.payload_len as usize;
        let mut available = 0usize;
        while available < plen {
            let n = match file.read(&mut payload_buf[available..plen]) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::from_io(e)),
                Ok(n) => n,
            };
            if n == 0 {
                break;
            }
            available += n;
        }
        if available != plen {
            return Ok((out, last_lsn, false));
        }

        let payload = &payload_buf[..plen];
        if let Err(c) = verify_crc(&hdr, payload) {
            return Err(Error::Corruption {
                segment: segment_id,
                offset: 0,
                reason: c,
            });
        }

        // Skip records at or below the cursor without counting them.
        if hdr.lsn.get() > after_lsn.get() {
            let decoded =
                decode_payload(payload, hdr.flags, MAX_RECORD_SIZE as usize).map_err(|reason| {
                    Error::Corruption {
                        segment: segment_id,
                        offset: 0,
                        reason: Corruption::PayloadDecode {
                            offset: 0,
                            lsn: hdr.lsn,
                            reason,
                        },
                    }
                })?;
            out.push(RecoveredRecord {
                lsn: hdr.lsn,
                payload: decoded,
            });
            last_lsn = Some(hdr.lsn);
        }
    }
}

/// Bounded page replay: decode at most `limit` records with `lsn > after_lsn`
/// across the retained segments, stopping as soon as the page is full.
///
/// Returns `(records, has_more)`. `has_more` is true when a record past the
/// page exists, so the caller can advance the cursor without a full scan
/// (F-004). Read-only: no repair, no whole-WAL materialization.
pub fn page(
    dir: &str,
    after_lsn: u64,
    limit: usize,
) -> Result<(Vec<RecoveredRecord>, bool), Error> {
    let segs = list_segs(dir).map_err(Error::from_io)?;
    let after = Lsn::from(after_lsn);
    let mut out: Vec<RecoveredRecord> = Vec::new();
    for (i, seg) in segs.iter().enumerate() {
        let is_last = i + 1 == segs.len();
        let segment_id = seg
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(crate::segment::parse_seg_idx)
            .unwrap_or(0);
        let mut reader = open_segment_read(seg).map_err(Error::from_io)?;
        let (records, _last, stopped) = page_segment(&mut reader, segment_id, after, limit + 1)?;
        // A full probe (limit+1) means a record past the page exists.
        let filled = records.len() > limit;
        let remaining = limit.saturating_sub(out.len());
        out.extend(records.into_iter().take(remaining));
        if filled || stopped {
            return Ok((out, true));
        }
        if out.len() >= limit {
            // Page filled exactly at a segment boundary: more exists only if
            // another segment follows.
            return Ok((out, !is_last));
        }
    }
    Ok((out, false))
}

/// Full recovery: scan all segments, verify integrity, repair final tail.
///
/// Returns a `Recovery` that also carries the authoritative append boundary,
/// so the writer never guesses its starting position.
pub fn recover(dir: &str) -> Result<Recovery, Error> {
    let report = recover_dir(dir)?;
    let segment = report.segment_reports.last().map_or(1, |s| s.segment);
    let offset = report.append_offset;
    Ok(Recovery {
        report,
        append_position: Position::new(segment, offset),
    })
}

/// Scan-and-repair recovery: the mutating entry point.
pub fn recover_dir(dir: &str) -> Result<RecoveryReport, Error> {
    scan_dir(dir, true)
}

/// Verify-only: identical scan, but never mutates. Truncation and
/// quarantine are reported, not applied.
pub fn verify_dir(dir: &str) -> Result<RecoveryReport, Error> {
    scan_dir(dir, false)
}

pub fn scan_dir(dir: &str, repair: bool) -> Result<RecoveryReport, Error> {
    let segs = list_segs(dir).map_err(Error::from_io)?;
    let mut all_records: Vec<RecoveredRecord> = Vec::new();
    // F-005: aggregate decoded-payload bytes across every segment.
    let mut decoded_bytes: usize = 0;
    let mut prev_lsn: Option<Lsn> = None;
    let mut append_offset: u64 = 0;
    let mut repaired = false;
    let mut final_tail = TailState::Clean;
    let mut truncated_bytes: u64 = 0;
    let mut segment_reports: Vec<SegmentReport> = Vec::new();

    let mut prev_seg_idx: Option<u64> = None;
    for (i, seg) in segs.iter().enumerate() {
        let is_newest = i == segs.len() - 1;
        let segment_id = seg
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(crate::segment::parse_seg_idx)
            .unwrap_or(0);
        // F-007: a missing MIDDLE segment leaves a monotonic-but-gapped
        // history the record check alone cannot see. Only the oldest
        // retained index may be > 1 (prefix retention).
        if let Some(prev_idx) = prev_seg_idx
            && segment_id != prev_idx + 1
        {
            return Err(Error::Corruption {
                segment: segment_id,
                offset: 0,
                reason: Corruption::SegmentGap {
                    previous: prev_idx,
                    current: segment_id,
                },
            });
        }
        prev_seg_idx = Some(segment_id);
        let orig_len = std::fs::metadata(seg).map_err(Error::from_io)?.len();
        let before = all_records.len();
        let mut reader = open_segment_read(seg).map_err(Error::from_io)?;
        let (seg_valid, needs_truncate, tail) = scan_segment(
            &mut reader,
            segment_id,
            &mut prev_lsn,
            &mut all_records,
            &mut decoded_bytes,
        )?;
        drop(reader);

        // Only the final segment may end in an incomplete record. A historical
        // segment with a torn tail means damage, and must not be skipped.
        if needs_truncate && !is_newest {
            return Err(Error::Corruption {
                segment: segment_id,
                offset: seg_valid,
                reason: Corruption::NonFinalSegmentTail { offset: seg_valid },
            });
        }

        if needs_truncate {
            if repair {
                if seg_valid > 0 {
                    repair_segment_tail(seg, seg_valid)?;
                } else {
                    let q = PathBuf::from(dir).join(QUARANTINE_DIR);
                    std::fs::create_dir_all(&q).map_err(Error::from_io)?;
                    let dest = q.join(seg.file_name().unwrap_or_default());
                    std::fs::rename(seg, &dest).map_err(Error::from_io)?;
                    fsync_dir(dir)?;
                }
            }
            truncated_bytes += orig_len.saturating_sub(seg_valid);
            repaired = repair;
            append_offset = seg_valid;
            final_tail = tail;
        } else if is_newest {
            append_offset = seg_valid;
            final_tail = tail;
        }

        let slice = &all_records[before..];
        segment_reports.push(SegmentReport {
            segment: segment_id,
            last_lsn: slice.last().map(|r| r.lsn),
        });

        // Cap records to bound memory during WAL recovery. Fail closed if
        // the WAL contains more records than we can safely reconstruct.
        if all_records.len() > MAX_RECOVERY_RECORDS {
            return Err(Error::Manifest(format!(
                "WAL recovery exceeds {} records ({}) — failing closed to avoid silent truncation",
                MAX_RECOVERY_RECORDS,
                all_records.len()
            )));
        }
    }

    Ok(RecoveryReport {
        first_lsn: all_records.first().map(|r| r.lsn),
        last_lsn: prev_lsn,
        records: all_records,
        segments: segs.len(),
        append_offset,
        tail: final_tail,
        repaired,
        truncated_bytes,
        segment_reports,
    })
}

/// Truncate a segment's torn tail back to `valid_bytes` and sync.
/// This is the repair action: it makes the on-disk tail exactly match
/// the verified prefix so a subsequent scan reads Clean.
pub fn repair_segment_tail(path: &PathBuf, valid_bytes: u64) -> Result<(), Error> {
    let f = open_segment_write(path).map_err(Error::from_io)?;
    f.set_len(valid_bytes).map_err(Error::from_io)?;
    f.sync_all().map_err(Error::from_io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{HEADER_SIZE, RecordHeader, encode_payload};
    use crate::testkit::FailingReader;
    use std::io::{Cursor, Read, Seek, SeekFrom, Write};

    struct InterruptOnceReader {
        inner: Cursor<Vec<u8>>,
        interrupt_at: u64,
        interrupted: bool,
    }

    impl Read for InterruptOnceReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.interrupted && self.inner.position() == self.interrupt_at {
                self.interrupted = true;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            self.inner.read(buf)
        }
    }

    impl Seek for InterruptOnceReader {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    fn tmp_path(tag: &str) -> PathBuf {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("ramwal-unit-{tag}-{ns}"))
    }

    /// A non-EOF I/O failure while reading a header continuation must surface
    /// as an I/O error, never as a repairable partial header.
    #[test]
    fn io_error_in_header_is_not_a_tail() {
        let path = tmp_path("ioerr");
        {
            let mut f = std::fs::File::create(&path).unwrap();
            let lsn = Lsn::new(1);
            let (stored, flags) = encode_payload(b"first", false, 64);
            let rh = RecordHeader::new(lsn, &stored, flags);
            let mut hdr = [0u8; HEADER_SIZE];
            rh.encode(&mut hdr);
            f.write_all(&hdr).unwrap();
            f.write_all(&stored).unwrap();
            f.write_all(&hdr[..1]).unwrap(); // one byte of the next header
            f.sync_all().unwrap();
        }

        // Allow the first record, then fail while reading the next header.
        let f = std::fs::File::open(&path).unwrap();
        let ok = (HEADER_SIZE + 5) as u64;
        let mut r = FailingReader::new(f, ok, std::io::ErrorKind::PermissionDenied);

        let mut prev = None;
        let mut out = Vec::new();
        let res = scan_segment(&mut r, 1, &mut prev, &mut out, &mut 0);

        assert!(
            matches!(res, Err(Error::Io(_))),
            "I/O failure must not be classified as a torn tail, got {res:?}"
        );
        assert_eq!(out.len(), 1, "the complete first record must still be read");

        // The file was never repaired: scan_segment does not mutate.
        let len_after = std::fs::metadata(&path).unwrap().len();
        assert_eq!(len_after, ok + 1, "scan must not truncate");
        let _ = std::fs::remove_file(&path);
    }

    /// The same truncation, reached through EOF, *is* a repairable tail.
    #[test]
    fn eof_in_header_is_a_tail() {
        let path = tmp_path("eoftail");
        {
            let mut f = std::fs::File::create(&path).unwrap();
            let (stored, flags) = encode_payload(b"first", false, 64);
            let rh = RecordHeader::new(Lsn::new(1), &stored, flags);
            let mut hdr = [0u8; HEADER_SIZE];
            rh.encode(&mut hdr);
            f.write_all(&hdr).unwrap();
            f.write_all(&stored).unwrap();
            f.write_all(&hdr[..1]).unwrap();
            f.sync_all().unwrap();
        }

        let mut f = std::fs::File::open(&path).unwrap();
        let mut prev = None;
        let mut out = Vec::new();
        let (valid, truncate, tail) = scan_segment(&mut f, 1, &mut prev, &mut out, &mut 0).unwrap();

        assert!(truncate, "EOF must be repairable");
        assert_eq!(valid, (HEADER_SIZE + 5) as u64);
        assert!(matches!(tail, TailState::PartialHeader { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn interrupted_reads_are_retried_for_header_and_payload() {
        let (stored, flags) = encode_payload(b"payload", false, 64);
        let rh = RecordHeader::new(Lsn::new(1), &stored, flags);
        let mut hdr = [0u8; HEADER_SIZE];
        rh.encode(&mut hdr);
        let mut bytes = hdr.to_vec();
        bytes.extend_from_slice(&stored);

        for interrupt_at in [0, HEADER_SIZE as u64] {
            let mut reader = InterruptOnceReader {
                inner: Cursor::new(bytes.clone()),
                interrupt_at,
                interrupted: false,
            };
            let mut prev = None;
            let mut out = Vec::new();

            let (valid, truncate, tail) =
                scan_segment(&mut reader, 1, &mut prev, &mut out, &mut 0).unwrap();

            assert_eq!(valid, bytes.len() as u64);
            assert!(!truncate);
            assert!(matches!(tail, TailState::Clean));
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].payload, b"payload");
            assert!(reader.interrupted);
        }
    }

    /// F-005: the aggregate recovery-MEMORY budget (struct overhead + payload)
    /// fails closed BEFORE the
    /// payload is retained. Presetting the running total at the budget makes
    /// the very first record exceed it — the scan must error, not push.
    /// Mutation: drop the budget check and this returns Ok with one record.
    #[test]
    fn aggregate_memory_budget_fails_closed_across_segments() {
        let path = tmp_path("budget");
        {
            let mut f = std::fs::File::create(&path).unwrap();
            let (stored, flags) = encode_payload(b"first", false, 64);
            let rh = RecordHeader::new(Lsn::new(1), &stored, flags);
            let mut hdr = [0u8; HEADER_SIZE];
            rh.encode(&mut hdr);
            f.write_all(&hdr).unwrap();
            f.write_all(&stored).unwrap();
            f.sync_all().unwrap();
        }
        let mut f = std::fs::File::open(&path).unwrap();
        let mut prev = None;
        let mut out = Vec::new();
        // Preset at the budget: the very first record (struct overhead +
        // payload) exceeds it and nothing is retained.
        let mut used = MAX_RECOVERY_MEMORY_BYTES;
        let res = scan_segment(&mut f, 1, &mut prev, &mut out, &mut used);
        assert!(
            matches!(res, Err(Error::RecoveryBudgetExceeded { .. })),
            "aggregate budget overrun must fail closed, got {res:?}"
        );
        assert!(
            out.is_empty(),
            "the over-budget payload must not be retained"
        );

        // F-005 review: the counter accumulates ACROSS segments. Start one
        // record below the budget: segment A fills it exactly, segment B
        // (second scan sharing the counter) must fail closed.
        let mut out = Vec::new();
        let mut prev = None;
        let cost = record_budget_cost(5).expect("record cost");
        let mut used = MAX_RECOVERY_MEMORY_BYTES - cost;
        let mut f = std::fs::File::open(&path).unwrap();
        scan_segment(&mut f, 1, &mut prev, &mut out, &mut used).expect("exactly-fits record");
        assert_eq!(out.len(), 1);
        assert_eq!(used, MAX_RECOVERY_MEMORY_BYTES);
        let mut f = std::fs::File::open(&path).unwrap();
        // Fresh LSN cursor: this fixture reuses the same bytes for "segment 2";
        // only the shared budget counter is under test here.
        prev = None;
        let res = scan_segment(&mut f, 2, &mut prev, &mut out, &mut used);
        assert!(
            matches!(res, Err(Error::RecoveryBudgetExceeded { .. })),
            "budget crossing across segments must fail closed, got {res:?}"
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod gap_tests {
    use super::*;
    use crate::record::{HEADER_SIZE, RecordHeader, encode_payload};
    use std::io::Write;

    fn seg(dir: &str, idx: u64) -> std::path::PathBuf {
        std::path::PathBuf::from(dir).join(format!("segment-{idx:020}.rwl"))
    }

    fn write_rec(f: &mut std::fs::File, lsn: u64, body: &[u8]) {
        let (payload, flags) = encode_payload(body, false, 0);
        let hdr = RecordHeader::new(crate::lsn::Lsn::from(lsn), &payload, flags);
        let mut buf = [0u8; HEADER_SIZE];
        hdr.encode(&mut buf);
        f.write_all(&buf).unwrap();
        f.write_all(&payload).unwrap();
    }

    /// F-007: a monotonic-but-gapped history (1 then 3) was accepted.
    #[test]
    fn gapped_lsn_history_is_rejected() {
        let dir = std::env::temp_dir().join(format!("ramwal-gap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut f = std::fs::File::create(seg(dir.to_str().unwrap(), 1)).unwrap();
        write_rec(&mut f, 1, br#"{"a":1}"#);
        write_rec(&mut f, 3, br#"{"a":3}"#);
        drop(f);
        let err = match recover_dir(dir.to_str().unwrap()) {
            Ok(_) => panic!("expected corruption"),
            Err(e) => e,
        };
        assert!(matches!(err, Error::Corruption { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F-007: a missing middle segment is corruption, not a short history.
    #[test]
    fn missing_middle_segment_is_rejected() {
        let dir = std::env::temp_dir().join(format!("ramwal-seggap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut f1 = std::fs::File::create(seg(dir.to_str().unwrap(), 1)).unwrap();
        write_rec(&mut f1, 1, br#"{"a":1}"#);
        drop(f1);
        let mut f3 = std::fs::File::create(seg(dir.to_str().unwrap(), 3)).unwrap();
        write_rec(&mut f3, 2, br#"{"a":2}"#);
        drop(f3);
        let err = match recover_dir(dir.to_str().unwrap()) {
            Ok(_) => panic!("expected corruption"),
            Err(e) => e,
        };
        assert!(matches!(err, Error::Corruption { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;
    use crate::record::{HEADER_SIZE, RecordHeader, encode_payload};
    use crate::testkit::FailingReader;
    use std::io::{Cursor, Write};

    /// F-004: a bounded page must stop at `limit` records and never read the
    /// rest of the WAL. The reader fails if page_segment reads past the bytes
    /// of the first `limit` records, so an early stop is the only pass.
    #[test]
    fn page_segment_stops_at_limit_without_reading_past() {
        let (stored, flags) = encode_payload(b"payload", false, 64);
        let rec_bytes = (HEADER_SIZE + stored.len()) as u64;
        let mut bytes = Vec::new();
        for lsn in 1..=3u64 {
            let rh = RecordHeader::new(Lsn::new(lsn), &stored, flags);
            let mut hdr = [0u8; HEADER_SIZE];
            rh.encode(&mut hdr);
            bytes.write_all(&hdr).unwrap();
            bytes.write_all(&stored).unwrap();
        }
        // Allow exactly two records' worth of reads, then fail.
        let mut r = FailingReader::new(
            Cursor::new(bytes),
            rec_bytes * 2,
            ErrorKind::PermissionDenied,
        );
        let (recs, last, stopped) = page_segment(&mut r, 1, Lsn::new(0), 2).unwrap();
        assert_eq!(recs.len(), 2, "page returns exactly the limit");
        assert_eq!(last, Some(Lsn::new(2)));
        assert!(stopped, "a full page before segment end means more exists");
    }
}
