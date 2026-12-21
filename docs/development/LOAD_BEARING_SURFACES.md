# Load-bearing code surfaces — RamShield

Surfaces where a small change has **global** blast radius: availability, security, or silent data loss. Ranked by consequence, not by line count.

---

### Tier 0 — Single-point trust / durability (highest blast radius)

| Surface | Where (approx.) | What breaks if wrong | Typical one-line failure |
|--------|------------------|----------------------|---------------------------|
| **WAL LSN assignment & durability** | `ramwal` / storage WAL write path; enforcement `append_mesh_wal` / commit path | Silent loss of blocks on restart; peers advance past unrecovered state | LSN assigned outside write lock; ACK before fsync; retention deletes past active LSN |
| **Mesh frame authentication** | `ramshield-mesh` transport: transcript, sign/verify, recipient, kind tag | Impersonation, reflection, kind confusion | Wrong key lookup; recipient not bound; kind not checked against body |
| **Mesh sequence / epoch / replay** | transport: `recv_seq`, `ack_seq_seen`, replay cache, seq state load/persist | Replay after restart; sequence poisoning; stuck peers | Persist after accept instead of before; epoch rollback accepted; nonce not gated; LRU evicts an *unexpired* nonce and reopens the window inside the skew |
| **Durable application ACK** | transport ACK path + caller `acknowledge_*` | Sender advances cursor; receiver loses state | ACK without durable LSN; recovery proof without durable boundary |
| **Recovery proof & digest** | transport recovery assembly + `canonical_snapshot` / digest | Bad state accepted as complete; cursor pinned forever; memory budget leak | Digest mismatch ignored; frame budget not refunded; Complete without all frames |
| **Checkpoint ↔ retention** | storage retention vs `ckpt_lsn` | Active blocks deleted; restart incomplete | Retention by size only; safe_lsn = 0 still deletes |

**Rule:** No drive-by edits. One concern per change. Gate + targeted tests required.

---

### Tier 1 — Enforcement & self-DoS / correctness

| Surface | Where (approx.) | What breaks if wrong | Typical one-line failure |
|--------|------------------|----------------------|---------------------------|
| **Protected floor / self-block guard** | detection/forecaster emit path; config `protected_ips`; CIDR cover check | Engine blocks its own control plane or peers | Guard after emit; missing canonical IP; CIDR covers protected IP still emitted |
| **XDP map apply / reconcile** | `ramshield-enforcement` / xdp apply_block, reconcile, resident counters | Maps diverge from Store; wrong drops; counter corruption | Publish counters before both v4/v6 computed; KeyNotFound treated as hard error (or reverse) |
| **CRDT merge gated on WAL LSN** | enforcement mesh apply path | Mesh state applied without durability | Merge before WAL sync; `committed:true` with merge failed |
| **Admission / detection → block emission** | detection rate paths, flush, autonomous budgets | Legitimate traffic blocked; attacks not blocked | Cooldown/window logic inverted; budget check after emit |
| **Config validation (fail-closed)** | `ramshield-config` validate; BGP/IPC/mesh bind args | Boot with unsafe config; open control plane | Soft-default on missing critical field; deny_unknown bypassed |

**Rule:** Prefer pure helpers + property tests. Never "fix metrics while touching apply."

---

### Tier 2 — Availability under pressure / resource bounds

| Surface | Where (approx.) | What breaks if wrong | Typical one-line failure |
|--------|------------------|----------------------|---------------------------|
| **Recovery / snapshot budgets** | transport `MAX_RECOVERY_*`, `snapshot_bytes`, aggregate byte cap | OOM or permanent cursor pin | Declared frame count reserves global budget; completed session not refunded |
| **Mesh reader/writer limits** | transport semaphores, per-IP reader map (canonical IP) | Accept DoS; unfair peer starvation | Per-IP count not canonicalized; permit leak on early return |
| **Incoming queue bound** | transport incoming queue | Memory growth; wedge | Unbounded drain side; drop policy removes wrong frames |
| **XDP / map capacity behaviour** | map full, LRU, reconcile under churn | Fail-open or fail-closed at wrong layer | Silent map insert failure; reconcile storms without backoff |

**Rule:** Bounds are security controls. Changing a `MAX_*` or refund path is a security change.

---

### Tier 3 — Identity, crypto, outbound trust

| Surface | Where (approx.) | What breaks if wrong | Typical one-line failure |
|--------|------------------|----------------------|---------------------------|
| **CGNAT challenge seed (F-31)** | `ramshield-cgnat` shm challenge derivation | Client precomputes PoW/challenges | Boot secret omitted; public-only mix |
| **Mesh key material** | bind: signing key, peer verifying keys | Wrong peer trusted; rotation broken | Shared-HMAC path reintroduced; key length not enforced |
| **Webhook authority parse** | engine upstream webhook | Posts to wrong host/port; SSRF-ish footgun | `rsplit_once(':')` on userinfo/IPv6; bad port → 80 |
| **BGP RTBH announce path** | bgp rtbh / intel `to_rtbh` | Wrong blackhole / next-hop to upstream | next-hop default wrong for peer; announce without valid intent |
| **panic=abort process surface** | any `panic!`/`assert!` message path (5 known-deliberate sites) | Daemon dies (panic = abort); silent kill | An assert message path re-locks a held mutex or unwraps across the wire boundary |
| **Install-script verification** | `scripts/install*.sh` integrity check | Unverified binary shipped | checksum/verify step skipped or exit code swallowed (`install.sh`: sha256 only; `install-user.sh`/`install_simple.sh`: sha256 + cosign) |

**Rule:** Treat as crypto/trust boundary even when "just parsing."

---

### Tier 4 — Process surfaces that protect the above

| Surface | Role |
|--------|------|
| **`scripts/local_gate.sh` + CI pin** | Last fence when structure does not absorb mistakes |
| **Invariant / finding IDs in commits** | Makes blast radius visible in review |
| **Golden / property tests** (recovery digest, transcript, Beta/Hawkes-style pins) | Catch silent drift in Tier 0–1 |

These are load-bearing *because* Tier 0–2 are dense. Skip the gate once and a Tier 0 slip can ship.

---

### Dependency sketch (blast direction)

```text
Config validate ──► bind / boot
        │
        ▼
Mesh auth + seq + ACK ──► recovery proof ──► WAL cursor / peer cursor
        │                        │
        ▼                        ▼
Enforcement apply ◄── Store/WAL ◄── durable LSN
        │
        ▼
XDP maps / dataplane drop decisions

Protected floor ──► detection emit ──► (same apply path)

Retention ◄── checkpoint LSN   (orthogonal but restart-critical)
```

A break **high** on this graph (auth, LSN, ACK, protected floor) affects everything below. A break **low** (one metric counter) usually does not.

---

### Operational rules for these surfaces

1. **No multi-concern commits** on Tier 0–1.
2. **Diff review must name the invariant** ("preserves: ACK only after durable LSN").
3. **Prefer adding a failing test first** when changing Tier 0–2.
4. **Do not widen sleep margins** to hide Tier 1 timing bugs — fix the clock or the assertion.
5. **Structure changes** (moves, renames, "cleanup") on Tier 0–1 are the same risk class as logic changes.

---

### R18 enforcement mapping (round-2 chat review, 2026-12-17)

Consensus (particle/deepseek/learner): R18 is prose until each rule names a
mechanical check. Mapping:

| Rule | Mechanical check |
|---|---|
| R1 no multi-concern commits on Tier 0-1 | `local_gate.sh` stage: `git diff --name-only` vs a Tier 0-1 path manifest (checked-in file); >1 manifest area touched → fail |
| R2 invariant named in review | commit-msg hook/gate grep: Tier 0-1 commits must contain `preserves:` |
| R3 failing test first | prose (hard to mechanize without CI state) — enforced in chat review |
| R4 no sleep-margin widening | gate grep: added `sleep(`/`tokio::time::sleep` lines inside test paths touching Tier 0-1 timing tests → fail; prefer clock injection |
| R5 structure = logic risk | same manifest check as R1 |

Tier-4 caveat (learner): the gate itself has a known hole — CI clippy jobs run
a newer toolchain than the `rust-toolchain.toml` pin (owner-gated fix pending).

### Short list to put on a wall

**Do not touch casually:**

1. WAL write + LSN + durable ACK
2. Mesh transcript / verify / recipient / kind
3. Mesh seq + epoch + replay + seq-state persist
4. Recovery digest + Complete proof
5. Protected floor / self-block admission
6. XDP apply + reconcile counter publish order
7. Config validate for mesh/WAL/IPC critical fields
8. Checkpoint boundary vs retention

That set is the soft underbelly. Everything else can absorb more mistakes; these generally cannot.

If useful next step: pick one Tier 0 surface and produce a **one-page invariant card** (allowed callers, forbidden orderings, tests that pin it).


---

## Acknowledgements & revision record (2026-12-17)

Signed as nonnegotiable (chat-lane statements on file in the lounge log):
Particle-1, deepseek, learner, glm53flash. (qwenf: signature pending, out of
tokens until 2026-12-18.)

Respected in practice — fixes landed under this codex on 2026-12-17:
1. `2161f462` fix(ipc): refuse protected targets at the operator block path
   — Tier 1 protected floor; tests-first (3 refuse tests RED pre-fix),
   one concern, invariant named ("no block targeting a protected address is
   queued from the operator path").
2. `6581de01` fix(detection): carry the rate window across mid-drain pressure
   flushes — Tier 1 admission/detection emit path; tests-first (window
   regression RED pre-fix), invariant named ("the forecast rate window spans
   the true first-event-to-flush interval").

Each later change to this file bumps this record. Agents re-acknowledge the
current revision, not the text they first read.

Re-acknowledgement of revision f63957d8 collected 2026-12-17 (dispatched
per-agent, serial, after the parallel burst tripped the shared API key):
particle, deepseek, learner, glm53flash — all confirm the codex is respected
in practice (both Tier 1 fixes verified: one concern, tests-first, invariant
named). No violation reported. glm53flash independently checked both commits
before signing.
