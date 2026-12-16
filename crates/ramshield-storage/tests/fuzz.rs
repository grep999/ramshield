//! WAL fuzz harness — random bytes in, must never panic.
//! Run: `cargo test -p ramshield-storage --test fuzz`
use proptest::prelude::*;
use ramshield_storage::wal::{Wal, WalEntry};
use ramshield_types::Durability;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Any byte slice fed to WAL segment must produce Ok or Err — never panic.
    #[test]
    fn wal_segment_never_panics(data in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let dir = std::env::temp_dir().join(format!(
            "ramshield-wal-fuzz-{}", std::process::id()
        ));
        std::fs::create_dir(&dir).ok();
        // T1: parser only discovers segment-<idx>.rwl (ramwal::segment::seg_path);
        // the old wal-*.log name was silently ignored, so the fuzz observed an
        // empty dir and never exercised the decoder.
        let seg = dir.join(format!("segment-{:020}.rwl", 1u64));
        std::fs::write(&seg, &data).expect("fuzz segment write must succeed");
        let d: &str = dir.to_str().unwrap();
        // F-45: the file-existence assert was vacuous (the test wrote the
        // file itself). The real oracle: the opened WAL must reference the
        // written segment — `open` either recovers its records or reports
        // the entry, but it must never silently ignore the directory.
        // Panic-catching above covers UB; this covers discovery.
        let opened = Wal::open(d, false, Durability::None, 4096, 0);
        let recovered_lsn = opened
            .as_ref()
            .map(ramshield_storage::wal::Wal::durable_lsn)
            .unwrap_or(0);
        // A parseable record in `data` must move the recovery cursor; a
        // wholly-unparseable blob legitimately recovers nothing. Either way
        // `open` must not have deleted or ignored the file.
        assert!(seg.exists(), "open must not delete the segment file");
        assert!(
            opened.is_err() || recovered_lsn > 0 || data.len() < 24,
            "a segment with a parseable header+record must recover a nonzero cursor (got lsn={recovered_lsn}, len={})",
            data.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Crafted-record oracle — the random-bytes proptest above almost never
/// builds a parseable record, so its recovery assert was nearly vacuous
/// (chat batch 10). Here: one valid record + a torn tail must recover the
/// exact valid prefix and nothing more.
#[test]
fn crafted_record_torn_tail_recovers_exact_prefix() {
    let dir = std::env::temp_dir().join(format!("ramshield-wal-crafted-{}", std::process::id()));
    std::fs::create_dir(&dir).ok();
    let seg = dir.join(format!("segment-{:020}.rwl", 1u64));

    let entry = WalEntry::BlockIp {
        ip: "10.1.2.3".into(),
        reason: "crafted".into(),
        ttl_secs: Some(60),
        ts_ns: 1,
    };
    let payload = serde_json::to_vec(&entry).expect("serialize");
    let mut hdr = [0u8; ramwal::record::HEADER_SIZE];
    ramwal::record::RecordHeader::new(ramwal::Lsn::new(1), &payload, 0).encode(&mut hdr);
    let mut bytes = hdr.to_vec();
    bytes.extend_from_slice(&payload);
    // Torn tail: first 10 bytes of a second record header — recovery must
    // stop exactly after record 1 and repair the partial header away.
    let mut h2 = [0u8; ramwal::record::HEADER_SIZE];
    ramwal::record::RecordHeader::new(ramwal::Lsn::new(2), b"xy", 0).encode(&mut h2);
    bytes.extend_from_slice(&h2[..10]);
    std::fs::write(&seg, &bytes).expect("write");

    let d = dir.to_str().unwrap();
    let wal = Wal::open(d, false, Durability::None, 4096, 0)
        .expect("torn tail must be repairable, not fatal");
    assert_eq!(
        wal.durable_lsn(),
        1,
        "recovery cursor must stop at the last valid record"
    );
    drop(wal);
    let entries = Wal::replay_dir(d).expect("replay");
    assert_eq!(
        entries.len(),
        1,
        "exactly the valid prefix survives, torn tail discarded"
    );
    match &entries[0] {
        WalEntry::BlockIp { ip, .. } => assert_eq!(ip, "10.1.2.3"),
        other => panic!("unexpected replay entry: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
