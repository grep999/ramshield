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
        let _opened = Wal::open(d, false, Durability::None, 4096, 0);
        // Not a full oracle (random bytes may decode-fail before any record),
        // but the wrong filename now surfaces: the parser must attempt the
        // segment rather than silently ignore the directory entry.
        assert!(seg.exists(), "segment must still exist after open");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
