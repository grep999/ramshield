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

**MAC input**: `serde_json::to_vec(&(ts_ms, nonce, node_id, &body))` —
HMAC-SHA256, hex-encoded.

**Per-peer keys**: each configured peer has its own HMAC key
(`peer_auth_keys`, parallel to `peers` and `peer_node_ids`). A frame's
claimed `node_id` selects the one trusted key allowed to authenticate it.
Unknown IDs and mismatched keys are rejected. The former cluster-wide
shared-key arrangement is not supported: any holder of a shared key could
forge another node's identity.

**Key requirements**: at least 16 decoded bytes, unique across node
identities. Validation rejects duplicate keys, node ID 0, peer node ID
equal to the local node ID, and more than 256 peers.

**Replay defence**: each accepted nonce is remembered per peer for the
duration of the clock-skew window (`MAX_CLOCK_SKEW_MS = 30 s`). A captured
frame is rejected on its second copy inside that window. The cache holds up
to `MAX_REPLAY_CACHE = 4096` nonces per peer; once full, further unique
nonces from that peer are rejected as replay until stale entries age out.
This is a documented limit: raising it or moving to a per-peer sequence
counter is the upgrade path once the peer protocol supports it.

**Trust limit**: each node stores the symmetric HMAC keys for all configured
peers so it can verify them. A compromised node that can read its
configuration can therefore impersonate other configured peers. This is not
Byzantine-peer isolation; use only where all configured nodes are mutually
trusted. Asymmetric per-origin signatures remain a release blocker before
claiming protection from a compromised cluster member.

### HLC (`src/hlc.rs`)

Hybrid logical clock for causal ordering of events across nodes.

### Condition-driven sync (`src/condition_sync.rs`)

Anti-entropy scheduler: peers exchange deltas only when conditions indicate
divergence (delivery failure, periodic interval, recovery snapshot).

## Dependencies

**Reads from:** `ramshield-types` (`IpAddr`, `IpNetwork`), `hmac`, `sha2`,
`hex`, `serde`, `serde_json`, `tokio`, `tracing`, `dashmap`, `uuid`.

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