# RamShield 0.6.0 → Current (1ef0c4b7) Summary

**149 commits** since v0.6.0 tag (`961dc93e`).

## By Area

### BGP (53 commits) — New crate, production hardening
- `ramshield-bgp` crate: eBGP RTBH/FlowSpec speaker (opt-in, `[bgp].enabled`)
- RFC 4271/7999/8955 wire compliance: OPEN/KEEPALIVE/UPDATE/NOTIFICATION framing, FlowSpec NLRI encoding, MP_REACH/MP_UNREACH, communities (BLACKHOLE 65535:666, NO_EXPORT)
- FSM: six-state RFC 4271, hold-time negotiation, keepalive, reconnect backoff, active/connect transitions
- Router ID: explicit config required, unicast IPv4 validation, no peer-derived fallback
- HMAC-SHA256 PDU authentication (non-standard framing, WIP)
- Schmitt trigger hysteresis for flap damping
- Daemon integration: `src/engine/bgp.rs` reconciles blocked IPv4 → announce/withdraw
- Metrics: `bgp_session_established`, `bgp_announce_total`, `bgp_withdraw_total`, `bgp_last_error`
- 14 test commits covering wire format, FSM, config, HMAC, reconnect

### Mesh (22 commits) — Reliability + security hardening
- Per-peer HMAC keys (no cluster-wide shared key); key uniqueness validation
- Replay defence: nonce cache (4096/peer, 30s skew window), documented capacity limit
- CRDT provenance (ClusterDot) in snapshot/WAL; WAL-first ordering for unblocks
- Durable state acknowledgement: real WAL LSN, no synthetic markers, fsync before ack
- Tombstone collection: per-peer ack LSN, stale ack rejection (F-01)
- Multi-dot unblock: single WAL record (F-02), unblock with no dot journaled (F-03)
- TokioMutex barrier, drop guard before .await (Send compliance)
- Fault-injection test deflaked; gated behind `mesh` feature

### XDP (13 commits) — Verifier + fail-open fixes
- Autonomous per-CPU PPS rate limiter in kernel (zero multiply/divide; userspace precomputes)
- IPv6 extension-chain walk: compile-time `MAX_EXT_CHAIN=512` bound, verifier-provable
- Fragment offset: byte-wise read (verifier rejected `off=-1`)
- v4-mapped IPv6 canonicalization: `::ffff:a.b.c.d` → v4 maps (bypass closed)
- CIDR TTL enforcement in dataplane (F-10); reconcile TTL preservation
- Single `CLOCK_MONOTONIC` source; drop-event throttle 1/64 per CPU under flood
- Fail-open on parse failure, fail-closed on map update error

### Audit remediation (27 commits) — P0/P1/P2 findings
- F-001..F-024: restart recovery, pre-aggs clock, WAL single-record, ack race, BPF fragment/AH/exhaustion, capacity
- R-01/R-02/R-03/R-05: mesh CRDT provenance, local ops WAL persistence
- RS-001..RS-013: WAL dir path, native epoch/metrics, tpacket alignment, K8s bootstrap
- RS-REV-001/003: budget epoch race, AWORSet race, IP canonicalization, actor attribution
- P0: LZ4 expansion unrecoverable → fallback to uncompressed; RAM capacity on replacement
- P1: `unreachable!` → HTTP 500 (11 IPC handlers); gauge decrements saturate; checkpoint bounded 512 MiB
- F-005: drop-event throttle; F-010: CIDR TTL; F-011: unused vars; F-012: stale artifacts

### Documentation (20 commits)
- `crates/ramshield-mesh/README.md` created (was missing)
- `crates/ramwal/README.md` broken links fixed (9 links → inline source refs)
- `FAIL_SAFE_BEHAVIOR.md` updated: WAL file ref corrected, gate status fixed, date refreshed
- `docs/ARCHITECTURE.md`, `docs/DEVELOPMENT.md`, `docs/CODE_BIBLE.md`: phantom `ramshield-analytics` removed; `ramshield-bgp`, `ramshield-bgp-intel`, `ramwal` added
- `config.baseline.toml`: `allow_inband_fallback` true→false (matches code), WAL dir `/tmp/...`→`/var/lib/...`
- `QUICKSTART.md`: install URL fixed, capabilities corrected (CAP_NET_ADMIN+PERFMON+BPF)
- `AGENTS.md`: "camelCase"→"PascalCase", nonexistent `ramshield-xdp` binary removed
- `AUDIT_REPORT_INDEPENDENT_2026-11-28.md`: HISTORICAL banner
- `BACKLOG.md`: current HEAD updated
- `CHANGELOG.md`: WAL poison recovery + mesh replay-cache entries
- `docs/QUICKSTART.md`: broken TUNING.md link fixed

### Installer / CI / Release (12 commits)
- Root + non-root installer: symlink attack hardening, 0700/0600 perms, legacy WAL migration
- K8s: hostNetwork removed, NET_RAW rationale documented, distroless SYNPROXY disabled
- CI: bpf-linker in Advanced Features, shellcheck, clippy --all-features, mesh fault deflake
- Release: aarch64 cross-compile libc headers, user-install dir perms

### Discovery (1 commit)
- `ramshield-discovery` crate: passive production-environment discovery (hourly traffic shape, calendar, workload declarations)

## Key Metrics

| Metric | Value |
|--------|-------|
| Commits since v0.6.0 | 149 |
| BGP commits | 53 |
| Mesh commits | 22 |
| XDP commits | 13 |
| Audit remediation | 27 |
| Documentation | 20 |
| Installer/CI | 12 |
| New crates | `ramshield-bgp`, `ramshield-bgp-intel`, `ramshield-discovery`, `ramwal` (promoted) |
| Config files validated | 6/6 (baseline, dev, xdp, bench, stress, min, prod) |

## Production Readiness Status

- **XDP**: production-ready (native drv mode, autonomous guard, verifier-bounded)
- **BGP**: opt-in, library complete, no real-peer interop evidence, HMAC non-standard
- **Mesh**: experimental, not production-ready (convergence/lifecycle/bounded-state gates open)
- **WAL**: production-ready (ramwal, CRC32C, torn-tail repair, poison recovery)
- **IPC**: production-ready (HMAC-SHA256, replay store, role-based keys)
- **Dashboard**: production-ready (Argon2, CSRF, session auth, loopback default)