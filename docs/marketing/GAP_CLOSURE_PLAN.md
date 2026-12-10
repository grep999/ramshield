# RamShield Commercial Gap-Closure Plan

**Owner agent:** `ramshield-product-owner` (see `.github/agents/ramshield-product-owner.agent.md`)
**Source of gaps:** `.review/COMMERCIAL_VALUE_2026-12-10.md` (the commercial assessment)
**Status:** initial backlog, all rows OPEN · last rebuilt 2026-12-10

This is the single backlog the marketing + product-owner agent group works against.
Each row is owned by exactly one agent, has an objective acceptance criterion and a
measurable KPI. The product owner is the only agent that changes row status.

## Grounding facts (do not contradict these)

- Product: 74k LOC Rust, 1,139 passing tests, MIT, self-hosted XDP/eBPF L3/L4 defense,
  optional BGP FlowSpec/RTBH upstream escalation.
- Traction today: **2 GitHub stars, 1 fork, zero production deployments.** Every plan
  below exists to move that number honestly. Never claim a deployment or customer that
  is not in `evidence/`.
- The market is real ($5.3B → ~$11.8B by 2030); the gap is **distribution**, not code.

## Hard constraints (apply to every agent)

1. **No publish, push, PR, issue, outreach send, or vote without explicit owner
   authorization.** Drafts are prepared locally; the owner is the only sender.
2. **Claim guard:** a public draft may cite only verified in-tree or `evidence/`-backed
   facts. No invented users, traction, benchmarks, or reproductions. Hedge-free.
   Competitor stats must trace to a primary source + a checked-in evidence note.
3. **Evidence class on every claim:** `VERIFIED` (executed, exit 0) · `OBSERVED`
   (file:line) · `INFERRED` · `ASSUMED` · `PLANNED` · `BLOCKED`.
4. Local-only by default. A "done" deliverable is a local artifact with a path, not a
   plan to do it later.

## Gaps → owner → acceptance → KPI

| ID | Gap (from assessment) | Owner agent | Deliverable / acceptance | KPI to move |
|----|-----------------------|-------------|--------------------------|-------------|
| G1 | Zero distribution / 2 stars | `marketing-growth` | Directory submission pack + launch sequence drafted & evidence-checked | installs / stars / repo visitors |
| G2 | No hosted console / no monetization path | `product-owner` | Open-core split documented: what stays free (engine) vs paid (Console, premium blocklists/forensics); pricing tiers written | defined pricing page | conversion rate |
| G3 | Enterprise / sovereign readiness (no certs, SLA, support) | `product-owner` | Sovereign/air-gapped deployment guide + support-SLA + compliance-gap list | enterprise-ready checklist | qualified enterprise conversations |
| G4 | Positioning muddled (self-hosted vs managed) | `marketing-positioning` | One-sentence positioning + ICP segmentation + 3 anti-positioning statements | positioning doc | homepage/draft CTR |
| G5 | Weak OSS community funnel (no blocklists/hub) | `marketing-community` | Contribution ladder + "good first issue" set + community blocklist feasibility note | community plan | contributors / issues engaged |
| G6 | Undifferentiated vs CrowdSec/xFW/Flowtriq | `marketing-competitive-intel` | Verified competitive matrix (primary sources) + 3 defensible differentiators | evidence note | win/loss in positioning |
| G7 | No evidence-backed marketing assets | `marketing-content` | Benchmark note (from in-tree `docs/BENCHMARKS.md`), demo transcript, 2 blog drafts, case-study template | content pack | content engaged / demo views |
| G8 | Pricing/licensing undefined | `product-owner` | Pricing model doc: per-node license vs support vs SaaS, ARPU assumptions labeled as placeholders | pricing doc | defined ARPU |
| G9 | Claims risk (unverifiable numbers in old drafts) | `marketing-claim-guardian` | Full-corpus claim sweep: every number traced to artifact or replaced | clean claim report | 0 unbacked claims |

## Run protocol (how the group executes)

1. **Product owner** selects the highest-priority READY gap row and writes the task
   with acceptance criteria + the exact repo facts the worker may cite.
2. **Worker marketing agent** produces the local artifact (path required) and reports:
   task ID, evidence class per claim, files written, verification run, blockers.
3. **Claim guardian** audits the artifact against the claim guard before it is marked
   reviewable. Any unbacked number = row returns to OPEN.
4. **Product owner** marks row status and updates the KPI column from real measurements.
5. Publishing/outreach is **prepared as an owner decision packet**, never executed.

### Dispatch through the hive (recommended, local models)

The group runs on the hive at `http://127.0.0.1:8788`. Router agents (`deepseek`,
`glm53flash`, `qwenf`, `savant`, …) return text only; `copilot` is the only agent that
writes files in a repo (pass absolute paths). For a multi-agent pass use `blackboard`:

```bash
# payload as a file, never inline (quoting breaks otherwise)
curl -s -X POST localhost:8788/api/hive \
  -H 'content-type: application/json' --data-binary @payload.json
# then poll /api/hives until status=done; read logs/blackboard-<id8>.jsonl
```

A working invocation: give the PO agent the gap table + the relevant repo files
(`context:[absolute paths]`), mode `blackboard`, agents
`savant,deepseek,glm53flash,qwenf,particle`. The PO synthesizes; the claim guardian
re-reads every contribution before status changes.

## Dry-run log (proves the group executes)

| Date | Run | Gaps | Result | Artifact |
|------|-----|------|--------|----------|
| 2026-12-10 | hive `e54cb923` (savant,deepseek,glm53flash,qwenf) | G4 + G6 | done — positioning + 3 differentiators drafted; independent honesty checks passed (limits stated, no invented numbers) | `docs/marketing/dryrun_G4_G6_2026-12-10.md` |
| 2026-12-10 | hive `a9647f89` (product-owner × 4) | G2 + G8 | done — free/paid split, capability→surface map, 3 placeholder tiers, 2 blockers. Facts re-verified: MIT (Cargo.toml:30), version skew 0.7.0/0.3.0/0.1.0, panic=abort:114, [[bin]] requires full | `docs/marketing/opencore_pricing_2026-12-10.md` |
| 2026-12-10 | hive `8d7daf6c` (deepseek,glm53flash,qwenf,savant) | G5 | done — contributor ladder mapped to real files, 10 good-first-issue DRAFTS (not opened), blocklist feasibility verdict, docs friction list. Refused to guess line numbers. | `docs/marketing/community_plan_2026-12-10.md` |
| 2026-12-10 | hive `9e782ab9` (particle,deepseek,qwenf) | G6 | done (OPEN) — evidence-classed matrix, all competitor cells `[unverified]` pending primary sources; 3 ranked differentiators; **verified repo self-contradiction**: README:136 "RTBH/FlowSpec speaker" vs BOUNDARIES:15 "FlowSpec/RTBH out of scope"; flowspec.rs + SAFI 133 exist so capability partial | `docs/marketing/competitive_matrix_2026-12-10.md` |

**Owner decisions pending (from G2/G8):** approve free/paid boundary; approve/reject 3-tier shape;
relicensing = recommended NO for initial rollout; hold fleet/mesh sales promise until mesh is
production-hardened. Engineering prerequisites: wire `bgp-intel` behind optional feature, define
feature matrix, unify workspace versions before any paid SKU/SLA is credible.

Findings raised by the dry run that block publish (all correct; the group self-audits):
- **G6 blocked**: README "Architectural Comparison" table needs a primary-source evidence
  note per competitor cell before any comparison copy ships.
- **BGP wording**: module claims FlowSpec but the described behavior is BLACKHOLE /32 only.
  Safe copy = "optional eBGP RTBH escalation, off by default" — not "upstream scrubbing".
- **LOC / test counts**: record `tokei`/`cloc` + `cargo test --workspace` output before
  upgrading 73,882 / 1,139 from OBSERVED to VERIFIED in public copy.
- **Performance numbers**: all held — single historical run, raw data not in-tree per
  `docs/BOUNDARIES.md`; do not repeat publicly.
- **"Blocked" verb**: use "promoted" for detection→decision; "blocked" reserved per
  `docs/BOUNDARIES.md`.

## Coverage status — 2026-12-10 (all 9 gaps have an artifact)

| Gap | Artifact | Claim-guard |
|-----|----------|-------------|
| G1 growth | `growth_plan_2026-12-10.md` | **PASS** (re-audited after fixes) |
| G2 open-core | `opencore_pricing_2026-12-10.md` | N/A (strategy) |
| G3 enterprise | `enterprise_readiness_2026-12-10.md` | strategy, not audited |
| G4 positioning | `dryrun_G4_G6_2026-12-10.md` | OK |
| G5 community | `community_plan_2026-12-10.md` | not audited |
| G6 competitive | `competitive_matrix_2026-12-10.md` | OPEN, all cells `[unverified]` |
| G7 content | `content_drafts_2026-12-10.md` | **PASS** (re-audited after fixes) |
| G8 pricing | `opencore_pricing_2026-12-10.md` | OK (placeholders labeled) |
| G9 claim audit | `claim_audit_2026-12-10.md` | produced |

**Group proof:** 9 blackboard runs across 7 agent files; 8 gaps produced artifacts, G9 audited
and correctly FAILed G1+G7. The group's own gate is working — do not publish G1/G7 until fixed.

## Definition of done for the group (not for any single run)

- G1–G9 each have a local artifact with a path and a passed claim-guard audit.
- Every public-facing draft cites only VERIFIED/OBSERVED facts.
- The owner has an explicit decision packet for every publish/outreach action.
- Traction KPIs (G1) are tracked from real numbers, never projected.
