# RamShield 0.7 Direction Assessment

## Trajectory

RamShield 0.6 was a **single-node userspace detection service with optional XDP enforcement**. 0.7 transforms it into a **layered defense stack with opt-in upstream escalation** — without changing the core single-node default.

The 149 commits since v0.6.0 follow three converging tracks:

### 1. Kernel-first enforcement (XDP maturation)
The XDP program went from "loads and drops" to **verifier-provable and production-qualified**:
- Autonomous PPS guard moved into kernel (zero-arithmetic; userspace precomputes budgets)
- IPv6 extension-chain walk bounded at compile time (`MAX_EXT_CHAIN=512`)
- v4-mapped IPv6 canonicalization closed a real bypass
- CIDR TTL enforced in dataplane (was userspace-only)

**Direction:** XDP is becoming the primary enforcement path for native/drv mode. The userspace fallback is now explicitly "degraded" (health 503 by default), not "normal."

### 2. Upstream escalation (BGP — new capability layer)
`ramshield-bgp` adds what 0.6 explicitly could not do: **signal upstream to drop traffic before it reaches the host**. This is the answer to "saturated uplink" — the one attack 0.6 documented as unwinnable.

- RTBH (RFC 7999) + FlowSpec (RFC 8955/8956) over eBGP
- Opt-in (`--features bgp`, `[bgp].enabled=false` default)
- Schmitt trigger hysteresis (flap damping)
- HMAC-SHA256 (non-standard, WIP)
- No real-peer interop evidence yet

**Direction:** RamShield now has a **three-tier defense ladder**: XDP (host) → BGP (upstream) → scrubber (ISP). The BGP tier is library-complete but not field-proven.

### 3. Reliability hardening (mesh + WAL + audit)
Mesh went from "CRDT demo" to **security-conscious experimental**:
- Per-peer HMAC keys (no shared cluster key)
- Replay cache with documented capacity (4096/peer, 30s)
- CRDT provenance in WAL (ClusterDot)
- Durable ack with real LSN (no synthetic markers)
- Tombstone collection fixed (F-01/F-02/F-03)

WAL (ramwal) hardened: poison recovery, CRC32C, torn-tail repair.

27 audit remediation commits closed P0/P1 findings.

## Architectural Direction

**From:** single binary, single node, userspace detection + optional kernel drop
**To:** layered defense with explicit trust boundaries and graceful degradation

Key shifts:
1. **Fail-closed by default** — `allow_inband_fallback=false`, `allow_volatile_fallback=false`, XDP attach failure = startup failure
2. **Explicit degradation states** — `/healthz` reports `protection_state: degraded|failed|healthy`, not just 200/503
3. **Provenance everywhere** — CRDT dots, WAL LSNs, BGP communities, IPC HMAC key_ids
4. **Opt-in complexity** — BGP, mesh, discovery all behind feature flags; default build is simpler than 0.6

## What This Means

RamShield is **not** becoming a cloud service, WAF, or multi-node cluster product. It is becoming a **more honest single-node guard**:
- Admits what it cannot do (uplink saturation → BGP tier)
- Fails loudly when protection is incomplete (health states)
- Keeps experimental features experimental (mesh, BGP HMAC)
- Proves correctness at the boundary (verifier, CRC32C, HMAC, replay cache)

The 0.7 release is the **first honest multi-layer release**: host XDP + upstream BGP + (future) scrubber, with explicit trust boundaries between each.

## Risk Areas

1. **BGP field risk** — no real-peer evidence; HMAC non-standard; could cause upstream outages if misconfigured
2. **Mesh convergence** — still experimental; tombstone/ack fixes are recent and unproven at scale
3. **XDP verifier fragility** — kernel verifier is strict; `MAX_EXT_CHAIN` bound is a workaround, not a design
4. **Documentation debt** — 86 TODO/ponytail markers; docs/development/ still references removed crates

## Trajectory Vector

```
0.6: userspace detection + optional XDP drop
  ↓
0.7: + kernel-first XDP (autonomous, verifier-safe)
    + upstream BGP escalation (opt-in)
    + mesh reliability (experimental)
    + fail-closed defaults
  ↓
[next]: BGP field qualification, mesh production gate, XDP skb qualification
```