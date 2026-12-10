# RamShield competitive matrix & differentiators (G6)
hive run: 9e782ab9-e652-4694-bb7c-cecb7bfb50d6 · agents: particle, deepseek, qwenf · mode: blackboard
Status: OPEN — every competitor cell is [unverified] pending primary-source evidence notes.
Repo contradiction VERIFIED: README:136 calls bgp a 'RTBH/FlowSpec speaker' but describes only
BLACKHOLE /32; docs/BOUNDARIES.md:15 lists 'BGP FlowSpec/RTBH' as OUT OF SCOPE. flowspec.rs exists
(encoder + SAFI 133 in session.rs) so capability is partial, not absent. Docs must be reconciled.

---

G6 synth.

## Competitive matrix (class suffix per cell)

RamShield column = OBSERVED in-tree. All competitor cells = `[unverified]` — no primary-source evidence note checked in → G6 stays **OPEN** per GAP_CLOSURE_PLAN.md constraint 2.

| Vendor | Model | Enforcement layer | Durability | Price basis | Where they BEAT RamShield |
|---|---|---|---|---|---|
| **RamShield** | Single-node self-hosted, no feed/cloud (O — `docs/BOUNDARIES.md` header + in-scope) | XDP/eBPF kernel ingress (O — BOUNDARIES in-scope #2) | Local WAL/checkpoint recovery (O — BOUNDARIES in-scope #3) | Free, MIT (O — Cargo.toml:30) | — |
| **CrowdSec** | OSS log/scenario detect + community CTI [unverified] | Userspace bouncers (iptables/nftables/proxy) [unverified] | Local DB/API state, not crash-durable hot path [unverified] | Free OSS; paid Console/blocklist [unverified] | Community threat-intel feed + bouncer ecosystem + multi-node reputation — RamShield feed intentionally out-of-scope (BOUNDARIES) |
| **Tempesta xFW** | Commercial kernel HTTP firewall + LB [unverified] | Kernel module, L7-aware [unverified] | [unverified] | Per-server commercial license [unverified] | Kernel L7/HTTP filtering + TLS accel — RamShield L7/WAF out-of-scope (BOUNDARIES out-of-scope #1) |
| **Cloudflare / AWS Shield** | Managed anycast-edge scrubbing [unverified] | Anycast edge + BGP scrub; Shield Std/Adv [unverified] | Cloud-redundant [unverified] | CF free→Pro/Biz/Ent; Shield Adv ~$3k/mo+ [unverified] | Absorbs ISP-uplink-saturating volumetric + Tbps edge + WAF — RamShield explicitly cannot (BOUNDARIES out-of-scope #3) |
| **Arbor / Radware / A10** | Enterprise appliance/virtual + cloud hybrid [unverified] | Dedicated scrub appliances, BGP diversion [unverified] | Appliance HA + 24/7 SOC [unverified] | Appliance + license + support, 5–6 fig [unverified] | Real FlowSpec/scrubbing + certs/SLA/support (RamShield G3 gap) + proven scale |
| **FastNetMon** | OSS + commercial flow-based DDoS detector [unverified] | NetFlow/sFlow/IPFIX → BGP RTBH **+ FlowSpec** [unverified] | [unverified] | Free community; Advanced per-speed tier [unverified] | Real BGP FlowSpec escalation + whole-network flow view — RamShield BGP = BLACKHOLE /32 RTBH only (`README.md` module row) |

**Flowtriq row dropped.** No primary source; empty `[unverified]` row blocks bundle and delivers nothing. Record omission in evidence note; escalate as out-of-scope-until-sourced, not open research task.

**Throughput row deleted entirely.** Two-sided failure: RamShield "95 653 eps (Measured)" held by BOUNDARIES evidence boundary + GAP_CLOSURE_PLAN "do not repeat publicly"; fail2ban ~85k eps unsourced. One unpublishable side voids row. **Glyph negatives** (❌/⚠️ in README comparison rows) each assert a negative third-party fact with no source → replace with `[unverified]` until sourced.

## Where RamShield loses (plain)

- Volumetric saturating ISP uplink — **cannot defend**. Loses to CF/Arbor/Radware/A10.
- L7/WAF — none. Loses to Tempesta xFW, CF WAF, A10.
- FlowSpec/upstream scrubbing — **none**. `README.md` module row claims "RTBH/FlowSpec" but described behavior = BLACKHOLE /32 only; and `BOUNDARIES.md` out-of-scope #2 lists "BGP FlowSpec/RTBH" as out-of-scope — self-contradiction, not just wording. Loses to FastNetMon, Arbor.
- Community threat-intel feed — out-of-scope (BOUNDARIES). Loses to CrowdSec.
- Multi-node — mesh disabled in production (`README.md` `ramshield-mesh` row). Loses to all multi-node vendors.
- Trust — zero production deployments (GAP_CLOSURE_PLAN grounding fact), no certs/SLA/support (G3). Loses on track record to all.

## 3 defensible differentiators, ranked copy-difficulty LOW→HIGH

1. **LOW — MIT license, no per-node/eps cap.** Verifiable in one click (Cargo.toml:30). Only differentiator both copy-cheap and structurally unmatched by every commercial vendor — unfalsifiable-against, needs zero competitor source.
2. **MED — Single host, no cloud account, no feed required.** OBSERVED (BOUNDARIES in-scope "No external feed or cloud account required"). Frame as tradeoff — same reason no community intel.
3. **HIGH — Local WAL/checkpoint crash recovery, decisions survive restart.** OBSERVED (BOUNDARIES in-scope #3). Descriptive only — **never comparative**: competitor durability all `[unverified]`, so cannot be a "beat." Say "local WAL/checkpoint recovery," **not** "CRC32-C" (README comparison row claims CRC32-C; `ramshield-storage` module row has no CRC — per skill `named-mechanism-claims-need-behavior-anchor`).

Kernel-first XDP **off podium** — tie, not win: Tempesta + edge appliances also kernel/edge-adjacent.

## Status: OPEN

Blockers before ship:
- Per-vendor primary-source evidence note for every competitor cell — 0 checked in.
- **PO ruling on BGP**: carve "local RTBH /32, off by default" out of BOUNDARIES out-of-scope, or drop BGP from all copy. Gates 3 docs.
- Model/enforcement/durability cells need docs (long pole).

Cheapest unblock → READY: capture each vendor **pricing-page URL** into evidence note (6 fetches) → converts price-basis column from `[unverified]` to sourced. Sequence price first so G6 shows partial progress, not all-or-nothing.

→ files written: none (local only). No publish without owner authorization.