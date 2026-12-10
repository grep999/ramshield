# RamShield enterprise / sovereign readiness (G3)
hive run: blackboard-8cf853d1 · synth failed, assembled from per-agent log · agents: nemotron
Status: DRAFT. Certification costs are [ESTIMATE] placeholders, not quotes.

---

## [nemotron]

**1. CERTIFICATIONS MISSING — zero certs in tree**

Regulated / air-gapped buyer needs:
- SOC 2 Type II [ESTIMATE $20k–$60k, 3–6 mo]
- ISO 27001 [ESTIMATE $30k–$100k+, 6–12 mo]
- FedRAMP Moderate [ESTIMATE $250k–$1M+, 12–24 mo]
- PCI-DSS [ESTIMATE $15k–$60k+, 3–6 mo]

Ranges are industry placeholders [ESTIMATE], not in-tree verified. No certification artifacts exist in repo.

**2. HONEST READINESS CHECKLIST (air-gapped enterprise, must be true before deploy)**

- MIT license acceptable to legal (Cargo.toml:30 per dry-run); no indemnity, no support obligation.
- 1,139 tests pass in target env — currently OBSERVED only; needs `cargo test --workspace` + tokei/cloc to reach VERIFIED (73,882 LOC / 1,139 not yet VERIFIED per dry-run).
- XDP/eBPF loads on target kernel; ingress-path enforcement (docs/BOUNDARIES.md in scope).
- Local WAL/checkpoint durability and recovery works (docs/BOUNDARIES.md in scope).
- Zero runtime external dependency: no cloud account, no external feed (docs/BOUNDARIES.md in scope) — fits air-gap.
- Single-node only: no multi-node mesh, no HA (docs/BOUNDARIES.md out of scope).
- Do not sell BGP escalation: BGP FlowSpec/RTBH out of scope (docs/BOUNDARIES.md:15); README:136 "RTBH/FlowSpec speaker" contradicts — only BLACKHOLE /32 behavior evidenced.
- Attack demo is userspace simulation; publish no success number without matching failure in docs/BENCHMARKS.md (docs/BOUNDARIES.md evidence + failure boundary).

**3. SUPPORT-SLA BLOCKERS (blocks enterprise sale TODAY)**

- Version skew: root 0.7.0 vs crates 0.3.0/0.1.0 — no aligned release train, no pinned versions to SLA against.
- `panic=abort` at release profile line 114 — no unwinding, no per-thread survival; one panic kills the process; incompatible with 24/7 uptime SLA.
- Zero production deployments, 2 stars, 1 fork (GAP_CLOSURE_PLAN.md) — no operational track record, no references.
- No certs, no SLA, no support organization (G3 row OPEN).
- Unverified BGP claims: README vs docs/BOUNDARIES contradiction; FlowSpec not in tree behavior.

Pilot possible. Signed enterprise SLA blocked today.

