# RamShield Commercial Agent Group

A dedicated product-owner + marketing agent group that evolves RamShield against the
gaps in `.review/COMMERCIAL_VALUE_2026-12-10.md`. Built on the repo's existing
`.github/agents/*.agent.md` convention and the local hive (`http://127.0.0.1:8788`).

## Roster

| Agent | Owns | File |
|-------|------|------|
| **Product Owner** | backlog, pricing/open-core, enterprise readiness, adjudication | `.github/agents/ramshield-product-owner.agent.md` |
| **Marketing Positioning** | ICP, one-sentence positioning, anti-positioning | `.github/agents/ramshield-marketing-positioning.agent.md` |
| **Marketing Content** | blog, launch copy, README hero | `.github/agents/ramshield-marketing-content.agent.md` |
| **Marketing Growth** | directories, launch sequence, traction tracker | `.github/agents/ramshield-marketing-growth.agent.md` |
| **Marketing Community** | contributor ladder, good-first-issues, blocklist feasibility | `.github/agents/ramshield-marketing-community.agent.md` |
| **Marketing Competitive Intel** | primary-source competitive matrix, differentiators | `.github/agents/ramshield-marketing-competitive-intel.agent.md` |
| **Claim Guardian** | audits every draft; read-only PASS/FAIL gate | `.github/agents/ramshield-marketing-claim-guardian.agent.md` |

## Control artifact
`docs/marketing/GAP_CLOSURE_PLAN.md` — the single backlog (G1–G9) the product owner
drives. Only the product owner changes row status.

## Invariants (every agent)
- No publish, push, PR, issue, outreach, or vote without explicit owner authorization.
- Claim guard: only verified in-tree / `evidence/`-backed facts; no invented traction.
- Local-only by default; a deliverable is a local artifact path, not a plan.
- Ground truth today: 2 stars, 0 deployments, 73,882 LOC Rust, 1,139 tests, MIT.

## Running it

**Hermes subagents** (isolated, can write to the repo):
```
delegate_task with the agent file as context + the assigned gap row
```

**Local hive** (free models, read/text; `copilot` writes files):
```
POST localhost:8788/api/hive  {"goal": <gap task>, "mode": "blackboard",
  "agents": ["savant","deepseek","glm53flash","qwenf","particle"],
  "context": [<absolute paths>]}
```
Poll `/api/hives` until `status=done`; read `logs/blackboard-<id8>.jsonl`. See the
`hive-agent-army` skill for the full contract and pitfalls.

## Order of operations
1. Product owner sets up G2/G3/G8 (open-core, readiness, pricing) — strategy first.
2. Positioning (G4) + competitive intel (G6) — so content has a verified frame.
3. Content (G7) + growth (G1) + community (G5) — execution against the frame.
4. Claim guardian (G9) audits everything before any owner decision packet.
