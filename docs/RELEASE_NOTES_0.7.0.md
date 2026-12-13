# RamShield 0.7.0 — BGP egress, XDP verifier hardening, mesh reliability

**Status:** Unreleased (current master `fa162208` at time of writing; `cbe6c459` now)

## What changed

### BGP egress speaker (new, opt-in)
- `ramshield-bgp` crate: eBGP RTBH (RFC 7999) and FlowSpec (RFC 8955/8956) speaker
- Daemon integration behind `--features bgp` and `[bgp].enabled=true` (off by default)
- Reconciles blocked IPv4 → BLACKHOLE (65535:666) + NO_EXPORT /32 announcements; withdraws on clear
- Six-state RFC 4271 FSM: hold-time negotiation, keepalive, reconnect backoff (1s→30s), active/connect transitions
- Explicit router ID required (unicast IPv4, no peer-derived fallback)
- HMAC-SHA256 PDU authentication (non-standard framing, WIP — not TCP-AO)
- Schmitt trigger hysteresis for flap damping
- Metrics: `bgp_session_established`, `bgp_announce_total`, `bgp_withdraw_total`, `bgp_last_error`
- FlowSpec: MP_REACH SAFI 133, traffic-filtering extended community, prefix components in strictly increasing type order
- Wire hardening: checked length conversions, OPEN validation, zero-ID NOTIFICATION rejection, malformed UPDATE framing rejection

### XDP dataplane hardening
- Autonomous per-CPU PPS rate limiter in kernel (zero multiply/divide; userspace precomputes budgets)
- IPv6 extension-chain walk bounded to compile-time `MAX_EXT_CHAIN=512` (verifier-provable)
- Fragment offset read byte-wise (verifier rejected `off=-1`)
- v4-mapped IPv6 canonicalization: `::ffff:a.b.c.d` → v4 maps (bypass closed)
- CIDR TTL enforced in dataplane (F-10); reconcile preserves TTL on re-insert
- Single `CLOCK_MONOTONIC` source; drop-event throttle 1/64 per CPU under flood
- Fail-open on parse failure, fail-closed on map update error

### Mesh reliability + security
- Per-peer HMAC keys (no cluster-wide shared key); key uniqueness validation, ≥16 bytes
- Replay defence: nonce cache (4096/peer, 30s skew window), documented capacity limit
- CRDT provenance (ClusterDot) in snapshot/WAL; WAL-first ordering for unblocks
- Durable state acknowledgement: real WAL LSN, no synthetic markers, fsync before ack
- Tombstone collection: per-peer ack LSN, stale ack rejection (F-01)
- Multi-dot unblock: single WAL record (F-02); unblock with no dot journaled (F-03)
- TokioMutex barrier, drop guard before .await (Send compliance)

### Audit remediation (F-001..F-024, R-01..R-05, RS-001..RS-013)
- P0: LZ4 expansion unrecoverable → fallback to uncompressed; RAM capacity on replacement
- P1: `unreachable!` → HTTP 500 (11 IPC handlers); gauge decrements saturate; checkpoint bounded 512 MiB
- F-005: drop-event throttle; F-010: CIDR TTL; F-011: unused vars; F-012: stale artifacts
- RS-REV-001/003: budget epoch race, AWORSet race, IP canonicalization, actor attribution

### WAL (ramwal)
- Lock poisoning recovered via `PoisonError::into_inner` (no cascade re-panic)
- CRC32C, torn-tail repair at EOF, hard corruption reported (never silently truncated)
- Four durability modes: None, Flush, Fsync, GroupCommit

### Discovery (new)
- `ramshield-discovery` crate: passive hourly traffic shape, calendar, workload declarations

### Documentation
- `crates/ramshield-mesh/README.md` created
- `crates/ramwal/README.md` broken links fixed
- `FAIL_SAFE_BEHAVIOR.md` updated (WAL ref, gate status, date)
- Phantom `ramshield-analytics` removed from ARCHITECTURE, DEVELOPMENT, CODE_BIBLE
- `config.baseline.toml`: `allow_inband_fallback=false`, WAL dir `/var/lib/ramshield/wal`
- `QUICKSTART.md`: install URL, capabilities (CAP_NET_ADMIN+PERFMON+BPF)
- `AGENTS.md`: PascalCase, binary name fixed

### Installer / CI
- Symlink attack hardening, 0700/0600 perms, legacy WAL migration
- K8s: hostNetwork removed, NET_RAW documented, distroless SYNPROXY disabled
- CI: bpf-linker, shellcheck, clippy --all-features, mesh fault deflake
- Release: aarch64 cross-compile, user-install perms

## Verification
- All 6 config files pass `--validate`
- `cargo test --workspace --locked --features full` (see CI)
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo fmt --all -- --check`

## Known gaps
- BGP: no real-peer interop evidence; HMAC non-standard; no RPKI/OTC/GTSM; no full RFC 7606
- Mesh: experimental, not production-ready (convergence/lifecycle/bounded-state gates open)
- XDP: qualified for native drv mode; skb mode available but not autonomous-qualified

## Failures retained
See `docs/archive/BENCHMARKS_0.3.4.md`.