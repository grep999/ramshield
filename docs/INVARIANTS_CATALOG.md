# RamShield Canonical Invariant Catalogue

**Catalogue version:** 1  
**Source baseline:** `audit/report-2026-12-06` at `deba9cbf31582ead2f4b68c407af813c752be731`  
**Code baseline audited by the preceding report:** `33839b48feadeef663062736a1200b0a6c149851`  
**Purpose:** one stable, exhaustive register of the invariant statements currently specified by the 23 invariant-bearing documents.  
**Status:** specification inventory established; implementation conformance is **not** established by this catalogue.  
**Current stabilization baseline:** `master` at `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d` (2026-12-07).

> This catalogue consolidates the numbered local invariants in the module documents. It assigns stable IDs without changing their meaning. The system-wide requirements are grouped by their 12 sections in `GENERAL_ABOVE_MODULE_INVARIANTS.md`; those section IDs are included below. Each local entry retains its original module-local number so reviewers can navigate back to the source statement. A catalogue entry is not evidence that code satisfies it.

## 1. Status semantics

| Status | Meaning |
|---|---|
| `IMPLEMENTED` | Exact source path/function and a relevant reproducible test or equivalent evidence demonstrate the property on this baseline. |
| `VIOLATED` | Current source demonstrably breaks the property; record a reproducer and remediation. |
| `UNVERIFIED` | Requirement is stated, but source/test evidence is incomplete or has not been revalidated on this baseline. |
| `NOT_APPLICABLE` | The property does not apply to the explicitly identified build/runtime configuration; explain why. |

**Default status for this first catalogue:** `UNVERIFIED`, except for the 15 invariant IDs explicitly marked `VIOLATED` by the nine confirmed findings in §4. Do not promote an entry based on documentation presence, a successful build, or an unrelated test.

## 2. System-wide invariants

Owner: `docs/GENERAL_ABOVE_MODULE_INVARIANTS.md`. These 12 cross-cutting groups constrain every crate, binary, adapter and deployment path. Their detailed normative subclauses remain in that source document.

| ID | System-wide invariant group |
|---|---|
| SYS-001 | System identity and trust boundary: distinguish detection, durable decision, Store authority, XDP/SHM/mesh/BGP projections and actual protection posture. |
| SYS-002 | Authority and ownership: Store plus durable WAL history own local block lifecycle; enforcement is the single writer; projections cannot become competing authorities. |
| SYS-003 | Mutation lifecycle and result semantics: distinguish observed, validated, admitted, durable, authoritative, projected and reported states; failures and retries preserve truth. |
| SYS-004 | Identity and canonicalization: family-aware canonical network identity, collision resolution, validated CIDRs, explicit boundary semantics and stable ABI representation. |
| SYS-005 | Time and expiry: explicit units/clock domains, one effective expiry, bounded future timestamps and non-resettable logical deadlines. |
| SYS-006 | Boundedness: every externally influenced resource has an enforced bound; admission is atomic; eviction cannot silently erase security state. |
| SYS-007 | Concurrency and snapshots: linearization points, atomic check/insert, coherent snapshots, transactional restore, accurate counters and lock ordering. |
| SYS-008 | Persistence and replay: monotonic WAL frontiers, sync durability, non-regressing durable checkpoints, deterministic idempotent recovery and complete derived-state rebuild. |
| SYS-009 | Cross-module transition contracts: every producer/consumer handoff preserves authentication, validation, identity, boundedness, authority and result semantics. |
| SYS-010 | Failure and health: failures are surfaced at the correct severity; readiness reflects functioning protection; shutdown is bounded and orderly. |
| SYS-011 | Verification obligations: tests cover transitions, properties, concurrency, integration, recovery, fault injection and ABI parity on the exact reviewed head. |
| SYS-012 | Change control: changes to types, wire/storage formats, ABI, TTL, ownership and health update the owning contract and regression evidence. |

## 3. Module-local invariant register

Every row is an individual normative requirement. The ID is permanent; changing the wording or scope requires review rather than silently reusing the ID. `Source invariant` points to the original local number in the owning document.

### 3.1 BGP intelligence — `crates/ramshield-bgp-intel/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| BGI-001 | 1 | Observations, weights, confidence, posterior parameters and derived strain are finite and within declared ranges. | UNVERIFIED |
| BGI-002 | 2 | NaN and infinity are rejected before arithmetic or mutation. | UNVERIFIED |
| BGI-003 | 3 | Batch observation is atomic; an invalid later node cannot leave earlier nodes modified. | UNVERIFIED |
| BGI-004 | 4 | Field dimensions, node indices, edges and work are bounded. | UNVERIFIED |
| BGI-005 | 5 | A decision is deterministic for the same field/config/evidence snapshot. | UNVERIFIED |
| BGI-006 | 6 | A decision is not authorization; Intent binds exact target, scope, expiry and allowed action. | UNVERIFIED |
| BGI-007 | 7 | Prefix/ports are immutable after authorization; missing binding is not wildcard permission. | UNVERIFIED |
| BGI-008 | 8 | Fingerprint covers all security-relevant fields, including target, action parameters, efficacy, expiry and evidence identity. | UNVERIFIED |
| BGI-009 | 9 | Decision ID includes every field whose change materially changes the decision. | UNVERIFIED |
| BGI-010 | 10 | Expired intent cannot be reused or implicitly renewed. | UNVERIFIED |
| BGI-011 | 11 | This crate performs no BGP encoding, socket, FIFO, XDP, WAL or Store operation. | UNVERIFIED |

### 3.2 BGP — `crates/ramshield-bgp/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| BGP-001 | 1 | Parser follows RFC field ordering and checks all lengths before slicing or allocation. | UNVERIFIED |
| BGP-002 | 2 | UPDATE validation covers withdrawn routes, path attributes and announced NLRI. | UNVERIFIED |
| BGP-003 | 3 | Keepalive ticker is session-scoped and is not reset by unrelated inbound traffic. | UNVERIFIED |
| BGP-004 | 4 | Negotiated hold time zero disables the hold timer; pre-OPEN timeout remains separate. | UNVERIFIED |
| BGP-005 | 5 | One absolute deadline governs a logical message read; header/body/HMAC stages cannot each consume a fresh timeout. | UNVERIFIED |
| BGP-006 | 6 | FSM transitions are legal; malformed messages cannot partially update advertised state. | UNVERIFIED |
| BGP-007 | 7 | IPv4 RTBH announcement includes mandatory NEXT_HOP and valid attributes. | UNVERIFIED |
| BGP-008 | 8 | FlowSpec NLRI requires valid, nonempty match components. | UNVERIFIED |
| BGP-009 | 9 | FlowSpec component ordering, operators, prefixes and lengths follow protocol constraints. | UNVERIFIED |
| BGP-010 | 10 | Every emitted rule dimension is bound to authorized intent; missing prefix/port/protocol binding is rejection, not wildcard. | UNVERIFIED |
| BGP-011 | 11 | Target binding is immutable after authorization or cryptographically/fingerprint-bound. | UNVERIFIED |
| BGP-012 | 12 | FIFO/socket write is not peer acceptance; announced state advances only after configured speaker confirmation or is explicitly marked pending. | UNVERIFIED |
| BGP-013 | 13 | Withdraw/reconnect is idempotent; stale announced state cannot suppress retry. | UNVERIFIED |
| BGP-014 | 14 | Custom HMAC trailer is explicitly non-standard and is not represented as TCP-AO/MD5. | UNVERIFIED |
| BGP-015 | 15 | Targets, ASNs, communities, lengths and timers are policy-validated. | UNVERIFIED |

### 3.3 CGNAT shared-memory projection — `crates/ramshield-cgnat/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| CGN-001 | 1 | Rule identity is canonical and family-aware; a hash collision cannot overwrite a different prefix. | VIOLATED — same cross-family key collision. |
| CGN-002 | 2 | Hash is a lookup accelerator only; compare full identity or detect collision. | UNVERIFIED |
| CGN-003 | 3 | IPv4 and IPv6 occupy distinct key namespaces. | VIOLATED — namespaces are not disjoint. |
| CGN-004 | 4 | Tier/flags reflect actual classification; SHARED_INFRA is set only when traffic is actually shared infrastructure. | UNVERIFIED |
| CGN-005 | 5 | Expiry unit and clock domain are shared by Rust publisher and C consumer; epoch-ms writer requires epoch-ms reader. | UNVERIFIED |
| CGN-006 | 6 | Expired rules are absent; clock mismatch cannot make rules immortal. | UNVERIFIED |
| CGN-007 | 7 | ABI version, size, alignment, offsets, endian interpretation and capacity are verified on both sides. | UNVERIFIED |
| CGN-008 | 8 | Reset/migration never truncates a mapped file while compatible readers may access it; use coordinated/versioned replacement. | UNVERIFIED |
| CGN-009 | 9 | Seqlock writer publishes odd before payload and even after payload with release ordering; reader retries odd/change with matching acquire ordering. | UNVERIFIED |
| CGN-010 | 10 | Payload read is one coherent generation; no torn seed/metadata. | UNVERIFIED |
| CGN-011 | 11 | C prefix helper rejects prefix greater than family maximum; it never clamps. | UNVERIFIED |
| CGN-012 | 12 | SHM failure is visible; fallback is explicit; no false success. | UNVERIFIED |
| CGN-013 | 13 | Capacity/probe limits are bounded; full table cannot overwrite an unrelated rule. | UNVERIFIED |

### 3.4 Configuration — `crates/ramshield-config/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| CFG-001 | 1 | Effective config is file parse plus environment overrides plus validation of the final merged value. | UNVERIFIED |
| CFG-002 | 2 | Parse, override or validation failure returns an error; no partial config is published. | UNVERIFIED |
| CFG-003 | 3 | Public binds require corresponding authentication/security prerequisites. | UNVERIFIED |
| CFG-004 | 4 | Secret fields are redacted on output; redaction placeholder is rejected on input. | UNVERIFIED |
| CFG-005 | 5 | Every duration, count, capacity, prefix, worker count, queue, Argon2 cost and integer conversion has safe lower/upper bounds. | UNVERIFIED |
| CFG-006 | 6 | Cross-field dependencies are validated together; enabling a feature requires keys, roles, paths and compatible settings. | UNVERIFIED |
| CFG-007 | 7 | IPC key IDs are unique, key material is valid, and required roles resolve before listener start. | UNVERIFIED |
| CFG-008 | 8 | Unknown keys are rejected or surfaced; security typos cannot silently retain defaults. | UNVERIFIED |
| CFG-009 | 9 | Defaults are safe and documented. | UNVERIFIED |
| CFG-010 | 10 | Environment parsing is typed/fail-fast and cannot bypass validation. | UNVERIFIED |
| CFG-011 | 11 | ArcSwap publication is atomic, but components may have copied startup settings; reload applies live or reports restart-required. | UNVERIFIED |
| CFG-012 | 12 | Dashboard cannot claim runtime reconfiguration from ArcSwap store alone. | UNVERIFIED |

### 3.5 Detection — `crates/ramshield-detection/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| DET-001 | 1 | Detection emits typed intents only; it never writes Store/WAL/XDP. | UNVERIFIED |
| DET-002 | 2 | Every queue, worker buffer, pre-aggregation map, pending mitigation map and subnet batch is bounded. | UNVERIFIED |
| DET-003 | 3 | Capacity reservation and insertion are atomic; per-worker budgets are actually per-worker. | UNVERIFIED |
| DET-004 | 4 | Measurement interval integrates exactly once; last completed bucket and last flush timestamps are distinct. | UNVERIFIED |
| DET-005 | 5 | Empty flush does not advance or double-count an open measurement interval. | UNVERIFIED |
| DET-006 | 6 | Event time is validated; future samples cannot poison windows. | UNVERIFIED |
| DET-007 | 7 | Rate/threshold/time arithmetic is checked and config bounds prevent panic-abort. | UNVERIFIED |
| DET-008 | 8 | IPv4/IPv6 subnet identities are family-aware and collision-safe. | VIOLATED — cross-family collision remains possible in the family-tag XOR construction; see §4. |
| DET-009 | 9 | Bloom is advisory; it cannot manufacture a block or prove absence where security requires certainty. | UNVERIFIED |
| DET-010 | 10 | Relative threshold uses prior baseline; current sample cannot move its own threshold. | UNVERIFIED |
| DET-011 | 11 | Maturity/consecutive evidence gates precede mitigation. | UNVERIFIED |
| DET-012 | 12 | Cooldown/dedup reservation is committed only after queue admission; rejection rolls it back. | UNVERIFIED |
| DET-013 | 13 | CGNAT shared-infrastructure flag reflects classification, not a hardcoded true. | UNVERIFIED |
| DET-014 | 14 | SHM failure is visible and cannot claim successful publication. | UNVERIFIED |
| DET-015 | 15 | Worker shutdown is owned; final flush occurs or loss is explicitly reported. | UNVERIFIED |

### 3.6 Discovery — `crates/ramshield-discovery/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| DSC-001 | 1 | Only completed valid windows train persistent profiles. | UNVERIFIED |
| DSC-002 | 2 | Window IDs align to declared time unit and are bounded relative to trusted now. | UNVERIFIED |
| DSC-003 | 3 | Future windows cannot advance watermarks, prune valid history or reserve unsealable pending entries. | UNVERIFIED |
| DSC-004 | 4 | Batch, health and empty ingestion enforce the same future/alignment policy. | UNVERIFIED |
| DSC-005 | 5 | Retention and dedup share one monotonic frontier. | UNVERIFIED |
| DSC-006 | 6 | Metric/service/direction/cardinality dimensions are bounded. | UNVERIFIED |
| DSC-007 | 7 | Saturated estimators or insufficient clean observations return InsufficientData, never confident thresholds. | UNVERIFIED |
| DSC-008 | 8 | Profiles serialize and round-trip; map keys are representable by the chosen format. | UNVERIFIED |
| DSC-009 | 9 | A window update is atomic; an invalid later metric cannot leave earlier partial mutation. | UNVERIFIED |
| DSC-010 | 10 | Calendar transitions are complete; Overrun has an explicit completion/abort path. | UNVERIFIED |
| DSC-011 | 11 | Existing execution ID update is allowed at capacity. | UNVERIFIED |
| DSC-012 | 12 | Actual duration means elapsed duration as documented, not only overtime. | UNVERIFIED |
| DSC-013 | 13 | Window-end/hour/retention arithmetic is checked. | UNVERIFIED |
| DSC-014 | 14 | Discovery cannot emit enforcement commands or mutate Store/XDP. | UNVERIFIED |

### 3.7 Enforcement — `crates/ramshield-enforcement/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| ENF-001 | 1 | One coordinator serializes local block/unblock/CIDR lifecycle mutations. | UNVERIFIED |
| ENF-002 | 2 | Validate and admit before irreversible side effects. | UNVERIFIED |
| ENF-003 | 3 | Canonical effective TTL is calculated once and reused in WAL, Store, timer, mesh and XDP. | UNVERIFIED |
| ENF-004 | 4 | WAL/Store/TTL/projection ordering is explicit and recoverable. | UNVERIFIED |
| ENF-005 | 5 | WAL append followed by Store rejection is reconciliation-required, not a clean uncommitted failure. | UNVERIFIED |
| ENF-006 | 6 | Committed means authoritative Store plus required durability, not queue acceptance or XDP success. | UNVERIFIED |
| ENF-007 | 7 | Projection failure after commit is committed-but-projection-failed with retry/reconcile. | UNVERIFIED |
| ENF-008 | 8 | CIDR admission failure propagates; XDP cannot mask absent Store state. | UNVERIFIED |
| ENF-009 | 9 | Existing-key update differs from fresh admission at capacity. | UNVERIFIED |
| ENF-010 | 10 | Unblock has explicit local-only or durable replicated semantics; no-dot removal is not silently volatile. | UNVERIFIED |
| ENF-011 | 11 | Mesh result distinguishes Applied, AlreadyPresent and Rejected. | UNVERIFIED |
| ENF-012 | 12 | Rejected mesh mutation cannot be ACKed; WAL/CRDT divergence is reconciled. | UNVERIFIED |
| ENF-013 | 13 | prepare_unban and concurrent merge have a linearization barrier. | UNVERIFIED |
| ENF-014 | 14 | TTL expiry does not create permanent operator suppression unless explicitly requested. | UNVERIFIED |
| ENF-015 | 15 | Suppression state is bounded, lifecycle-managed and restored if authoritative. | UNVERIFIED |
| ENF-016 | 16 | XDP counters equal actual occupancy; v4/v6 are tracked according to separate map limits. | VIOLATED — enumeration failure is currently converted to zero occupancy; see §4. |
| ENF-017 | 17 | Map lookup error is not absence; reconcile updates counters on inserts/deletes and accepts exact-capacity correct state. | VIOLATED — map enumeration errors are swallowed as zero; see §4. |
| ENF-018 | 18 | Reconcile is idempotent and converges projection to Store. | UNVERIFIED |
| ENF-019 | 19 | Replay rebuilds counters, indexes and TTL schedule. | UNVERIFIED |
| ENF-020 | 20 | No synchronous mutex guard crosses await; shutdown drains/rejects deterministically. | UNVERIFIED |

### 3.8 Forecasting — `crates/ramshield-forecasting/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| FRC-001 | 1 | Forecast output is advisory; enforcement is the sole commit authority. | UNVERIFIED |
| FRC-002 | 2 | Samples carry timestamps/window identity or are drained into a known bounded window; stale samples cannot be reinterpreted as current. | UNVERIFIED |
| FRC-003 | 3 | Idle/stale guard cannot leave old un-timestamped samples queued for later combination. | UNVERIFIED |
| FRC-004 | 4 | Cooldown begins only after enforcement queue admits command. | UNVERIFIED |
| FRC-005 | 5 | Queue rejection rolls back cooldown/dedup reservation. | UNVERIFIED |
| FRC-006 | 6 | Capacity pressure cannot clear all active cooldowns; preserve unexpired entries or reject new candidate. | UNVERIFIED |
| FRC-007 | 7 | Confidence, horizon and score are finite, bounded and calibrated; NaN/Infinity cannot trigger mitigation. | UNVERIFIED |
| FRC-008 | 8 | Model arithmetic and sample count are checked/bounded. | UNVERIFIED |
| FRC-009 | 9 | Model state has explicit retention/reset and cannot grow without bound. | UNVERIFIED |
| FRC-010 | 10 | Worker enablement/reload semantics are explicit. | UNVERIFIED |

### 3.9 Mesh — `crates/ramshield-mesh/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| MSH-001 | 1 | Every block dot has stable origin/counter; tombstone causally names removed dots. | UNVERIFIED |
| MSH-002 | 2 | Merge is associative, commutative and idempotent for valid deltas. | UNVERIFIED |
| MSH-003 | 3 | Result distinguishes Applied, AlreadyPresent/NoChange and Rejected. | UNVERIFIED |
| MSH-004 | 4 | Wire, public merge and snapshot validation reject the same invalid identity/counter/expiry. | UNVERIFIED |
| MSH-005 | 5 | Existing-key updates are allowed at capacity if cardinality does not grow. | UNVERIFIED |
| MSH-006 | 6 | Combined live entries+tombstones capacity is enforced atomically in every insertion path. | UNVERIFIED |
| MSH-007 | 7 | Retained state fits maximum full-recovery snapshot/frame limits. | UNVERIFIED |
| MSH-008 | 8 | Tombstone GC has explicit peer membership/ack frontier and bounded offline-peer reset policy. | UNVERIFIED |
| MSH-009 | 9 | ACK is emitted only after receiver durably/authoritatively accepts state under protocol. | UNVERIFIED |
| MSH-010 | 10 | WAL append followed by rejected CRDT merge cannot be ACKed as applied; discrepancy is reconciled. | UNVERIFIED |
| MSH-011 | 11 | Unblock is causally complete against concurrent merges; enumeration/removal has a linearization point. | UNVERIFIED |
| MSH-012 | 12 | HLC values are bounded; max restored value cannot overflow the next epoch. | UNVERIFIED |
| MSH-013 | 13 | Sender/receiver recovery limits agree; every retained state is representable or compacted. | UNVERIFIED |
| MSH-014 | 14 | Authentication, replay, peer identity and message-size bounds are checked before merge. | UNVERIFIED |
| MSH-015 | 15 | Mesh failure is visible as degraded replication; local protection remains Store/enforcement. | UNVERIFIED |

### 3.10 Metrics — `crates/ramshield-metrics/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| MET-001 | 1 | Metrics never authorize/commit/unblock or alter a decision. | UNVERIFIED |
| MET-002 | 2 | Each counter has one documented meaning and increments exactly at that lifecycle stage. | UNVERIFIED |
| MET-003 | 3 | Attempted/admitted/committed/projected/failed/retried are distinct. | UNVERIFIED |
| MET-004 | 4 | Gauges derive from coherent current state; stale values are marked. | UNVERIFIED |
| MET-005 | 5 | Histories and label cardinality are bounded. | UNVERIFIED |
| MET-006 | 6 | Attacker IPs/error strings/reasons cannot create unbounded Prometheus series. | UNVERIFIED |
| MET-007 | 7 | HELP/TYPE/value escaping follows exposition grammar, including backslash/newline. | UNVERIFIED |
| MET-008 | 8 | Cache invalidation follows source mutation; freshness is explicit. | UNVERIFIED |
| MET-009 | 9 | Missing source is unavailable/unknown, not zero where zero implies healthy. | UNVERIFIED |
| MET-010 | 10 | Collection failure does not fail enforcement. | UNVERIFIED |
| MET-011 | 11 | XDP freshness is Engine-derived and identical in dashboard/Prometheus. | UNVERIFIED |
| MET-012 | 12 | Units and conversions are explicit and overflow-safe. | UNVERIFIED |

### 3.11 Protocol — `crates/ramshield-protocol/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| PRO-001 | 1 | Frame length is checked before allocation/indexing/deserialization; maximum applies while reading. | UNVERIFIED |
| PRO-002 | 2 | Decoder consumes exactly one frame and rejects truncation, trailing ambiguity and unsupported versions. | UNVERIFIED |
| PRO-003 | 3 | Length narrowing is checked. | UNVERIFIED |
| PRO-004 | 4 | MAC binds complete canonical bytes, version, key identity and relevant context. | UNVERIFIED |
| PRO-005 | 5 | HMAC comparison is constant-time. | UNVERIFIED |
| PRO-006 | 6 | Replay protection is mandatory in production verification; omission is not a normal public production path. | UNVERIFIED |
| PRO-007 | 7 | Nonce is recorded only after timestamp/skew and MAC succeed. | UNVERIFIED |
| PRO-008 | 8 | Replay state is bounded per key and globally; eviction cannot silently reopen an active replay window. | UNVERIFIED |
| PRO-009 | 9 | Clock unit and skew policy are explicit; invalid future timestamps reject. | UNVERIFIED |
| PRO-010 | 10 | Authentication failures do not leak secret-dependent detail. | UNVERIFIED |
| PRO-011 | 11 | Typed Request/Response preserves semantics; cryptographic validity is not operation authorization. | UNVERIFIED |
| PRO-012 | 12 | Protocol evolution is versioned and round-trip compatible. | UNVERIFIED |

### 3.12 Storage — `crates/ramshield-storage/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| STO-001 | 1 | blocked_count equals the count of records whose state is Blocked. | UNVERIFIED |
| STO-002 | 2 | blocked_set equals exactly the keys of blocked records. | UNVERIFIED |
| STO-003 | 3 | TTL index equals records with finite expiry and points to matching record generation/expiry. | UNVERIFIED |
| STO-004 | 4 | RAM accounting equals the documented live-entry/key/index model. | UNVERIFIED |
| STO-005 | 5 | Fresh insert admission is atomic; updating an existing record is not treated as fresh allocation. | UNVERIFIED |
| STO-006 | 6 | Active CIDR set and counter update through one path; restore cannot bypass the counter. | UNVERIFIED |
| STO-007 | 7 | Failed mutation leaves all primary/secondary structures unchanged. | UNVERIFIED |
| STO-008 | 8 | Expiry/unblock/remove/replace updates every index exactly once. | UNVERIFIED |
| STO-009 | 9 | Reads return coherent snapshots; callers cannot mutate authority through aliases. | UNVERIFIED |
| STO-010 | 10 | Store does not claim durability; WAL owns persistence. | UNVERIFIED |
| STO-011 | 11 | CIDR block query is explicit; per-IP record absence does not imply not blocked by CIDR. | UNVERIFIED |
| STO-012 | 12 | Snapshot restore is all-or-nothing or staged off-line. | UNVERIFIED |

### 3.13 Shared types — `crates/ramshield-types/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| TYP-001 | 1 | IpNetwork is canonical: valid family/prefix, normalized host bits, and equality/hash/order describe the same identity. | UNVERIFIED |
| TYP-002 | 2 | IPv4 and IPv6 never alias because of equal numeric encodings or hashes. | UNVERIFIED |
| TYP-003 | 3 | /0, /32 and /128 are explicit; /0 has zero prefix bytes and cannot alias /8 or /120. | UNVERIFIED |
| TYP-004 | 4 | Invalid prefix lengths error; they are never clamped and cannot underflow shifts. | UNVERIFIED |
| TYP-005 | 5 | Display and serialization round-trip to the same canonical network. | UNVERIFIED |
| TYP-006 | 6 | Events carry observation facts, not implicit authorization. | UNVERIFIED |
| TYP-007 | 7 | Commands preserve target, family, reason, source and TTL semantics without lossy conversion. | UNVERIFIED |
| TYP-008 | 8 | Zero, absent and permanent TTL are distinct. | UNVERIFIED |
| TYP-009 | 9 | Serialized enum changes require compatibility review. | UNVERIFIED |
| TYP-010 | 10 | Public constructors validate; unchecked constructors remain private. | UNVERIFIED |

### 3.14 XDP loader and BPF — `crates/ramshield-xdp/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| XDP-001 | 1 | Maps project Store desired state; they are not an independent detector. | UNVERIFIED |
| XDP-002 | 2 | Known blocked unexpired key yields DROP; expired/unknown/malformed/unsupported yields PASS, except explicit separate autonomous policy. | UNVERIFIED |
| XDP-003 | 3 | Parsing bounds-checks Ethernet/VLAN, IPv4/IPv6 extensions, fragmentation and transport headers. | UNVERIFIED |
| XDP-004 | 4 | Non-first fragments are classified consistently with autonomous budgets; protocol-specific limits cannot be bypassed by fragment shape. | UNVERIFIED |
| XDP-005 | 5 | v4/v6 capacity counters match independent map limits. | UNVERIFIED |
| XDP-006 | 6 | Resident counters equal actual map occupancy after boot/update/refresh/delete/eviction/reconcile. | VIOLATED — enumeration failure is collapsed to zero. |
| XDP-007 | 7 | Counter increments only on a new resident key; refresh is not new admission. | UNVERIFIED |
| XDP-008 | 8 | Lookup error is not a missing key; propagate map errors. | VIOLATED — map enumeration error is swallowed as zero. |
| XDP-009 | 9 | Reconcile is idempotent, updates counters and accepts exact-capacity correct map. | UNVERIFIED |
| XDP-010 | 10 | LRU eviction is expected; userspace desired state survives and periodic reconcile repairs it. | UNVERIFIED |
| XDP-011 | 11 | Attach/config failure follows fallback policy and is visible in readiness. | UNVERIFIED |
| XDP-012 | 12 | BPF/userspace map layouts and widths are identical. | UNVERIFIED |
| XDP-013 | 13 | Per-CPU budgets are truly per CPU; widths are not truncated. | UNVERIFIED |
| XDP-014 | 14 | Packet parser never reads beyond data_end and uses verifier-safe bounded loops/arithmetic. | UNVERIFIED |
| XDP-015 | 15 | Apply success means map operation success, not universal instantaneous observation. | UNVERIFIED |

### 3.15 WAL — `crates/ramwal/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| WAL-001 | 1 | LSNs strictly increase; exhaustion returns error, never wraps, saturates into duplicate or panics. | UNVERIFIED |
| WAL-002 | 2 | Recovery accepts only complete frames with valid lengths/checksums/sequence metadata. | UNVERIFIED |
| WAL-003 | 3 | Torn trailing writes differ from middle-of-log corruption. | UNVERIFIED |
| WAL-004 | 4 | LSN continuity is checked across segment boundaries. | UNVERIFIED |
| WAL-005 | 5 | written_lsn >= durable_lsn >= checkpoint_lsn under documented frontier semantics. | UNVERIFIED |
| WAL-006 | 6 | Successful sync makes all covered appends durable. | UNVERIFIED |
| WAL-007 | 7 | Checkpoint cannot exceed durable/current LSN or regress. | UNVERIFIED |
| WAL-008 | 8 | Segment deletion occurs only after a durable checkpoint makes the segment unnecessary. | UNVERIFIED |
| WAL-009 | 9 | Page API has a hard maximum independent of caller limit; pagination cannot hide gaps/duplicates. | UNVERIFIED |
| WAL-010 | 10 | Recovery memory is bounded; a long-lived handle does not retain full decoded history unnecessarily. | UNVERIFIED |
| WAL-011 | 11 | Offsets, lengths and file sizes use checked arithmetic. | UNVERIFIED |
| WAL-012 | 12 | Corruption never silently yields plausible incomplete security history. | UNVERIFIED |

### 3.16 Dashboard — `src/dashboard/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| DSH-001 | 1 | Views are projections; reads do not mutate Store/dataplane. | UNVERIFIED |
| DSH-002 | 2 | Admin routes require a valid session and operation authorization. | UNVERIFIED |
| DSH-003 | 3 | CSRF compares complete origin: scheme, host and effective port. | UNVERIFIED |
| DSH-004 | 4 | Proxy headers are trusted only from configured trusted proxies. | UNVERIFIED |
| DSH-005 | 5 | Body size is limited before deserialization; password length is limited before Argon2. | UNVERIFIED |
| DSH-006 | 6 | Argon2 concurrency, memory, iterations, parallelism and PHC parameters have hard ceilings and bounded waiters. | UNVERIFIED |
| DSH-007 | 7 | Lockout eviction cannot erase an active source lockout under attacker churn. | UNVERIFIED |
| DSH-008 | 8 | Session TTL is finite and cookie policy is consistent. | UNVERIFIED |
| DSH-009 | 9 | Public health reveals minimum liveness/readiness only; detailed protection posture is not public by default. | UNVERIFIED |
| DSH-010 | 10 | Config read redacts secrets; config write rejects placeholder. | UNVERIFIED |
| DSH-011 | 11 | Config mutation validates candidate and reports live-applied vs restart-required; ArcSwap alone is not runtime apply. | UNVERIFIED |
| DSH-012 | 12 | Manual commands use bounded enforcement queue and report queued vs committed vs projected. | UNVERIFIED |
| DSH-013 | 13 | Dashboard and Prometheus share Engine-derived XDP freshness/health. | UNVERIFIED |
| DSH-014 | 14 | History/stream resources are bounded. | UNVERIFIED |

### 3.17 Engine — `src/engine/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| ENG-001 | 1 | Startup order is validate config -> WAL open/recovery -> snapshot restore -> Store reconstruction -> projections -> bounded channels -> workers -> listeners. | UNVERIFIED |
| ENG-002 | 2 | Ready only after mandatory components initialize and handshake. | UNVERIFIED |
| ENG-003 | 3 | Process alive is not ready; failure never starts with empty reconstructed security state. | UNVERIFIED |
| ENG-004 | 4 | WAL recovery failure is fatal unless explicit volatile fallback is enabled and durability loss is visible. | UNVERIFIED |
| ENG-005 | 5 | Snapshot restore is transactional; failed restore cannot leave partial state before replay. | UNVERIFIED |
| ENG-006 | 6 | Snapshot LSN is durable; replay starts strictly after it; derived indexes/counters are rebuilt. | UNVERIFIED |
| ENG-007 | 7 | Checkpoint barrier coordinates snapshot and mutation; no synchronous guard crosses await. | UNVERIFIED |
| ENG-008 | 8 | Enforcement actor runs independently; boot cannot inline-await and starve other services. | UNVERIFIED |
| ENG-009 | 9 | Worker handles are owned, stopped/joined boundedly; final flush is explicit. | UNVERIFIED |
| ENG-010 | 10 | Detection/Engine channel capacities agree at startup. | UNVERIFIED |
| ENG-011 | 11 | Native budgets reflect per-worker/global semantics and preserve width. | UNVERIFIED |
| ENG-012 | 12 | Native capture is observation, not enforcement; failure changes health per policy. | UNVERIFIED |
| ENG-013 | 13 | XDP active means attached/usable, not configured/constructed. | UNVERIFIED |
| ENG-014 | 14 | FIFO write, BGP send and peer route acceptance are separate states. | UNVERIFIED |
| ENG-015 | 15 | SYNPROXY enable/disable reconciles actual kernel rules including stale state after crash. | UNVERIFIED |
| ENG-016 | 16 | Dashboard snapshot is read-only. | UNVERIFIED |
| ENG-017 | 17 | Shutdown stops admission, drains/rejects queues, joins workers, persists required state and releases kernel resources. | UNVERIFIED |
| ENG-018 | 18 | Startup/shutdown are idempotent or explicitly one-shot. | UNVERIFIED |

### 3.18 IPC server — `src/ipc/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| IPC-001 | 1 | Listener starts only after final config validation and key-role resolution. | UNVERIFIED |
| IPC-002 | 2 | Connection has bounded frame size, total bytes, rate, concurrency and idle/absolute deadlines. | UNVERIFIED |
| IPC-003 | 3 | Every frame, including subsequent frames, has an absolute assembly deadline; trickle bytes cannot reset total deadline. | UNVERIFIED |
| IPC-004 | 4 | Max line length is enforced while reading, before unbounded growth. | UNVERIFIED |
| IPC-005 | 5 | Authentication/replay completes before privileged handling. | UNVERIFIED |
| IPC-006 | 6 | Key role is checked against operation class; valid MAC is not authorization. | UNVERIFIED |
| IPC-007 | 7 | Every visited batch item consumes batch budget, including shed/ignored/rejected items. | UNVERIFIED |
| IPC-008 | 8 | Queue full is explicit rejection; no cooldown/partial success. | UNVERIFIED |
| IPC-009 | 9 | Handler validates semantic fields before creating ConnectionEvent/EnforceCommand. | UNVERIFIED |
| IPC-010 | 10 | Errors are bounded and secret-safe. | UNVERIFIED |
| IPC-011 | 11 | Shutdown stops accepts and closes active connections within grace. | UNVERIFIED |

### 3.19 CLI client — `docs/runtime/CLI_INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| CLI-001 | 1 | Use documented protocol version, framing, authentication and replay. | UNVERIFIED |
| CLI-002 | 2 | Local validation improves UX; server validation remains authoritative. | UNVERIFIED |
| CLI-003 | 3 | Secrets come from protected sources and are never echoed/logged or placed in argv where avoidable. | UNVERIFIED |
| CLI-004 | 4 | Timeouts and response sizes are bounded. | UNVERIFIED |
| CLI-005 | 5 | Client timeout is unknown outcome, not proof of no commit; retry is idempotent or carries request identity. | UNVERIFIED |
| CLI-006 | 6 | Output distinguishes accepted, queued, committed and projected. | UNVERIFIED |
| CLI-007 | 7 | Exit status accurately represents server response and transport ambiguity. | UNVERIFIED |

### 3.20 Doctor / diagnostics — `docs/runtime/DOCTOR_INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| DOC-001 | 1 | Read-only checks never modify firewall, XDP, WAL, config or Store. | UNVERIFIED |
| DOC-002 | 2 | Each check distinguishes pass/fail/warning/not-applicable; unknown is not pass. | UNVERIFIED |
| DOC-003 | 3 | Report actual runtime state, not config intent. | UNVERIFIED |
| DOC-004 | 4 | Redact secrets and sensitive paths. | UNVERIFIED |
| DOC-005 | 5 | External commands use fixed argument arrays, bounded timeout and output. | UNVERIFIED |
| DOC-006 | 6 | Suggestions are distinct from automatic remediation. | UNVERIFIED |
| DOC-007 | 7 | Health conclusions follow Engine protection-state semantics. | UNVERIFIED |

### 3.21 Process entrypoint — `docs/runtime/MAIN_INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| ENT-001 | 1 | Resolve arguments/config path before services. | UNVERIFIED |
| ENT-002 | 2 | Load, merge and validate final config before listeners or privileged integrations. | UNVERIFIED |
| ENT-003 | 3 | Do not serve until Engine startup handshake succeeds. | UNVERIFIED |
| ENT-004 | 4 | Startup errors are visible and non-zero; no silent empty-state startup. | UNVERIFIED |
| ENT-005 | 5 | Signals converge on one shutdown path. | UNVERIFIED |
| ENT-006 | 6 | Shutdown is bounded and joins Engine/workers; no blind sleep instead of lifecycle synchronization. | UNVERIFIED |
| ENT-007 | 7 | Exit status reflects startup/runtime failure. | UNVERIFIED |
| ENT-008 | 8 | Process privileges/systemd sandbox permit configured XDP/SYNPROXY operations. | UNVERIFIED |
| ENT-009 | 9 | Never log secrets. | UNVERIFIED |
| ENT-010 | 10 | Entrypoint never mutates Store/XDP. | UNVERIFIED |

### 3.22 Operations, deployment, release and supply chain

**Scope inspected:** `scripts/install.sh`, `scripts/install_simple.sh`, `scripts/upgrade_qualification.sh`, `scripts/rollback_drill.sh`, `scripts/verify_release.sh`, `scripts/verify_feature_pack.sh`, `.github/workflows/release.yml`, `Cargo.toml`, `docker/Dockerfile`, `Containerfile`, `deploy/systemd/ramshield.service`, `deploy/k8s/daemonset.yaml`, `deploy/k8s/rbac.yaml`, `deploy/k8s/networkpolicy.yaml`, and `deploy/k8s/configmap-node.yaml`.

These operational requirements extend the 22 existing module/runtime/system specifications. They are assigned here because the repository contains deployment, release and automation code that can invalidate otherwise-correct runtime guarantees.

| ID | Source area | Normative statement | Initial status |
|---|---|---|---|
| OPS-001 | Release identity | A production release has one canonical semantic version shared by Cargo, tags, Debian metadata, container tags, manifests and installer artifact names. | UNVERIFIED |
| OPS-002 | Release artifacts | Production binary archives are checksum-verified and cryptographically signed against an expected workflow identity before installation. | UNVERIFIED |
| OPS-003 | Baseline configuration | A security-sensitive baseline config distributed separately from signed binaries is independently authenticated by signature or a pinned digest bound to the release. | VIOLATED — release workflow publishes the config asset without signing it; primary installer explicitly notes it is outside archive checksum/Sigstore verification. |
| OPS-004 | Quick-start installer | Every installer path requires an explicitly pinned release and verifies artifact checksum/signature before extracting or installing; no implicit latest-release install is allowed for privileged production installation. | VIOLATED — `install_simple.sh` resolves latest release (with fallback) and downloads the archive without checksum or signature verification. |
| OPS-005 | Rollback installer | Rollback uses the same artifact-authenticity policy as forward installation; a checksum downloaded from the same origin is not treated as an independent signature. | VIOLATED — `rollback_drill.sh` verifies only the downloaded checksum sidecar. |
| OPS-006 | Container images | All builder, runtime, init and sidecar images are pinned by immutable digest or an equivalently enforced immutable provenance reference; mutable tags alone are insufficient. | VIOLATED — Docker/Containerfile and Kubernetes init/container images use tags rather than immutable digests. |
| OPS-007 | CI supply chain | Third-party GitHub Actions are pinned to immutable commit SHAs or controlled through an equivalent centrally enforced policy. | VIOLATED — release workflow references actions by movable version tags (for example `@v4`, `@v2`, `@v3.8.1`). |
| OPS-008 | Build toolchain | Rust toolchain, cross-linkers, BPF toolchain and downloaded build tools have explicit versions and verified provenance/integrity. | VIOLATED — release workflow downloads bpf-linker over HTTPS without verifying a checksum/signature. |
| OPS-009 | Feature graph | Default, full, xdp, mesh and bgp feature combinations have documented capability boundaries; release claims match the exact compiled feature set and actual runtime wiring. | UNVERIFIED |
| OPS-010 | Release build | Release binaries are built from the tagged source with locked dependencies and the same feature set that the installer/runtime contract expects. | UNVERIFIED |
| OPS-011 | Release provenance | Every published binary has an SBOM and build provenance tied to the exact source revision and build workflow. | UNVERIFIED |
| OPS-012 | Systemd privilege | The service runs as a dedicated non-root identity with only the capabilities and filesystem write paths required by enabled features. | UNVERIFIED |
| OPS-013 | Capability parity | Installer-generated systemd units, checked-in systemd units, Docker runtime guidance and Kubernetes security contexts grant compatible, least-privilege capabilities for the selected deployment mode. | UNVERIFIED |
| OPS-014 | WAL persistence | Production deployment mounts WAL/checkpoint storage persistently with correct ownership, permissions and crash-durability semantics; ephemeral storage is never silently presented as durable. | UNVERIFIED |
| OPS-015 | Secret delivery | IPC keys, dashboard credentials and other secrets are delivered through protected secret mechanisms, not ConfigMaps, image layers, command arguments or logs. | UNVERIFIED |
| OPS-016 | Kubernetes control plane | Privileged IPC is restricted to explicitly authorized in-cluster clients; dashboard exposure is separately controlled and documented. | UNVERIFIED |
| OPS-017 | Kubernetes readiness | Liveness and readiness probes reflect actual daemon lifecycle and protection readiness, not merely process existence or a listener bound before recovery. | UNVERIFIED |
| OPS-018 | Host-path ownership | Any privileged initContainer that changes hostPath ownership is restricted to the exact RamShield state directory, bounded in work, and cannot traverse unrelated host data. | UNVERIFIED |
| OPS-019 | Ansible idempotence | Re-running deployment/qualification playbooks converges to the same intended state without duplicate rules, destructive resets or hidden host-wide side effects. | UNVERIFIED |
| OPS-020 | Deployment parity | ConfigMaps, systemd units, container entrypoints, Ansible variables and installer-generated configuration agree on ports, paths, feature modes, resource limits and security prerequisites. | UNVERIFIED |
| OPS-021 | Installer transaction | Installer stages and validates artifacts before replacing a live binary; failure preserves the previous working binary/config/state or has a documented rollback path. | UNVERIFIED |
| OPS-022 | Temporary paths | Installer/daemon use of temporary directories is compatible with systemd `PrivateTmp`; authoritative WAL or recovery data never depends on a private ephemeral /tmp path. | UNVERIFIED |
| OPS-023 | Installer secret hygiene | Generated credentials are high-entropy, unique, written with restrictive permissions and never emitted to logs, process arguments or CI output. | UNVERIFIED |
| OPS-024 | Script safety | Operational scripts validate arguments, quote paths, bound network/process waits, scope destructive operations, preserve failure evidence and clean up only resources they created. | UNVERIFIED |
| OPS-025 | Upgrade/rollback compatibility | Qualification demonstrates old-to-new and new-to-old recovery against real persisted WAL/snapshot state, including schema/ABI migration and failure interruption. | UNVERIFIED |
| OPS-026 | CI coverage | Required CI executes formatting, lint, workspace tests, feature matrix, BPF build/verifier, ABI checks and relevant integration gates on the exact candidate SHA. | UNVERIFIED |
| OPS-027 | Gate semantics | A skipped, cancelled, unavailable or non-applicable gate is not silently treated as a passing gate; release promotion requires explicit successful evidence. | UNVERIFIED |
| OPS-028 | Config deployment | Every shipped config is parsed and validated by the exact target binary/version; unknown/security-sensitive fields cannot silently fall back to defaults. | UNVERIFIED |
| OPS-029 | Release sidecars | Checksums, signatures, certificates, SBOM and provenance are published atomically and refer to the same exact release artifacts. | VIOLATED — the separately published baseline config has no matching signature/digest sidecar. |
| OPS-030 | Package consistency | Debian/package metadata, service unit, config paths, binary paths, user/group ownership and upgrade scripts agree with the release version and installation layout. | UNVERIFIED |
| OPS-031 | Verification scripts | Every committed structural/qualification gate references paths and contracts present on the same baseline; a stale path or contradictory assertion must fail CI review before the script is treated as evidence. | VIOLATED — `verify_feature_pack.sh` references missing `src/engine/waf.rs` and requires `ProtectKernelTunables=false` while the checked-in service sets it to true. |

### 3.23 Root library facade — `src/INVARIANTS.md`

| ID | Source invariant | Normative statement | Initial status |
|---|---:|---|---|
| LIB-001 | 1 | Public domain types and engines are re-exports of their owning workspace crates; the facade does not define competing representations or duplicate authoritative state. | UNVERIFIED |
| LIB-002 | 2 | Re-exported APIs preserve the owning crate's feature/availability contract; the facade does not imply optional integrations are active merely because a type is re-exported. | UNVERIFIED |
| LIB-003 | 3 | The panic hook is installed deliberately at process startup, before worker/listener creation, and is not repeatedly replaced during runtime. | UNVERIFIED |
| LIB-004 | 4 | Panic formatting is best-effort and must not itself panic; timestamp formatting is UTC RFC 3339 and handles the supported Unix timestamp range without unchecked overflow. | UNVERIFIED |
| LIB-005 | 5 | Panic diagnostics must not disclose secrets, authentication material or sensitive configuration values; payloads are untrusted diagnostic input. | UNVERIFIED |
| LIB-006 | 6 | Facade-level utility functions do not mutate Store, WAL, enforcement or dataplane state. | UNVERIFIED |

## 4. Confirmed findings on the code baseline

These are source findings already identified during review of the exact code baseline `33839b48feadeef663062736a1200b0a6c149851`. They are intentionally narrow; this is not a claim that the rest of the catalogue has been verified.

| Finding | Invariant IDs | Evidence / reason | Required closure |
|---|---|---|---|
| F-INV-001 — cross-family SHM key collision | DET-008, CGN-001, CGN-003 | The IPv6 key path XORs a family marker into the upper 64-bit prefix and then feeds the result to the same 64-bit mixing function as IPv4. An IPv6 prefix can contain the corresponding XORed IPv4 packed value, producing identical mixer input. The tests establish IPv6-side injectivity/nonzero output, not disjointness between families. | Use an identity representation with a proven disjoint namespace or compare full family+prefix identity after hashing. Add adversarial cross-family collision vectors and C/Rust parity tests. |
| F-INV-002 — XDP occupancy observation error is treated as empty | ENF-016, ENF-017, XDP-006, XDP-008 | Reconciliation assigns map-enumeration results using `.unwrap_or(0)`. An enumeration error is therefore converted to zero residents, violating the contract that map error is not absence and allowing counters to diverge from actual occupancy. | Propagate/retain an explicit unknown/error state; do not overwrite last-known-good counters with zero on failed enumeration. Add injected map-enumeration failure tests. |
| F-INV-003 — unauthenticated quick-start installation | OPS-004 | `scripts/install_simple.sh` resolves the latest release (or a hard-coded fallback) and downloads the archive without checksum/signature verification before installing it. | Require an explicit version and verify the same signed release archive/identity as the primary installer before extraction. |
| F-INV-004 — unsigned baseline configuration asset | OPS-003, OPS-029 | `scripts/install.sh` verifies the archive signature but downloads `config.baseline.toml` as a separate asset over HTTPS only; its own comment acknowledges it is outside the archive checksum/Sigstore check. `.github/workflows/release.yml` publishes that config asset without a signature sidecar. | Sign the config asset or bind its digest into a signed release manifest; installer verifies before use. |
| F-INV-005 — rollback authenticity weaker than forward install | OPS-005 | `scripts/rollback_drill.sh` downloads a checksum sidecar and validates bytes, but does not verify a release signature/provenance. | Reuse the primary installer's Sigstore identity verification for rollback artifacts. |
| F-INV-006 — mutable container base/init images | OPS-006 | `docker/Dockerfile`, `Containerfile` and `deploy/k8s/daemonset.yaml` refer to base/init/runtime images by tags, not immutable digests. | Pin digests and update them through a controlled dependency process with provenance checks. |
| F-INV-007 — CI actions are not immutable-pinned | OPS-007 | `.github/workflows/release.yml` uses third-party actions by version tags rather than full commit SHAs. | Pin each action to a reviewed full commit SHA and document update provenance. |
| F-INV-008 — unverified BPF linker download | OPS-008 | `.github/workflows/release.yml` downloads the bpf-linker release archive over HTTPS and extracts it without validating a published checksum or signature. | Pin the exact artifact digest or verify a signed release attestation before installing the linker. |
| F-INV-009 — stale feature-pack verification gate | OPS-031 | `scripts/verify_feature_pack.sh` checks for `src/engine/waf.rs`, which is absent from the complete recursive tree at the reviewed SHA, and requires `ProtectKernelTunables=false` while `deploy/systemd/ramshield.service` declares `ProtectKernelTunables=true`. The structural gate therefore fails against this baseline before its later checks. | Update the gate to the actual source layout and intended systemd contract; execute it in CI on the exact candidate SHA. |

### Previously reported carry-forward findings

The following findings are not automatically treated as current violations. They remain open verification tasks until each is traced on this baseline:

- CF-01 — Storage/detection subnet identity family collision.
- CF-02 — WAL append followed by Store mutation failure and reconciliation.
- CF-03 — XDP resident counter reconstruction.
- CF-04 — Mesh combined live-entry/tombstone capacity.
- CF-05 — Mesh authenticated peer identity bound to CRDT origin.
- CF-06 — BGP FlowSpec intent target binding.
- CF-07 — Discovery future-window validation consistency.
- CF-08 — Engine startup ordering relative to WAL recovery and dataplane activation.
- CF-09 — Configuration unknown-field rejection.
- CF-10 — IPC replay-store capacity versus legitimate traffic.
- CF-11 — Absolute deadline for every IPC frame, including subsequent frames.
- CF-12 — TPACKET_V3 descriptor/packet length relationships.
- CF-13 — CGNAT zero key and empty-slot sentinel interaction.
- CF-14 — Feature graph versus actual production runtime wiring.
- CF-15 — Installer baseline-config integrity/provenance.

## 4A. Current-master stabilization findings (2026-12-07)

**Reviewed code baseline:** `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This section is the current-baseline status overlay. The `Initial status` cells in §3 remain the original catalogue's historical starting point; current classifications are only those explicitly listed in this overlay. All other IDs remain UNVERIFIED on this baseline.

| Finding | Invariant IDs | Current source evidence | Required stabilization |
|---|---|---|---|
| F-INV-010 — IPv6 prefix identity is lossy | DET-008, CGN-001, CGN-002 | `crates/ramshield-detection/src/subnet_scan.rs:314-330` applies `prefix | 0x0000_0000_0001_0000`. Distinct prefixes `0x2001_0db8_0000_0000` and `0x2001_0db8_0001_0000` become the same preimage and therefore the same SplitMix64 output. The current test at `subnet_scan.rs:357+` compares vectors that do not differ at bit 16. Separately, `crates/ramshield-cgnat/src/shm.rs:37,311-338` stores and compares only `client_hash: u64`, not the canonical prefix identity. | Do not call a 64-bit hash collision-free identity. Preserve full family+prefix identity through the SHM lookup/slot contract, or explicitly narrow and validate the supported identity domain. Add the exact bit-16 alias regression and collision-resolution tests. Any ABI change must update C/Rust layout assertions and reader/writer parity together. |
| Cross-family namespace separation | IMPLEMENTED (narrow claim only) | CGN-003 | IPv4 packed inputs have bits 8–31 clear; IPv6 tagging sets bit 16. The same bijective SplitMix64 finalizer preserves disjointness. This does not prove injectivity within IPv6 or make the 64-bit hash a collision-free identity. |
| F-INV-011 — XDP lookup errors are treated as absence | ENF-017, XDP-008 | `crates/ramshield-enforcement/src/xdp.rs:689-691` uses `m.get(&key, 0).is_ok()` and `unwrap_or(false)`; permission, map and operational errors all become `existed = false`. | Distinguish genuine key absence from every other map error; propagate unexpected errors without consuming or corrupting resident accounting. Add fault-injected lookup tests. |
| F-INV-012 — XDP reconciliation is not atomic and does not compile | ENF-016, XDP-006 | `xdp.rs:937-945` assigns `resident_v4` before IPv6 enumeration completes, so a later IPv6 error leaves mixed-generation counters. The iterator is consumed as `(k, _)` although Aya yields fallible iterator items; current CI reports a type mismatch. | Enumerate both families into local values with fallible iteration; publish both counters only after both enumerations succeed. Add partial-failure tests proving last-known-good counters remain unchanged. |
| F-INV-013 — durable mesh WAL record can be reported as uncommitted | SYS-003, ENF-005, ENF-006, MSH-010, FLOW-008 | `crates/ramshield-enforcement/src/service/enforce.rs:601-615` sync-appends the mesh WAL record before CRDT merge. On merge rejection it returns an `EnforceResult` with `committed: false`, although the durable record remains. The enclosing API returns `Result<EnforceResult, EnforcementError>`, and this branch also returns the bare value, producing a compile-time type mismatch. | Represent the state as reconciliation-required/durable-pending, never as clean uncommitted failure. Prove replay repairs the WAL/CRDT discrepancy and that no ACK/cursor advances before authoritative acceptance. Fix the return type without weakening the durability contract. |
| F-INV-014 — review gate can report success after a failed check | OPS-027 | `scripts/review_pipeline.sh:20` sets `FAIL=1` inside `run`; line 60 invokes `run ... | tee`, placing the function in a subshell. The function's final assignment returns success, so the parent `FAIL` remains unchanged. The child `bash -c` also references `$ROOT` although `ROOT` is not exported. | Remove the pipeline around the stateful function (or explicitly propagate its status), pass the repository root as an argument/environment value, and add a negative-control test proving a deliberately failing gate makes the script exit nonzero. |
| F-INV-015 — quick-start installer installs an unverified binary | OPS-004 | `scripts/install_simple.sh:64` downloads the release archive over HTTPS and extracts/installs it without verifying a checksum, signature or provenance. | Make the quick-start path verify the exact artifact identity before extraction, or prevent it from performing privileged installation. Add tampered-artifact and wrong-version negative tests. |

### Historical finding reconciliation

- Historical F-INV-001 described a cross-family collision in the former XOR marker. On this baseline, the bit-16 tag does make IPv4 and IPv6 **pre-mixer input domains disjoint**; the common SplitMix64 finalizer preserves that cross-family separation. The old test's claimed XOR arithmetic is nevertheless incorrect: `0x0018_0000_0000_0000 ^ 0x0006_0000_0000_0000 = 0x001e_0000_0000_0000`, not `0x0618_0000_0000_0000`. The current replacement has a different defect, recorded as F-INV-010: it loses one bit of IPv6 prefix identity.
- Historical F-INV-002 described reconciliation converting enumeration errors to zero. The current source changed that path to `?`, so that exact failure mode is no longer present. It is not a complete fix: fallible iterator items are destructured incorrectly, counters are published non-atomically, and `apply_block` still treats lookup errors as absence (F-INV-011/F-INV-012).
- The current exact-SHA CI run records 1,084 core-only tests passed, 0 failed, 15 ignored. Full workspace compilation, all-features compilation, Clippy, formatting, XDP smoke and subnet stress do not pass. These results are evidence about the build gates, not blanket status evidence for the 329 invariants.

## 5. Cross-module transition inventory

These are mandatory integration boundaries. Each transition must be verified end-to-end, not inferred from isolated unit tests.

| ID | Producer -> consumer | Required proof |
|---|---|---|
| FLOW-001 | Config -> Engine/services | Final merged config validated once; each consumer receives intended values; restart-required settings are not misreported as live. |
| FLOW-002 | Native/TPACKET -> detection | Descriptor bounds, packet lengths, direction/protocol identity, worker budgets and loss accounting preserved. |
| FLOW-003 | XDP -> detection/metrics | Packet observations remain distinct from enforcement verdicts; parser failures and counters have explicit semantics. |
| FLOW-004 | IPC protocol -> IPC handler | Bounded frame, version, authentication, replay and role authorization precede typed handler dispatch. |
| FLOW-005 | Detection -> enforcement queue | Typed evidence-backed command; queue admission is bounded; failed handoff rolls back dedup/cooldown reservation. |
| FLOW-006 | Forecasting -> enforcement queue | Forecast remains advisory; dispatch reservation commits only after queue admission. |
| FLOW-007 | BGP intelligence -> BGP adapter | Intent fingerprint and exact target/rule dimensions revalidated at use time. |
| FLOW-008 | Enforcement -> WAL -> Store | Durable record, authoritative mutation, failure/reconciliation and result vocabulary agree under every partial-failure point. |
| FLOW-009 | Store -> XDP | Canonical key, map operation, capacity, map errors, eviction and periodic reconciliation preserve projection truth. |
| FLOW-010 | Detection -> CGNAT SHM -> C reader | Family-aware identity, key sentinel, ABI layout/version, memory ordering and clock/expiry semantics agree. |
| FLOW-011 | Enforcement -> Mesh transport/CRDT | Causal mutation, authenticated origin, durable acceptance, ACK cursor and local reconciliation agree. |
| FLOW-012 | Snapshot -> WAL recovery -> Store | Snapshot barrier/LSN and replay tail reconstruct exactly the uninterrupted authoritative state. |
| FLOW-013 | Engine -> Dashboard/Prometheus/Doctor | One authoritative runtime-health model; no consumer infers readiness from configuration intent or stale counters. |
| FLOW-014 | CLI -> IPC -> response | Client timeout/unknown outcome, idempotency, accepted/queued/committed/projected result semantics and exit status agree. |
| FLOW-015 | Engine -> shutdown -> OS resources | Admission stop, queue disposition, worker joins, final persistence and kernel resource cleanup are bounded and observable. |

## 6. Required evidence record for every invariant

A conformance review must populate the following fields for every ID; do not mark a whole module implemented when only a subset was examined.

| Field | Requirement |
|---|---|
| ID | Stable ID from this catalogue. |
| Statement | Exact falsifiable property. |
| Owner | Single authoritative module/type/component responsible for preserving it. |
| Preconditions | Valid input/config/runtime assumptions; explicitly identify untrusted boundaries. |
| Mutation paths | Every function/call path that can change the protected state. |
| Read/projection paths | Every consumer that reads or projects the state. |
| Linearization point | Exact atomic/lock/WAL/commit point, or N/A with reason. |
| Failure semantics | Capacity, malformed input, I/O, timeout, cancellation, crash, map error and partial-commit behavior. |
| Source evidence | Exact reviewed SHA, path, symbol and line range. |
| Test evidence | Test path/name, exact command or CI run, result and relevant assertion. |
| Status | One of the four defined states. |
| Residual risk | What the proof does not cover. |

## 7. Completeness and maintenance rules

1. The 23 invariant-bearing documents remain the domain-level specifications; this catalogue is their stable-ID and single-register layer.
2. Current inventory contains **271 module-local invariant statements**, **31 operational/deployment/release invariant statements**, **12 system-wide invariant groups**, and **15 cross-module transition contracts**.
3. Every new invariant receives a never-reused ID and is added to both this catalogue and its owning module document.
4. Splitting an invariant creates child IDs and marks the parent as superseded; deleting/weakening an invariant requires an explicit rationale and compatibility review.
5. Every implementation change affecting an invariant references its ID in the change description and adds/updates the relevant regression test.
6. Status is per invariant, not per file, crate or PR.
7. A branch-wide audit must enumerate all changed source/config/build/BPF/deployment files and all call paths affected by each changed invariant.
8. Tests are evidence only for the behavior they actually assert; helper tests do not establish production caller semantics.
9. The baseline SHA must be updated whenever the catalogue is revalidated against a new source head.
10. The catalogue is not complete with respect to implementation until all 271 module-local statements, 31 operational statements and 12 system-wide groups have evidence records and explicit statuses.

## 8. Remaining source-inventory coverage gaps

The recursive source tree at current code baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d` contains 597 tracked blobs, including 196 Rust source files (production code, tests, benchmarks and build scripts), 87 files under `scripts/`, and 16 GitHub Actions workflow files. The catalogue above consolidates all current module-local invariant statements and adds operational requirements from selected high-impact deployment/release files; it does **not** claim that every one of those source files has been individually audited.

The following inventory work remains before the invariant register can be called source-exhaustive:

| Surface | Observed inventory | Coverage still required |
|---|---:|---|
| Rust source | 196 `.rs` files | Trace every public API, state owner, mutation path, unsafe boundary, serialization path and failure transition to an invariant ID. Tests/benches must be classified separately from production code. |
| Operational scripts | 87 files under `scripts/` | Classify every script as production installer, upgrade/rollback, verification gate, smoke test, benchmark, developer utility or obsolete; record side effects, bounds, cleanup and evidence semantics. |
| GitHub Actions | 16 workflow files | Map every workflow to a gate, trigger, branch/tag scope, permissions, action pinning, required/optional semantics and exact-SHA evidence. Only `ci.yml` and `release.yml` received detailed inspection in this pass. |
| Ansible | Playbooks, vars and role task trees | Review every role for idempotence, privilege escalation, target scoping, destructive operations, secret handling, check-mode behavior and rollback. Only the top-level playbook and selected deploy/protect tasks were inspected. |
| Kubernetes | 9 manifests under `deploy/k8s/` | Review all namespace, ConfigMap, Deployment, DaemonSet, RBAC, NetworkPolicy, PVC and disruption-budget contracts, including hostPath, capabilities, probes, resource bounds and rollout/rollback behavior. |
| Configuration variants | `config.baseline.toml`, `config.dev.toml`, `config.stress.toml`, `config-min.toml`, `config-xdp.toml` | Establish field parity, explicit intended differences, exact-binary validation, secret placeholder rules and production-safe defaults for every variant. |
| Packaging/container | Debian packaging, Dockerfile, Containerfiles, systemd units | Verify package lifecycle, image provenance/digests, runtime filesystem, user/capabilities, service lifecycle and consistency with installer-generated units. |
| External adapters | ExaBGP, nftables/SYNPROXY, sysctl, Prometheus/alerts | Verify external command contracts, privilege boundaries, idempotent reconciliation, failure rollback, health semantics and version compatibility. |

Until these gaps are closed, the correct claim is: **the written invariant specification has been consolidated into a stable 329-ID catalogue; repository-wide source-derived inventory and implementation conformance remain in progress.**

## 9. Reference documents


- [Invariant index](INVARIANTS_INDEX.md)
- [System-wide invariants](GENERAL_ABOVE_MODULE_INVARIANTS.md)
- [Current-state register](INVARIANTS_CURRENT_STATE.md)
- [Audit report 2026-12-06](AUDIT_REPORT_2026-12-06.md)
