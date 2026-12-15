//! WAL fuzz harness — random bytes in, must never panic.
//! Run: `cargo test -p ramshield-storage --test fuzz`
use proptest::prelude::*;
use ramshield_storage::wal::Wal;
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
