# RamShield content drafts (G7) — FINAL, claim-clean
hive run: blackboard-ffe14cda (assembled from per-agent log) · revised 2026-12-10
Claim-guard: PASSED after fixes (see claim_audit_2026-12-10.md). DRAFTS ONLY — never published by an agent.

---

## Blog outline 1 — "Why self-hosted DDoS defense"

1. Sovereignty: one Rust daemon (plus a small `ramshield-cli`) runs locally. No cloud account, no
   subscription, no community IP reputation feed (`README.md` "Cloud / Feed Dependency: Zero";
   `crates/ramshield-enforcement/README.md`; `scripts/install.sh` lays down `ramshield` + `ramshield-cli`).
2. Kernel-first drop: XDP/eBPF verdict at the NIC, before any socket allocation
   (`README.md` XDP section; `crates/ramshield-xdp/README.md`).
3. Local telemetry: EWMA + CUSUM from traffic your NIC sees — no external reputation feed decides
   drops (`crates/ramshield-detection/README.md` EWMA/CUSUM; `README.md` "Threat-intelligence independence").
4. Crash durability: append-only WAL with checkpoint recovery across restarts
   (`crates/ramshield-storage/README.md`; `ramwal`). No latency number — reproduce via `docs/REPRODUCE.md`.
5. Limits stated plainly: cannot beat a flood that saturates the uplink before the host; not a WAF;
   no HTTP/2 or bot management (`docs/BOUNDARIES.md` In scope + Out of scope).

## Blog outline 2 — "XDP drop vs iptables"

1. Drop timing: XDP fires in the NIC driver before skb build (`README.md` XDP section);
   iptables/netfilter evaluates later in the stack.
2. Cost delta: measured latencies exist via `cargo bench --bench hot_paths` (`docs/REPRODUCE.md`) —
   do not publish unsourced numbers; cite the reproduced run output.
3. Setup gate: XDP needs root + caps (`cap_net_admin,cap_perfmon,cap_bpf=eip`, `README.md`
   "Run — With XDP"); userspace proxy mode works non-root with `--no-xdp`.
4. Scope clarity: L3/L4 flood defense only. No L7 routing, no WAF rules (`docs/BOUNDARIES.md`).
5. Verdict simplicity: packet → NIC → XDP → [drop | pass]. Enforce by policy table, not regex.

## README hero taglines (≤20 words)

1. "One Rust daemon. XDP drops floods at the NIC. Self-hosted. No cloud. No feed. No subscription."
2. "Kernel-first ingress defense for one host: eBPF/XDP drop path, durable WAL, no external feed or cloud."
3. "Sovereign L3/L4 defense: one daemon, kernel drop path, WAL recovery. Yours to run."

## Case-study template (no invented customer — fill only from reproduced runs)

```markdown
# Case study: [ORG]

## Baseline
- Host: [OS, kernel version, NIC model, uplink capacity]
- Prior defense: [none | iptables/ebtables | cloud DDoS provider | other]

## Deployment
- Mode: [XDP production | userspace proxy dev]
- Version: [X.Y.Z] — install script: scripts/install.sh or scripts/install-user.sh
- Config: [path to config.toml], key settings: [xdp.enabled, xdp.interface, engine.ram_limit_mb]

## Observed
- Detection rate: [value] — cite [reproduced: cargo bench --bench hot_paths output per docs/REPRODUCE.md]
- Drop events: [count or window] — cite [./target/release/ramshield-cli stats output, date/time]
- WAL recovery: [ms] — cite [checkpoint restore log line, restart event]

## Limits encountered
- Uplink saturated by upstream attack? [Yes → upstream scrubbing needed, out of scope per docs/BOUNDARIES.md]
- L7/bot pattern traffic? [Handled outside RamShield — docs/BOUNDARIES.md]
```

Rule: fill numbers only from a published reproducible run with a file/path cite; omit otherwise.
"Drops" is used throughout — "blocked" is held per `docs/BOUNDARIES.md` evidence boundary. Every
deliverable states limits: not a WAF, not cloud scrubbing, cannot win against physical uplink saturation.

## Reference-notes (repo defects found, not copy)

These are violations in the tree, recorded so they are not re-introduced into marketing:
- Performance block numbers exceed the `docs/BOUNDARIES.md` "Evidence boundary" (single historical
  run, raw data not in-tree) — omit from any copy.
- "CRC32-C" appears only in the README comparison cell; the `ramshield-storage` module row carries no
  CRC mechanism. Use "WAL + checkpoint" only; the CRC32-C label is unanchored.
- "trusted RamShield fleet signals" conflicts with `ramshield-mesh` "disabled in production".
- "Stateless XDP PPS Budgets" cold-start claim lacks module behavior evidence; use "XDP drop before
  socket allocation" (verified via the README XDP path diagram) instead.
- BGP FlowSpec: README module row says "RTBH/FlowSpec speaker" but `docs/BOUNDARIES.md` lists
  "BGP FlowSpec/RTBH" as OUT OF SCOPE and the described behavior is BLACKHOLE /32 only. Marketing
  must not present FlowSpec as a capability until the docs are reconciled.
- SYNPROXY is opt-in (`config.baseline.toml` `[synproxy]`), not core capability.
