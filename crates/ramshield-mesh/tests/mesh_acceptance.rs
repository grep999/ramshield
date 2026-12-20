//! End-to-end tests for the public mesh transport boundary.
//!
//! These tests intentionally use loopback TCP sockets rather than only testing
//! frame helpers, so they exercise listener startup, framing, signature
//! validation, and the receive queue together.

use ed25519_dalek::SigningKey;
use ramshield_mesh::{
    aworset::{AworsetBlocklist, ClusterBlockDelta, ClusterDot},
    transport::{MeshHandle, MeshMessage, MeshPeer, ReceivedMeshMessage},
};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

/// Deterministic Ed25519 test keypair per node tag: (private, public).
const NODE_TAGS: [u8; 3] = [0x11, 0x22, 0x33];

fn node_keys(tag: u8) -> (Vec<u8>, Vec<u8>) {
    let signing = SigningKey::from_bytes(&[tag; 32]);
    (
        signing.to_bytes().to_vec(),
        signing.verifying_key().as_bytes().to_vec(),
    )
}

#[test]
fn mesh_peer_debug_redacts_auth_key() {
    let peer = MeshPeer::new(
        7,
        "127.0.0.1:7900".parse().expect("peer address"),
        b"super-secret-peer-key".to_vec(),
    );
    let rendered = format!("{peer:?}");
    assert!(rendered.contains("node_id: 7"));
    assert!(rendered.contains("127.0.0.1:7900"));
    assert!(!rendered.contains("super-secret-peer-key"));
    assert!(rendered.contains("<redacted>"));
}

async fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve loopback port");
    let address = listener.local_addr().expect("read reserved address");
    drop(listener);
    address
}

async fn free_addrs() -> (SocketAddr, SocketAddr) {
    let first = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve first loopback port");
    let second = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve second loopback port");
    let first_address = first.local_addr().expect("read first address");
    let second_address = second.local_addr().expect("read second address");
    drop((first, second));
    (first_address, second_address)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Drain one frame and acknowledge it.
///
/// The transport only reports a peer write as delivered once the receiver has
/// returned an authenticated application ACK, so the receiver has to
/// acknowledge the frame for the sender's broadcast report to settle.
async fn wait_for_one_acked(handle: &MeshHandle) -> Vec<MeshMessage> {
    timeout(Duration::from_secs(2), async {
        loop {
            let received = handle.drain_with_ack().await;
            if !received.is_empty() {
                let messages: Vec<MeshMessage> =
                    received.iter().map(|frame| frame.message.clone()).collect();
                for frame in received {
                    frame.acknowledge(true);
                }
                break messages;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("receiver should queue a valid message before timeout")
}

fn merge_frame(state: &Arc<AworsetBlocklist>, frame: &ReceivedMeshMessage) {
    match &frame.message {
        MeshMessage::Block(delta) => {
            state.merge_delta(delta);
        }
        MeshMessage::Unblock(delta) => {
            state.merge_unblock_delta(delta);
        }
        MeshMessage::Sync { blocks, unblocks } => {
            for delta in blocks {
                state.merge_delta(delta);
            }
            for delta in unblocks {
                state.merge_unblock_delta(delta);
            }
        }
        MeshMessage::WalBatch { .. } => {}
    }
}

/// Merge raw wire messages (as returned by `wait_for_one_acked`) into a state.
fn merge_message(state: &Arc<AworsetBlocklist>, message: &MeshMessage) {
    match message {
        MeshMessage::Block(delta) => {
            state.merge_delta(delta);
        }
        MeshMessage::Unblock(delta) => {
            state.merge_unblock_delta(delta);
        }
        MeshMessage::Sync { blocks, unblocks } => {
            for delta in blocks {
                state.merge_delta(delta);
            }
            for delta in unblocks {
                state.merge_unblock_delta(delta);
            }
        }
        MeshMessage::WalBatch { .. } => {}
    }
}

async fn drain_and_ack(handle: &MeshHandle, state: &Arc<AworsetBlocklist>) -> usize {
    let mut count = 0;
    for frame in handle.drain_with_ack().await {
        merge_frame(state, &frame);
        frame.acknowledge(true);
        count += 1;
    }
    count
}

async fn pump_until_blocked(handle: &MeshHandle, state: &Arc<AworsetBlocklist>, ip: IpAddr) {
    timeout(Duration::from_secs(3), async {
        loop {
            drain_and_ack(handle, state).await;
            if state.is_blocked(&ip, now_ms()) {
                return;
            }
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("peer should converge before timeout")
}

async fn drain_for(handle: &MeshHandle, state: &Arc<AworsetBlocklist>, duration: Duration) {
    let deadline = tokio::time::Instant::now() + duration;
    while tokio::time::Instant::now() < deadline {
        drain_and_ack(handle, state).await;
        sleep(Duration::from_millis(2)).await;
    }
}

#[tokio::test]
async fn three_node_duplicate_converges_over_real_tcp() {
    let addresses = [free_addr().await, free_addr().await, free_addr().await];
    let keys: Vec<(Vec<u8>, Vec<u8>)> = NODE_TAGS.iter().map(|tag| node_keys(*tag)).collect();
    let states: Vec<Arc<AworsetBlocklist>> = (1..=3)
        .map(|node_id| Arc::new(AworsetBlocklist::new(node_id)))
        .collect();
    let peers_for = |local: usize| -> Vec<MeshPeer> {
        (0..3)
            .filter(|index| *index != local)
            .map(|index| {
                // Peers are configured with the peer's PUBLIC key only.
                MeshPeer::new((index + 1) as u32, addresses[index], keys[index].1.clone())
            })
            .collect()
    };

    let mut handles = Vec::new();
    for index in 0..3 {
        handles.push(
            MeshHandle::bind(
                (index + 1) as u32,
                states[index].clone(),
                addresses[index],
                peers_for(index),
                keys[index].0.clone(),
            )
            .await
            .expect("bind mesh node"),
        );
    }

    let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 93));
    let delta = states[0]
        .record_ban(ip, 60_000, 2)
        .expect("dot counter available");
    let sender = handles[0].clone();
    let sent_delta = delta.clone();
    let broadcast =
        tokio::spawn(async move { sender.broadcast(MeshMessage::Block(sent_delta)).await });

    tokio::join!(
        pump_until_blocked(&handles[1], &states[1], ip),
        pump_until_blocked(&handles[2], &states[2], ip)
    );
    let report = broadcast.await.expect("broadcast task must not panic");
    assert_eq!(report.written_count(), 2);

    // F-023: a peer may not relay another node's dot — the duplicate is
    // resent by the AUTHOR (node 1) and every receiver must dedupe it.
    let duplicate_sender = handles[0].clone();
    let duplicate_delta = delta.clone();
    let drain_one = {
        let handle = handles[1].clone();
        let state = states[1].clone();
        tokio::spawn(async move {
            drain_for(&handle, &state, Duration::from_millis(200)).await;
        })
    };
    let drain_three = {
        let handle = handles[2].clone();
        let state = states[2].clone();
        tokio::spawn(async move {
            drain_for(&handle, &state, Duration::from_millis(200)).await;
        })
    };
    sleep(Duration::from_millis(10)).await;
    let duplicate = tokio::spawn(async move {
        duplicate_sender
            .broadcast(MeshMessage::Block(duplicate_delta))
            .await
    });
    let duplicate_report = duplicate
        .await
        .expect("duplicate broadcast task must not panic");
    drain_one.await.expect("drain task must not panic");
    drain_three.await.expect("drain task must not panic");
    assert_eq!(
        duplicate_report.written_count(),
        2,
        "{:?}",
        duplicate_report.peers
    );

    for state in &states {
        assert!(state.is_blocked(&ip, now_ms()));
    }
    for handle in &handles {
        handle.shutdown();
    }
}

#[tokio::test]
async fn authenticated_block_crosses_real_tcp_transport() {
    let (receiver_addr, sender_addr) = free_addrs().await;
    let receiver = MeshHandle::bind(
        2,
        Arc::new(AworsetBlocklist::new(2)),
        receiver_addr,
        vec![MeshPeer::new(1, sender_addr, node_keys(NODE_TAGS[0]).1)],
        node_keys(NODE_TAGS[1]).0,
    )
    .await
    .expect("bind receiver");

    let sender = MeshHandle::bind(
        1,
        Arc::new(AworsetBlocklist::new(1)),
        sender_addr,
        vec![MeshPeer::new(2, receiver_addr, node_keys(NODE_TAGS[1]).1)],
        node_keys(NODE_TAGS[0]).0,
    )
    .await
    .expect("bind sender");

    let created_at_ms = now_ms();
    let delta = ClusterBlockDelta {
        ip: IpAddr::V4(Ipv4Addr::new(192, 0, 2, 91)),
        dot: ClusterDot {
            node_id: 1,
            incarnation: uuid::Uuid::new_v4(),
            counter: 1,
        },
        created_at_ms,
        expires_at_ms: created_at_ms + 60_000,
        tier: 2,
        attestation: None,
    };

    // The sender waits for the receiver's authenticated application ACK, so
    // the broadcast runs concurrently with the receiver draining and
    // acknowledging the frame.
    let broadcast = {
        let sender = sender.clone();
        let delta = delta.clone();
        tokio::spawn(async move { sender.broadcast(MeshMessage::Block(delta)).await })
    };

    let received = wait_for_one_acked(&receiver).await;

    let report = broadcast.await.expect("broadcast task must not panic");
    assert_eq!(report.written_count(), 1);
    assert!(report.all_written());

    assert_eq!(received.len(), 1);
    match &received[0] {
        MeshMessage::Block(received_delta) => assert_eq!(received_delta, &delta),
        other => panic!("expected block delta, got {other:?}"),
    }

    sender.shutdown();
    receiver.shutdown();
}

#[tokio::test]
async fn invalid_signature_frame_never_enters_receive_queue() {
    let receiver_addr = free_addr().await;
    let receiver = MeshHandle::bind(
        2,
        Arc::new(AworsetBlocklist::new(2)),
        receiver_addr,
        vec![MeshPeer::new(
            1,
            free_addr().await,
            node_keys(NODE_TAGS[0]).1,
        )],
        node_keys(NODE_TAGS[1]).0,
    )
    .await
    .expect("bind receiver");

    let created_at_ms = now_ms();
    let forged = serde_json::json!({
        "ts_ms": created_at_ms,
        "nonce": 1,
        "seq": 1,
        "node_id": 1,
        "recipient": 2,
        "kind": "block",
        "body": {
            "Block": {
                "ip": "192.0.2.92",
                "dot": { "node_id": 1, "counter": 1 },
                "created_at_ms": created_at_ms,
                "expires_at_ms": created_at_ms + 60_000,
                "tier": 1
            }
        },
        "sig": "00"
    });

    let mut stream = TcpStream::connect(receiver_addr)
        .await
        .expect("connect forged peer");
    stream
        .write_all(format!("{forged}\n").as_bytes())
        .await
        .expect("write forged frame");
    drop(stream);

    // F-08: the rejection is synchronous in the read loop, but on a loaded
    // runner 100ms could false-pass before the frame is even read. A full
    // second gives the receiver ample chance to (wrongly) admit it.
    sleep(Duration::from_millis(1000)).await;
    assert!(
        receiver.drain().await.is_empty(),
        "unauthenticated frame must not enter the receive queue"
    );
    receiver.shutdown();
}

/// F-026 acceptance: a frame written while the peer is DOWN is a dropped
/// frame — the broadcast reports the failure, and the same operation resent
/// after the peer comes back converges over real TCP.
#[tokio::test]
async fn dropped_frame_converges_after_resend_over_real_tcp() {
    let (receiver_addr, sender_addr) = free_addrs().await;
    let sender_state = Arc::new(AworsetBlocklist::new(1));
    let sender = MeshHandle::bind(
        1,
        sender_state.clone(),
        sender_addr,
        vec![MeshPeer::new(2, receiver_addr, node_keys(NODE_TAGS[1]).1)],
        node_keys(NODE_TAGS[0]).0,
    )
    .await
    .expect("bind sender");

    let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 121));
    let delta = sender_state
        .record_ban(ip, 60_000, 2)
        .expect("dot counter available");

    // Receiver not listening yet: the write is dropped (reported, not hidden).
    let lost = sender.broadcast(MeshMessage::Block(delta.clone())).await;
    assert_eq!(
        lost.written_count(),
        0,
        "delivery to a down peer must be reported as not written: {lost:?}"
    );

    // Bring the receiver up and resend the same operation.
    let receiver_state = Arc::new(AworsetBlocklist::new(2));
    let receiver = MeshHandle::bind(
        2,
        receiver_state.clone(),
        receiver_addr,
        vec![MeshPeer::new(1, sender_addr, node_keys(NODE_TAGS[0]).1)],
        node_keys(NODE_TAGS[1]).0,
    )
    .await
    .expect("bind receiver");

    let broadcast = {
        let sender = sender.clone();
        let delta = delta.clone();
        tokio::spawn(async move { sender.broadcast(MeshMessage::Block(delta)).await })
    };
    let received = wait_for_one_acked(&receiver).await;
    let report = broadcast.await.expect("broadcast task must not panic");
    assert_eq!(report.written_count(), 1);
    for frame in &received {
        merge_message(&receiver_state, frame);
    }
    assert!(receiver_state.is_blocked(&ip, now_ms()));
    sender.shutdown();
    receiver.shutdown();
}

/// F-026 acceptance: a mutation occurring WHILE a snapshot is paginated must
/// converge — pages carry the pre-existing state, and the live broadcast
/// carries the concurrent mutation, in either arrival order.
#[tokio::test]
async fn concurrent_mutation_while_paginating_snapshot_converges() {
    let (receiver_addr, sender_addr) = free_addrs().await;
    let sender_state = Arc::new(AworsetBlocklist::new(1));
    let receiver_state = Arc::new(AworsetBlocklist::new(2));
    let receiver = MeshHandle::bind(
        2,
        receiver_state.clone(),
        receiver_addr,
        vec![MeshPeer::new(1, sender_addr, node_keys(NODE_TAGS[0]).1)],
        node_keys(NODE_TAGS[1]).0,
    )
    .await
    .expect("bind receiver");
    let sender = MeshHandle::bind(
        1,
        sender_state.clone(),
        sender_addr,
        vec![MeshPeer::new(2, receiver_addr, node_keys(NODE_TAGS[1]).1)],
        node_keys(NODE_TAGS[0]).0,
    )
    .await
    .expect("bind sender");

    let mut ips = Vec::new();
    for octet in 1..=5u8 {
        let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 130 + octet));
        sender_state
            .record_ban(ip, 60_000, 2)
            .expect("dot counter available");
        ips.push(ip);
    }
    let snapshot_blocks: Vec<_> = sender_state.export_snapshot().blocks.into_iter().collect();
    assert_eq!(snapshot_blocks.len(), 5);
    let page1 = snapshot_blocks[..2].to_vec();
    let page2 = snapshot_blocks[2..].to_vec();

    let deliver = |sender: &MeshHandle,
                   receiver: &MeshHandle,
                   receiver_state: &Arc<AworsetBlocklist>,
                   message: MeshMessage| {
        let sender = sender.clone();
        let receiver = receiver.clone();
        let receiver_state = receiver_state.clone();
        async move {
            // The ack race is timing-sensitive under CI load: a frame can be
            // applied AND acked at the receiver while the sender misses the
            // ack deadline and reports Failed("peer did not durably accept").
            // Deltas are idempotent CRDT merges, so the documented recovery is
            // a resend; retry until the sender confirms durable acceptance.
            for _ in 0..3 {
                let task = tokio::spawn({
                    let sender = sender.clone();
                    let message = message.clone();
                    async move { sender.broadcast(message).await }
                });
                let frames = wait_for_one_acked(&receiver).await;
                let report = task.await.expect("broadcast task must not panic");
                if report.written_count() == 1 {
                    for frame in &frames {
                        merge_message(&receiver_state, frame);
                    }
                    return;
                }
                eprintln!("delivery reported not-durable; resending: {report:?}");
            }
            panic!("peer never durably accepted the frame after 3 attempts");
        }
    };

    // Page 1 of the snapshot.
    deliver(
        &sender,
        &receiver,
        &receiver_state,
        MeshMessage::Sync {
            blocks: page1,
            unblocks: Vec::new(),
        },
    )
    .await;
    // Concurrent mutation lands between page 1 and page 2.
    let concurrent = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 199));
    let live_delta = sender_state
        .record_ban(concurrent, 60_000, 2)
        .expect("dot counter available");
    deliver(
        &sender,
        &receiver,
        &receiver_state,
        MeshMessage::Block(live_delta),
    )
    .await;
    // Page 2 completes the snapshot.
    deliver(
        &sender,
        &receiver,
        &receiver_state,
        MeshMessage::Sync {
            blocks: page2,
            unblocks: Vec::new(),
        },
    )
    .await;

    for ip in ips.iter().chain(std::iter::once(&concurrent)) {
        assert!(
            receiver_state.is_blocked(ip, now_ms()),
            "converged state must include {ip}"
        );
    }
    sender.shutdown();
    receiver.shutdown();
}
