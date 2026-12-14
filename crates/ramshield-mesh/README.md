# ramshield-mesh

Fleet federation: AWORSet CRDT + authenticated TCP transport.

Optional. Disabled in production by default (`[mesh].enabled = false`). Must not
be enabled in production until its convergence, lifecycle, and bounded-state
gates pass (see `docs/development/OPEN_FINDINGS.md`).

## Why it exists

Single-node RamShield is the primary deployment model. This crate adds
multi-node blocklist synchronisation for operators who explicitly opt in: a
CRDT (add-wins observed-remove set) converges block state across peers without
a central coordinator.

## How it works

### AWORSet CRDT (`src/aworset.rs`)

Add-wins observed-remove set. Each mutation carries an origin dot
`(node_id, incarnation, counter)`. Merges are idempotent, commutative, and
associative. Tombstones are collected only after every configured peer has
acknowledged the removal.

### Authenticated transport (`src/transport.rs`)

TCP frames carry a JSON envelope:

```rust
struct Envelope {
    ts_ms: u64,
    nonce: u64,
    node_id: u32,
    body: WireMessage,
    mac: String,
}
```

**Signature input**: domain-separated transcript
`serde_json::to_vec(("ramshield-mesh/1", ts_ms, nonce, seq, node_id, recipient, kind))`
followed by the raw body bytes — Ed25519, hex-encoded.

**Per-node keys (F55/#99)**: each node signs with its own Ed25519 PRIVATE
key; peers are configured with only the node's PUBLIC verification key
(`peer_auth_keys`, parallel to `peers` and `peer_node_ids`). Identity is
bound to the key: a compromised peer cannot sign frames or application
ACKs for any other node. Legacy shared-HMAC keys are rejected at bind
time (a key must be exactly 32 bytes; regenerate mesh keys).

**Key requirements**: local key = 32-byte Ed25519 signing key; peer keys =
32-byte Ed25519 verification keys, unique across node identities.
Validation rejects duplicate keys, node ID 0, peer node ID equal to the
local node ID, and more than 256 peers.

**Freshness defence**: each frame carries a process-random nonce plus a
monotonic per-sender `seq` whose high 24 bits carry a per-process epoch
(`SEQ_COUNTER_BITS = 40` counter bits). Receivers require strict sequence
increase within an epoch, rebase on an epoch change (sender restart), and
remember accepted nonces per peer for the clock-skew window
(`MAX_CLOCK_SKEW_MS = 30 s`, cache up to `MAX_REPLAY_CACHE = 4096`
nonces). A forward jump beyond `SEQ_MAX_JUMP = 2^20` inside one epoch is
treated as sequence poisoning: the frame is rejected and a signed resync
request asks the sender to renumber its counter into a fresh epoch
(paced by `RESYNC_COOLDOWN = 5 s`). The transcript binds sender,
RECIPIENT, and message kind, so reflection, wrong-recipient and
kind-confusion frames are rejected.

**Restart durability**: with `MeshHandle::bind_persistent` (production
path), the per-peer last-accepted sequence is written through atomically
to `<wal dir>/mesh_seq_state.json` on every accept, so a captured frame
cannot be replayed after this node restarts. ACKs are additionally
required to carry a strictly increasing per-peer sequence. The recovery
completion proof rides inside the signed ACK transcript, so a tampered
proof fails ACK authentication (tested).

**Trust limit**: a compromised node can still emit valid frames for
ITSELF and flood peers; it cannot forge another node's identity. The
wire is unencrypted (signing, not sealing) — deploy on a trusted L2 or
add an encrypted transport as a separate follow-up.

### HLC (`src/hlc.rs`)

Hybrid logical clock for causal ordering of events across nodes.

### Condition-driven sync (`src/condition_sync.rs`)

Anti-entropy scheduler: peers exchange deltas only when conditions indicate
divergence (delivery failure, periodic interval, recovery snapshot).

## Dependencies

**Reads from:** `ramshield-types` (`IpAddr`, `IpNetwork`), `ed25519-dalek`,
`sha2`, `hex`, `serde`, `serde_json`, `tokio`, `tracing`, `dashmap`, `uuid`.

**Written by:** `ramshield-enforcement` (mesh projection of block/unblock
decisions, WAL replay of mesh mutations).

**Read by:** `ramshield-enforcement` (`MeshHandle`, `AworsetBlocklist`).

## Testing

Unit tests cover CRDT convergence, replay rejection, key validation, frame
bounds, chunking, and recovery snapshot assembly. Integration tests in
`tests/mesh_acceptance.rs` exercise multi-node sync under fault injection.
Run with:

```sh
cargo test -p ramshield-mesh --features mesh
```