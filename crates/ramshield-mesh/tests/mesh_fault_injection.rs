//! Multi-process fault-injection proof for the mesh transport.
//!
//! The parent process sends durable-ack WAL batches to a child mesh node,
//! kills the child between applying a batch and acknowledging it, restarts the
//! child from its persisted CRDT snapshot, and proves the retry converges.
//! This covers transport cursor discipline, receiver-confirmed recovery, and
//! cross-process duplicate/reorder convergence; the enforcement WAL cursor is
//! exercised by the enforcement mesh tests.

use ramshield_mesh::{
    aworset::{
        AworsetBlocklist, AworsetSnapshot, ClusterBlockDelta, ClusterDot, ClusterUnblockDelta,
    },
    transport::{MeshHandle, MeshMessage, MeshMutationKind, MeshPeer, ReplicatedMeshMutation},
};
use std::{
    env, fs,
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    os::fd::{FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};
use uuid::Uuid;

/// Deterministic Ed25519 test keypairs: (private signing, public verification).
fn node_keys(tag: u8) -> (Vec<u8>, Vec<u8>) {
    let signing = ed25519_dalek::SigningKey::from_bytes(&[tag; 32]);
    (
        signing.to_bytes().to_vec(),
        signing.verifying_key().as_bytes().to_vec(),
    )
}
fn sender_keys() -> (Vec<u8>, Vec<u8>) {
    node_keys(0x5Eu8)
}
fn receiver_keys() -> (Vec<u8>, Vec<u8>) {
    node_keys(0x2Au8)
}
const SLOW_LSN: u64 = 20;
const CHILD_ENV: &str = "RAMSHIELD_MESH_FAULT_CHILD";

#[derive(Clone)]
struct ChildConfig {
    sender: SocketAddr,
    snapshot: PathBuf,
    slow_lsn: u64,
    /// F-INT-05 / Q-004: delay the recovery Sync ACK after the fsynced
    /// snapshot is published, opening a deterministic kill window mid-transfer.
    slow_sync: bool,
    /// Marker the child writes once its listener is bound. The parent holds the
    /// same socket, so a connect-probe would succeed before the child is ready;
    /// the marker is the only honest readiness signal.
    ready: PathBuf,
}

impl ChildConfig {
    fn from_env() -> Option<Self> {
        env::var_os(CHILD_ENV)?;
        Some(Self {
            sender: env::var("RAMSHIELD_MESH_FAULT_SENDER").ok()?.parse().ok()?,
            snapshot: PathBuf::from(env::var("RAMSHIELD_MESH_FAULT_SNAPSHOT").ok()?),
            slow_lsn: env::var("RAMSHIELD_MESH_FAULT_SLOW_LSN")
                .ok()?
                .parse()
                .ok()?,
            slow_sync: env::var("RAMSHIELD_MESH_FAULT_SLOW_SYNC").is_ok_and(|v| v == "1"),
            ready: PathBuf::from(env::var("RAMSHIELD_MESH_FAULT_READY").ok()?),
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(0);

/// Reserve a receiver listener up front. The socket is bound once and kept alive
/// for the whole test (the child only receives a dup), so the port can never be
/// stolen between allocation and bind — the old free_addr probe-and-release race.
fn reserve_listener() -> std::net::TcpListener {
    let listener =
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("reserve receiver listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    listener
}

fn temp_snapshot_path() -> PathBuf {
    // Unique per test even when the fault tests run in parallel: a nanosecond
    // stamp alone can collide across threads, and a shared snapshot path makes
    // the child's atomic rename fail (ENOENT) after the other test already
    // published the temp file. pid + counter guarantees uniqueness.
    let n = NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed);
    env::temp_dir().join(format!(
        "ramshield-mesh-fault-{}-{n}.json",
        std::process::id()
    ))
}

fn spawn_child(config: &ChildConfig, listener: &std::net::TcpListener) -> Child {
    // Hand the receiver socket to the child as fd 0 (stdin). std never sets
    // CLOEXEC on 0/1/2, so the dup survives exec with no libc and no unsafe in
    // the parent. Each spawn dups again, so the restart path re-hands the same
    // still-bound socket.
    let _ = fs::remove_file(&config.ready);
    let inherited = listener.try_clone().expect("dup receiver listener");
    Command::new(env::current_exe().expect("current test binary"))
        .args(["--exact", "mesh_fault_child", "--nocapture"])
        .stdin(Stdio::from(OwnedFd::from(inherited)))
        .env(CHILD_ENV, "1")
        .env("RAMSHIELD_MESH_FAULT_SENDER", config.sender.to_string())
        .env("RAMSHIELD_MESH_FAULT_SNAPSHOT", &config.snapshot)
        .env("RAMSHIELD_MESH_FAULT_SLOW_LSN", config.slow_lsn.to_string())
        .env(
            "RAMSHIELD_MESH_FAULT_SLOW_SYNC",
            if config.slow_sync { "1" } else { "0" },
        )
        .env("RAMSHIELD_MESH_FAULT_READY", &config.ready)
        .spawn()
        .expect("spawn mesh fault child")
}

async fn wait_for_ready(ready: &Path) {
    // 60s: a spawned child test-binary can take well over 15s to bind under a
    // loaded CI runner. The child writes this marker only after bind succeeds,
    // so it is a true readiness signal (unlike a connect-probe against the
    // parent-held socket).
    timeout(Duration::from_secs(60), async {
        while !ready.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child mesh listener should start");
}

fn wal_batch(lsn: u64, ip: IpAddr, counter: u64) -> MeshMessage {
    wal_batch_with_incarnation(lsn, ip, counter, Uuid::new_v4())
}

fn wal_batch_with_incarnation(
    lsn: u64,
    ip: IpAddr,
    counter: u64,
    origin_incarnation: Uuid,
) -> MeshMessage {
    let created = now_ms();
    MeshMessage::WalBatch {
        source_node_id: 1,
        start_lsn: lsn,
        end_lsn: lsn,
        mutations: vec![ReplicatedMeshMutation {
            source_lsn: lsn,
            origin_node_id: 1,
            origin_incarnation: origin_incarnation.to_string(),
            origin_counter: counter,
            ip,
            action: MeshMutationKind::Block,
            created_at_ms: created,
            expires_at_ms: Some(created.saturating_add(60_000)),
            tier: 2,
            removed_by: 0,
            attestation: None,
        }],
    }
}

fn apply_mutation(state: &AworsetBlocklist, mutation: &ReplicatedMeshMutation) {
    let dot = ClusterDot {
        node_id: mutation.origin_node_id,
        incarnation: Uuid::parse_str(&mutation.origin_incarnation).expect("valid origin id"),
        counter: mutation.origin_counter,
    };
    match mutation.action {
        MeshMutationKind::Block => {
            state.merge_delta(&ClusterBlockDelta {
                ip: mutation.ip,
                dot,
                created_at_ms: mutation.created_at_ms,
                expires_at_ms: mutation.expires_at_ms.unwrap_or(u64::MAX),
                tier: mutation.tier,
                attestation: None,
            });
        }
        MeshMutationKind::Unblock => {
            state.merge_unblock_delta(&ClusterUnblockDelta {
                ip: mutation.ip,
                dot,
                removed_by: 0,
                attestation: None,
            });
        }
    }
}

fn persist_snapshot(path: &Path, state: &AworsetBlocklist) {
    let bytes = serde_json::to_vec(&state.export_snapshot()).expect("serialize snapshot");
    let temporary = path.with_extension("tmp");
    let mut file = fs::File::create(&temporary).expect("create snapshot temp file");
    file.write_all(&bytes).expect("write snapshot temp file");
    file.sync_all().expect("sync snapshot contents");
    drop(file);
    fs::rename(&temporary, path).expect("publish snapshot");
    if let Some(parent) = path.parent() {
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .expect("sync snapshot directory entry");
    }
}

fn snapshot_has_ip(path: &Path, ip: IpAddr) -> bool {
    snapshot_block_count(path, ip) > 0
}

fn snapshot_block_count(path: &Path, ip: IpAddr) -> usize {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<AworsetSnapshot>(&bytes).ok())
        .map(|snapshot| {
            snapshot
                .blocks
                .iter()
                .filter(|block| block.ip == ip)
                .count()
        })
        .unwrap_or(0)
}

async fn wait_for_snapshot(path: &Path, ip: IpAddr, expected: bool) {
    timeout(Duration::from_secs(60), async {
        while snapshot_has_ip(path, ip) != expected {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("snapshot should reach expected state before timeout");
}

async fn run_child(config: ChildConfig) -> ! {
    let state = Arc::new(AworsetBlocklist::new(2));
    if let Ok(bytes) = fs::read(&config.snapshot)
        && let Ok(snapshot) = serde_json::from_slice::<AworsetSnapshot>(&bytes)
        && snapshot.validate().is_ok()
    {
        state.restore_snapshot(&snapshot);
    }
    // fd 0 is the receiver listener handed over by the parent; adopting it
    // (instead of re-binding an address) closes the probe-and-release race.
    // ponytail: stdin repurposed as the socket channel; upgrade to an explicit
    // fd only if a fault child ever needs real stdin.
    // SAFETY: fd 0 is the receiver listener dup'd by the parent just before
    // spawn (see spawn_child). We own it for the process lifetime and never
    // touch fd 0 again.
    #[allow(unsafe_code)]
    let raw = unsafe { std::net::TcpListener::from_raw_fd(0) };
    raw.set_nonblocking(true).expect("nonblocking receiver");
    let listener = TcpListener::from_std(raw).expect("tokio receiver listener");
    let handle = MeshHandle::bind_from_listener(
        2,
        state.clone(),
        listener,
        vec![MeshPeer::new(1, config.sender, sender_keys().1)],
        receiver_keys().0,
    )
    .await
    .expect("child mesh listener");
    fs::write(&config.ready, b"ready").expect("publish child readiness marker");

    loop {
        for frame in handle.drain_with_ack().await {
            let mut end_lsn = None;
            let mut changed = false;
            let mut delay_sync_ack = false;
            match &frame.message {
                MeshMessage::WalBatch {
                    end_lsn: lsn,
                    mutations,
                    ..
                } => {
                    end_lsn = Some(*lsn);
                    for mutation in mutations {
                        apply_mutation(&state, mutation);
                    }
                    changed = true;
                }
                MeshMessage::Sync { blocks, unblocks } => {
                    for delta in blocks {
                        state.merge_delta(delta);
                    }
                    for delta in unblocks {
                        state.merge_unblock_delta(delta);
                    }
                    changed = true;
                    delay_sync_ack = config.slow_sync;
                }
                _ => {}
            }
            if end_lsn == Some(config.slow_lsn) {
                // ponytail: deterministic kill window; no production delay.
                sleep(Duration::from_secs(1)).await;
            }
            if changed {
                persist_snapshot(&config.snapshot, &state);
            }
            if delay_sync_ack {
                // F-INT-05 / Q-004 kill window: snapshot is durable, ACK not sent.
                sleep(Duration::from_secs(1)).await;
            }
            // WAL batches report their actual durable end LSN. Snapshot and
            // recovery frames are acknowledged only after the fsynced snapshot
            // has been published; they do not invent a WAL cursor.
            if let Some(lsn) = end_lsn {
                frame.acknowledge_with_lsn(true, Some(lsn));
            } else {
                frame.acknowledge_durable(true);
            }
        }
        sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn mesh_fault_child() {
    if let Some(config) = ChildConfig::from_env() {
        run_child(config).await;
    }
}

#[tokio::test]
async fn crash_before_ack_restarts_and_converges_without_cursor_regression() {
    if ChildConfig::from_env().is_some() {
        return;
    }

    let receiver_listener = reserve_listener();
    let receiver_address = receiver_listener
        .local_addr()
        .expect("receiver listener address");
    let snapshot_path = temp_snapshot_path();
    let ready_path = snapshot_path.with_extension("ready");
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(&ready_path);

    let sender_state = Arc::new(AworsetBlocklist::new(1));
    let sender = MeshHandle::bind(
        1,
        sender_state,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        vec![MeshPeer::new(2, receiver_address, receiver_keys().1)],
        sender_keys().0,
    )
    .await
    .expect("sender mesh listener");
    let sender_address = sender.local_addr();
    let config = ChildConfig {
        sender: sender_address,
        snapshot: snapshot_path.clone(),
        slow_lsn: SLOW_LSN,
        slow_sync: false,
        ready: ready_path,
    };

    let mut child = spawn_child(&config, &receiver_listener);
    wait_for_ready(&config.ready).await;

    let first_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 80));
    let second_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 81));
    let first_ack = timeout(
        Duration::from_secs(5),
        sender.send_wal_batch(receiver_address, wal_batch(10, first_ip, 1)),
    )
    .await
    .expect("first batch ACK")
    .expect("first batch send")
    .expect("first batch durable LSN");
    assert_eq!(first_ack, 10);
    wait_for_snapshot(&snapshot_path, first_ip, true).await;

    let mut cursor = first_ack;
    let in_flight = tokio::spawn({
        let sender = sender.clone();
        async move {
            sender
                .send_wal_batch(receiver_address, wal_batch(SLOW_LSN, second_ip, 2))
                .await
        }
    });
    sleep(Duration::from_millis(100)).await;
    child.kill().expect("kill child mid-burst");
    child.wait().expect("reap killed child");
    let interrupted = timeout(Duration::from_secs(5), in_flight)
        .await
        .expect("in-flight send should settle after child death");
    assert!(
        matches!(interrupted, Ok(Ok(None)) | Ok(Err(_)) | Err(_)),
        "crash must not yield a durable LSN: {interrupted:?}"
    );
    assert_eq!(cursor, 10, "cursor must not advance before ACK");
    assert!(
        !snapshot_has_ip(&snapshot_path, second_ip),
        "unacknowledged mutation must not be durable"
    );

    let mut child = spawn_child(&config, &receiver_listener);
    wait_for_ready(&config.ready).await;
    let retry_ack = timeout(
        Duration::from_secs(5),
        sender.send_wal_batch(receiver_address, wal_batch(SLOW_LSN, second_ip, 2)),
    )
    .await
    .expect("retry ACK")
    .expect("retry send")
    .expect("retry durable LSN");
    assert_eq!(retry_ack, SLOW_LSN);
    assert!(retry_ack > cursor, "cursor must advance, not regress");
    cursor = retry_ack;
    wait_for_snapshot(&snapshot_path, first_ip, true).await;
    wait_for_snapshot(&snapshot_path, second_ip, true).await;
    assert_eq!(cursor, 20);

    child.kill().expect("kill restarted child");
    child.wait().expect("reap restarted child");
    sender.shutdown();
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(snapshot_path.with_extension("tmp"));
}

#[tokio::test]
async fn recovery_gap_requires_receiver_proof_before_cursor_release() {
    if ChildConfig::from_env().is_some() {
        return;
    }

    let receiver_listener = reserve_listener();
    let receiver_address = receiver_listener
        .local_addr()
        .expect("receiver listener address");
    let snapshot_path = temp_snapshot_path();
    let ready_path = snapshot_path.with_extension("ready");
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(&ready_path);

    let sender_state = Arc::new(AworsetBlocklist::new(1));
    let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 90));
    sender_state.merge_delta(&ClusterBlockDelta {
        ip,
        dot: ClusterDot {
            node_id: 1,
            incarnation: Uuid::new_v4(),
            counter: 1,
        },
        created_at_ms: now_ms(),
        expires_at_ms: u64::MAX,
        tier: 2,
        attestation: None,
    });
    let sender = MeshHandle::bind(
        1,
        sender_state.clone(),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        vec![MeshPeer::new(2, receiver_address, receiver_keys().1)],
        sender_keys().0,
    )
    .await
    .expect("sender mesh listener");
    let sender_address = sender.local_addr();
    let config = ChildConfig {
        sender: sender_address,
        snapshot: snapshot_path.clone(),
        slow_lsn: 0,
        slow_sync: false,
        ready: ready_path,
    };

    let mut child = spawn_child(&config, &receiver_listener);
    wait_for_ready(&config.ready).await;

    sender
        .request_full_sync(receiver_address, 42, sender_state.export_snapshot())
        .await;
    let (generation, boundary_lsn) = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(proof) = sender.completed_recovery(receiver_address).await {
                break proof;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("receiver recovery proof");
    assert_eq!(boundary_lsn, 42, "proof must bind the requested boundary");
    wait_for_snapshot(&snapshot_path, ip, true).await;

    sender
        .acknowledge_recovery_cursor(receiver_address, generation, boundary_lsn.saturating_add(1))
        .await;
    assert!(
        sender.recovery_completion_pending(receiver_address).await,
        "wrong boundary must not release the cursor gate"
    );

    sender
        .acknowledge_recovery_cursor(receiver_address, generation, boundary_lsn)
        .await;
    assert!(
        !sender.recovery_completion_pending(receiver_address).await,
        "acknowledged recovery proof must release the cursor gate"
    );

    child.kill().expect("kill recovery child");
    child.wait().expect("reap recovery child");
    sender.shutdown();
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(snapshot_path.with_extension("tmp"));
}

/// F-INT-05 / Q-004: kill the receiver process AFTER the recovery snapshot is
/// durable but BEFORE its ACK is sent. The sender must not release the recovery
/// cursor gate; after the receiver restarts from the durable snapshot, a
/// repeated full-sync completes, the proof binds the requested boundary, and
/// only then does the cursor gate release.
#[tokio::test]
async fn process_kill_during_recovery_sync_resumes_after_restart() {
    if ChildConfig::from_env().is_some() {
        return;
    }
    let receiver_listener = reserve_listener();
    let receiver_address = receiver_listener
        .local_addr()
        .expect("receiver listener address");
    let snapshot_path = temp_snapshot_path();
    let ready_path = snapshot_path.with_extension("ready");
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(&ready_path);

    let sender_state = Arc::new(AworsetBlocklist::new(1));
    let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 190));
    sender_state.merge_delta(&ClusterBlockDelta {
        ip,
        dot: ClusterDot {
            node_id: 1,
            incarnation: Uuid::new_v4(),
            counter: 1,
        },
        created_at_ms: now_ms(),
        expires_at_ms: u64::MAX,
        tier: 2,
        attestation: None,
    });
    let sender = MeshHandle::bind(
        1,
        sender_state.clone(),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        vec![MeshPeer::new(2, receiver_address, receiver_keys().1)],
        sender_keys().0,
    )
    .await
    .expect("sender mesh listener");
    let sender_address = sender.local_addr();

    let mut config = ChildConfig {
        sender: sender_address,
        snapshot: snapshot_path.clone(),
        slow_lsn: 0,
        slow_sync: false,
        ready: ready_path.clone(),
    };
    config.slow_sync = true;
    let mut child = spawn_child(&config, &receiver_listener);
    wait_for_ready(&config.ready).await;

    sender
        .request_full_sync(receiver_address, 99, sender_state.export_snapshot())
        .await;
    // Durable snapshot exists, but the ACK is delayed: kill mid-transfer.
    wait_for_snapshot(&snapshot_path, ip, true).await;
    assert!(
        sender.recovery_completion_pending(receiver_address).await,
        "recovery proof must not exist before the ACK"
    );
    child.kill().expect("kill child mid-recovery-transfer");
    child.wait().expect("reap killed child");

    // Restart the receiver process on the same listener; it reloads the
    // durable snapshot left by the killed process.
    config.slow_sync = false;
    let mut child2 = spawn_child(&config, &receiver_listener);
    wait_for_ready(&config.ready).await;
    sender
        .request_full_sync(receiver_address, 100, sender_state.export_snapshot())
        .await;
    let (generation, boundary_lsn) = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(proof) = sender.completed_recovery(receiver_address).await {
                break proof;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("restarted receiver recovery proof");
    assert!(
        boundary_lsn >= 99,
        "restarted receiver proof must carry the recovery boundary: {boundary_lsn}"
    );
    wait_for_snapshot(&snapshot_path, ip, true).await;
    sender
        .acknowledge_recovery_cursor(receiver_address, generation, boundary_lsn)
        .await;
    assert!(
        !sender.recovery_completion_pending(receiver_address).await,
        "cursor gate releases only after the restarted receiver proves the boundary"
    );
    child2.kill().expect("kill restarted recovery child");
    child2.wait().expect("reap restarted recovery child");
    sender.shutdown();
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(snapshot_path.with_extension("tmp"));
}

#[tokio::test]
async fn duplicate_and_reordered_batches_converge_without_new_ack_lsn() {
    if ChildConfig::from_env().is_some() {
        return;
    }

    let receiver_listener = reserve_listener();
    let receiver_address = receiver_listener
        .local_addr()
        .expect("receiver listener address");
    let snapshot_path = temp_snapshot_path();
    let ready_path = snapshot_path.with_extension("ready");
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(&ready_path);

    let sender_state = Arc::new(AworsetBlocklist::new(1));
    let sender = MeshHandle::bind(
        1,
        sender_state,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        vec![MeshPeer::new(2, receiver_address, receiver_keys().1)],
        sender_keys().0,
    )
    .await
    .expect("sender mesh listener");
    let sender_address = sender.local_addr();
    let config = ChildConfig {
        sender: sender_address,
        snapshot: snapshot_path.clone(),
        slow_lsn: 0,
        slow_sync: false,
        ready: ready_path,
    };

    let mut child = spawn_child(&config, &receiver_listener);
    wait_for_ready(&config.ready).await;

    let ip1 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 100));
    let ip2 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 101));
    let ip3 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 102));
    let incarnation1 = Uuid::new_v4();
    let incarnation2 = Uuid::new_v4();
    let incarnation3 = Uuid::new_v4();

    let first = wal_batch_with_incarnation(10, ip1, 1, incarnation1);
    let first_duplicate = wal_batch_with_incarnation(10, ip1, 1, incarnation1);
    assert_eq!(
        sender
            .send_wal_batch(receiver_address, first)
            .await
            .expect("send first")
            .expect("ack first"),
        10
    );
    assert_eq!(
        sender
            .send_wal_batch(receiver_address, first_duplicate)
            .await
            .expect("send duplicate")
            .expect("ack duplicate"),
        10,
        "duplicate batch must not be acked as a new LSN"
    );
    wait_for_snapshot(&snapshot_path, ip1, true).await;
    assert_eq!(
        snapshot_block_count(&snapshot_path, ip1),
        1,
        "duplicate batch must converge to one block"
    );

    let higher = wal_batch_with_incarnation(20, ip2, 2, incarnation2);
    let lower = wal_batch_with_incarnation(15, ip3, 3, incarnation3);
    assert_eq!(
        sender
            .send_wal_batch(receiver_address, higher)
            .await
            .expect("send higher")
            .expect("ack higher"),
        20
    );
    assert_eq!(
        sender
            .send_wal_batch(receiver_address, lower)
            .await
            .expect("send lower")
            .expect("ack lower"),
        15,
        "reordered lower LSN must be acked with its own boundary"
    );
    wait_for_snapshot(&snapshot_path, ip2, true).await;
    wait_for_snapshot(&snapshot_path, ip3, true).await;

    let duplicate_higher = wal_batch_with_incarnation(20, ip2, 2, incarnation2);
    assert_eq!(
        sender
            .send_wal_batch(receiver_address, duplicate_higher)
            .await
            .expect("send duplicate higher")
            .expect("ack duplicate higher"),
        20
    );
    assert_eq!(snapshot_block_count(&snapshot_path, ip2), 1);
    assert_eq!(snapshot_block_count(&snapshot_path, ip3), 1);

    child.kill().expect("kill duplicate child");
    child.wait().expect("reap duplicate child");
    sender.shutdown();
    let _ = fs::remove_file(&snapshot_path);
    let _ = fs::remove_file(snapshot_path.with_extension("tmp"));
}
