# RamShield open-core split & pricing (G2 + G8)
hive run: a9647f89-39d6-44ef-a2e7-10549166711a · agents: savant, deepseek, glm53flash, qwenf · mode: blackboard
Status: DRAFT for owner approval. All $ figures = placeholder assumptions, NOT forecasts.
Factually verified against repo: MIT (Cargo.toml:30), version skew 0.7.0/0.3.0/0.1.0,
panic=abort (:114), [[bin]] ramshield required-features=[full]. See verification in session.

---

# G2/G8 decision pack — PRODUCT OWNER

Artifact: `docs/marketing/opencore_pricing_2026-12-10.md` (proposed path; not written this run — no repo write surface).

Evidence rule: external market figures in `COMMERCIAL_VALUE_2026-12-10.md` are unverified in supplied material and are excluded here. No TAM, competitor, or revenue figure is restated as fact. Every dollar figure below is a **placeholder assumption, not a forecast**. Traction facts: 2 GitHub stars, 1 fork, zero production deployments (`GAP_CLOSURE_PLAN.md`).

## 1. Free vs paid split

| Layer | Free MIT engine | Paid candidate |
|---|---|---|
| XDP/eBPF enforcement | Yes | — |
| Detection | Yes | — |
| WAL/checkpoint storage | Yes | — |
| CLI | Yes | — |
| BGP escalation | Yes | — |
| Local dashboard | Yes, single node | — |
| Hosted/fleet Console | — | Yes: multi-node view, RBAC, retention, alerting |
| Premium forensics | — | Yes: long retention, export, correlation |
| Managed blocklists / intel | — | Yes: curated feeds |
| Support SLA | — | Yes: response-time contract |
| Air-gapped deployment package | — | Yes: guide + validation |

Decision rule: engine stays fully useful without payment. Paid value = operational scale, curation, and trust guarantees — not packet dropping.

Structural rule: paid boundary ships as **separate binaries/services**, never as a feature flag inside the MIT binary. No entitlement machinery exists; a flag is a fork instruction.

## 2. Paid capability → real surface

| Paid capability | Real surface today | Status |
|---|---|---|
| Console UI | `src/dashboard` (axum); `axum` dep in `Cargo.toml` | OBSERVED dependency. Single-node. `src/dashboard` per task brief, not verified in supplied files. Multi-node/RBAC = PLANNED |
| Fleet management | feature `mesh` → `crates/ramshield-mesh` 0.3.0 | Feature-gated. Not production-ready per prior module evidence. BLOCKED as sale promise |
| Managed blocklists / intel | `crates/ramshield-bgp-intel` workspace member | Scaffold. Absent from root `[dependencies]`; no `bgp-intel` feature; unreachable from `ramshield` binary. Unwired |
| Premium forensics | `ramshield-storage` WAL + `memmap2` | No DB driver (`sqlx`/`rusqlite`/`diesel` absent). New persistence layer required. PLANNED |
| Hosted Console RBAC | `argon2`, `hmac`, `sha2`, `hex`, `uuid`, `axum`, `tower-http/cors` | Auth glue feasible. Multi-tenant persistence is the real build cost |
| Support SLA | `ramshield-cli`, workspace versioning | BLOCKED by version skew: root `0.7.0`, `ramshield-mesh` `0.3.0`, others `0.1.0` |
| Air-gap deployment | Capability is the DEFAULT, not a paid feature — `docs/FEATURE_COMPARISON.md:78`: "Air-gapped deployment is the default, not an enterprise-tier feature." What does NOT exist yet: a packaged install guide + on-site validation service. | The *capability* is free; only the packaging/validation service is a paid candidate |

Ship order: single-node Console + `intel` wiring first. Fleet/mesh sale only after `mesh` production hardening.

## 3. Three tiers

ALL FIGURES = PLACEHOLDER ASSUMPTIONS. ZERO BUYER VALIDATION. NOT A FORECAST.

| Tier | Target | Node/yr (placeholder) | Included |
|---|---|---|---|
| Community | Homelab, OSS contributors, self-hosters | $0 | MIT engine, CLI, local dashboard, community support |
| Team | VPS hosts, game servers, small infra ops | $1,500–$4,000 (placeholder assumption) | Console access, alert routing, 1 business-day email support, early intel feed access |
| Sovereign/Enterprise | Air-gapped, regulated, compliance-driven | $6,000–$15,000 (placeholder assumption) | Air-gap package, response-time SLA, premium forensics/retention, curated feeds, direct escalation |

Ranges are arbitrary negotiation envelopes with no statistical backing. Treat as unvalidated until real installs exist. SLA language is invalid until workspace version sync lands.

## 4. Two hardest blockers

1. **MIT license + zero entitlement surface.** `Cargo.toml` declares `license = "MIT"`; no dual-license path, no license-key or telemetry gate in root deps/features. Downstream can fork and repackage. Paid boundary must live in operational services. Relicensing is an owner decision; not recommended for initial rollout.
2. **Zero traction = zero willingness-to-pay signal.** 2 stars, 1 fork, zero production deployments (`GAP_CLOSURE_PLAN.md`). No customer exists to validate any ARPU. Pricing above remains assumption only.

Engineering prerequisite before any paid SKU: **no SKU packaging exists.** `full` excludes `mesh` and `bgp`; `[[bin]] ramshield` has `required-features = ["full"]`; default build produces only `ramshield-cli`. Need explicit feature matrix and per-arch release matrix.

Secondary caps: version skew blocks SLA credibility; `panic = "abort"` in release profile needs a supervisor story before hosted availability claims.

## Owner decisions needed

- Approve free/paid boundary.
- Approve or reject 3-tier shape.
- Authorize writing the local artifact and claim-guard audit against `docs/BOUNDARIES.md`.
- Decide relicensing: recommend no for initial rollout.
- Hold fleet/mesh sales promise until `mesh` is production-hardened.

## Next local steps

1. Wire `crates/ramshield-bgp-intel` into root dependencies behind optional `intel` feature.
2. Define feature matrix: `xdp-only`, `bgp-only`, `xdp+bgp`, `full=xdp+bgp+mesh`; add release gates.
3. Add `[workspace.package] version` and unify crate versions.
4. Write `docs/marketing/opencore_pricing_2026-12-10.md`.
5. Run claim-guard audit. No publish, push, or outreach.