use std::sync::Arc;
use std::thread;

use ramshield_storage::wal::{Wal, WalEntry};
use ramshield_types::Durability;

#[test]
fn wal_concurrent_appends() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();

    // Fsync durability — exercises the Arc<File> snapshot path (ee1788e).
    // None would skip the concurrency-sensitive code entirely.
    let wal = Arc::new(Wal::open(dir, false, Durability::Fsync, 64 * 1024 * 1024, 0).unwrap());

    const THREADS: usize = 4;
    const APPENDS: usize = 500;

    // Pin the allocator, not just that appends returned: collect every LSN
    // and require the exact contiguous set 1..=2000. A duplicate-LSN
    // allocator passes the old `lsn >= 1` assert.
    let lsns: Arc<std::sync::Mutex<Vec<u64>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut handles = Vec::with_capacity(THREADS);
    for t in 0..THREADS {
        let wal = Arc::clone(&wal);
        let lsns = Arc::clone(&lsns);
        handles.push(thread::spawn(move || {
            for i in 0..APPENDS {
                let lsn = wal
                    .append(&WalEntry::BlockIp {
                        ip: format!("10.{}.{}.{}", t, i / 256, i % 256),
                        reason: "concurrency_test".into(),
                        ttl_secs: Some(60),
                        ts_ns: (t * APPENDS + i) as u64,
                    })
                    .unwrap_or_else(|e| panic!("thread {t} append {i} failed: {e}"));
                lsns.lock().unwrap().push(lsn);
            }
        }));
    }

    for (i, h) in handles.into_iter().enumerate() {
        h.join()
            .unwrap_or_else(|e| panic!("thread {i} panicked: {e:?}"));
    }

    let total = THREADS * APPENDS;
    let mut got_lsns = lsns.lock().unwrap().clone();
    got_lsns.sort_unstable();
    let want_lsns: Vec<u64> = (1..=total as u64).collect();
    assert_eq!(
        got_lsns, want_lsns,
        "each append must get a unique, contiguous LSN — duplicates or gaps lose WAL entries"
    );
    drop(wal);

    let entries = Wal::replay_dir(dir).unwrap();
    assert_eq!(
        entries.len(),
        total,
        "expected {total} entries after concurrent append, got {}",
        entries.len()
    );
    // Every thread's IP must survive replay — a thread whose writes were
    // dropped still leaves the count at 2000 if another thread double-wrote.
    let mut replayed_ips: Vec<String> = entries
        .iter()
        .map(|e| match e {
            WalEntry::BlockIp { ip, .. } => ip.clone(),
            other => panic!("unexpected replay entry: {other:?}"),
        })
        .collect();
    replayed_ips.sort_unstable();
    let mut want_ips: Vec<String> = (0..THREADS)
        .flat_map(|t| (0..APPENDS).map(move |i| format!("10.{t}.{}.{}", i / 256, i % 256)))
        .collect();
    want_ips.sort_unstable();
    assert_eq!(
        replayed_ips, want_ips,
        "all per-thread IPs must survive replay"
    );
}
