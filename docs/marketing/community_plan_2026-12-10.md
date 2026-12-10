# RamShield community plan (G5)
hive run: 8d7daf6c-c980-46b5-b7ec-b860c3900da2 · agents: deepseek, glm53flash, qwenf, savant · mode: blackboard
Status: DRAFT. Issue drafts are NEVER opened — owner posts. Line numbers omitted on purpose (not guessed).

---

No source tree access in this run, so nothing below is verified by execution. Every anchor is heading/path level from the supplied packet. **Line numbers deliberately omitted** rather than guessed — filing an issue with a fabricated `file:line` fails the claim guard harder than a vaguer anchor. Grep commands to promote `[U]` anchors to `[O]` appear at the end.

Deliverable path: `docs/marketing/community_issues_draft_2026-06.md`

---

## G5 — community ops packet (drafts only)

### 1. Contributor ladder, mapped to real surfaces

Existing: `docs/CONTRIBUTOR_LADDER.md` — 4 rungs, one bar sentence, "No titles, no vanity roles."
Reality check: 2 stars, 0 deployments → **exactly one reviewer exists, the owner.** Ladder must say that, or it reads as a staffing promise we cannot keep.

| Rung | Gate (evidence needed) | Real surface | Who grants |
|---|---|---|---|
| **user → reporter** | must include: exact repro command, `ramshield-cli status` output, evidence class for any number | issue template (add: A4) | auto |
| **reporter → reproducer** | reproducible via userspace path (`--no-xdp` + 3 env vars, README Quick Start); kernel-XDP repro not required (`docs/BOUNDARIES.md` — "attack demo is a userspace simulation") | `docs/QUICKSTART.md`, `docs/DEMO_TRANSCRIPT.md`, `docs/REPRODUCE.md` | owner |
| **reproducer → patch author** | patch + `cargo test -p <crate>` green for touched crate, `make fmt`, `make lint` | `crates/ramshield-detection`, `crates/ramshield-types`, `crates/ramwal`, `crates/ramshield-bgp-intel` (no protocol I/O per README row) | owner |
| **patch author → reviewer** | one passed claim-guard audit of a docs PR using `docs/CLAIM_LEDGER.md` classes (VERIFIED/OBSERVED/INFERRED/ASSUMED/PLANNED/BLOCKED, `GAP_CLOSURE_PLAN.md` constraint 3) | `docs/CLAIM_LEDGER.md`, `docs/BENCHMARKS.md` failure-row rule | owner |
| **(missing) non-code rung** | docs/repro/benchmark contribution passes same claim guard | `docs/REPRODUCE.md`, `docs/BOUNDARIES.md` | owner |

No mentoring SLA, no response-time promise, no "good first issue champion". 0 deployments = no spare human capacity; fake it and the first contributor gets ghosted.

### 2. Good-first-issue drafts — 10, **none opened**

| ID | Title | Anchor | Acceptance check | Label | Size | Blocked |
|---|---|---|---|---|---|---|
| A1 | Ladder links a doc that does not exist | `docs/CONTRIBUTOR_LADDER.md` (bar sentence citing `docs/REPRODUCTION.md`); real file is `docs/REPRODUCE.md` per README Documentation line | `grep -rn "REPRODUCTION" docs/ README.md` returns 0; link resolves | `docs`,`good-first-issue` | S | no |
| A2 | Ladder + benchmark-failure doc unfindable from README | `README.md` section `## Documentation` (13 links) omits `docs/CONTRIBUTOR_LADDER.md` and `docs/BENCHMARKS.md` | both links present in Documentation line; `docs/BOUNDARIES.md` failure-boundary sentence now reachable | `docs`,`good-first-issue` | S | no |
| A3 | No community entry point at all | `README.md` — no `## Community` section; ladder unlinked | section added with: ladder link, issue template link, "one maintainer, no SLA" sentence | `docs`,`good-first-issue` | S | no |
| A4 | Zero issue templates → reporter rung is prose only | `.github/ISSUE_TEMPLATE/` absent | `bug.yml` + `docs.yml` require repro command, `ramshield-cli status`, evidence class field; rendered via GitHub | `good-first-issue`,`infra` | S | no |
| A5 | Ladder has no per-rung criteria | `docs/CONTRIBUTOR_LADDER.md` | each rung has explicit entry criterion; non-code rung added; "one maintainer" stated | `docs`,`good-first-issue` | S | no |
| B1 | Dev run needs 3 env vars to avoid surprise subsystems | `README.md` Quick Start (`RAMSHIELD_AUTONOMOUS__ENABLED`, `RAMSHIELD_NATIVE_INGEST__ENABLED`, `RAMSHIELD_SYNPROXY__ENABLED` = false) | `config.dev.toml` or `--dev` flag gives same result with one command; documented | `good-first-issue`,`dx` | M | no |
| B2 | `healthz` documented, undefined | `README.md` "Verify" blocks + `docs/QUICKSTART.md` | QUICKSTART states what 200 vs non-200 means and which subsystem stalls | `docs`,`good-first-issue` | S | no |
| B3 | Feature matrix undefined | `README.md` build uses `--features full`; `--features bgp` appears only in `ramshield-bgp` module row | single table (default / full / bgp+`[bgp].enabled`) in `docs/CONFIGURATION.md` | `docs`,`dx` | M | **yes** — intersects BGP claim wording |
| B4 | Install one-liner has no integrity step | `README.md` One-Command Install (`curl … \| sudo bash`) | checksum/signature verify step in `scripts/install.sh` docs before pipe-to-root, or an explicit "no signature yet" honesty note | `security`,`docs` | M | **yes** — needs release artifacts |
| B5 | No first-patch loop; 1139 tests = slow feedback | `README.md` `## Development` (workspace-wide commands only) | `docs/DEVELOPMENT.md` documents `cargo test -p <crate>` loop + one "add a detection rule and its test" walkthrough | `docs`,`good-first-issue` | M | no |

### 3. Community blocklist — verdict **NO** for runtime signal feed

Blocked by document, not architecture: `docs/BOUNDARIES.md` out-of-scope lists "A community threat-intelligence feed." Declaring one is an owner doc-amendment, not a community-lead action.

README invariant permits a narrow shape — keyword is *authoritative*: "Community reputation is intentionally excluded from the authoritative enforcement vocabulary, so a feed outage cannot disable detection and an external reputation score cannot silently become a block decision."

| Feed effect | Allowed | Mechanic |
|---|---|---|
| feed → `IpRecord` annotation / investigation priority | yes, opt-in, default off | never enters Decision path |
| feed → expiring `Intent` (operator confirms) | yes | same seam as `ramshield-bgp-intel` (no protocol I/O) |
| feed → autonomous block | **no** | violates invariant + boundaries doc |

Honest tradeoff: strip auto-block and the feed's only value is *investigation priority* — strictly weaker than CrowdSec's blocking pitch, so it does not close G6. Cost is hosting + moderation + curation with 0 deployments; return negative; moderation capacity is zero real humans.

**One form worth doing, and it is not runtime:** a checked-in replay corpus feeding `crates/ramshield-detection` tests (set of IPs → assert promote / no-promote). No hosting, no moderation, no operator UI, no invariant contact, and it closes the G7 evidence gap. Propose as backlog item, not community product.

Precedent hole to fix regardless: README allows "trusted RamShield fleet signals" while `ramshield-mesh` row reads "disabled in production" — a community feed would inherit that same dead path.

### 4. Top-5 docs friction for newcomers

1. **First action 404s** — ladder's evidence bar points at `docs/REPRODUCTION.md`; only `docs/REPRODUCE.md` exists. `[O]`
2. **Install before concept** — two root/non-root install paths precede any explanation of detection → decision → WAL → enforcement → XDP. `[O]`
3. **No feature matrix** — `--features full` vs `--features bgp` scattered across README build line and one module row. `[O]`
4. **Dead end at `## License`** — `## Threat-intelligence independence` and `## Security Gateway Architecture` sit after MIT; readers stop before the invariant that governs the feed question. `[O]`
5. **No non-code rung** — a docs contributor has no ladder position, and nothing states the one-crate test loop. `[O]`/`[I]`

### 5. Not to file here (owned elsewhere)

Verb rule ("blocks" vs "promoted"), `CRC32-C`, `Stateless XDP PPS Budgets`, FlowSpec-vs-RTBH, competitor throughput rows, 73882/1139 upgrade to VERIFIED, version skew 0.7.0/0.3.0/0.1.0 (owner G8 prereq). These are claim-guardian and product-owner rows; a community issue that touched them would break the ownership split.

### 6. Owner decision packet

Authorize or deny, one line each: (a) amend `docs/BOUNDARIES.md` to allow non-authoritative annotation; (b) accept replay-corpus backlog item; (c) A4 issue templates; (d) B4 integrity step pending release signing. All issues stay local until (c)/(d) resolved.

### 7. Promote `[U]` → `[O]` before filing

```
grep -rn "REPRODUCTION" docs/ README.md
grep -rn "CONTRIBUTOR_LADDER\|BENCHMARKS" README.md
ls .github/ISSUE_TEMPLATE 2>/dev/null; echo "exit=$?"
grep -rn "features = \|--features" README.md docs/CONFIGURATION.md crates/*/Cargo.toml
grep -n "\[features\]" -A12 Cargo.toml Cargo.toml  # confirm default/full/bgp
grep -rn "healthz" README.md docs/QUICKSTART.md
```

Machine-readable index:

```json
{"track":"G5","artifact":"docs/marketing/community_issues_draft_2026-06.md","actions_taken":["none: no writes, no issues, no branches, no sends"],"claims":[{"id":"A1","anchor":"docs/CONTRIBUTOR_LADDER.md","anchor_status":"U","blocked_by_adjudication":false},{"id":"A2","anchor":"README.md#Documentation","anchor_status":"O","blocked_by_adjudication":false},{"id":"A3","anchor":"README.md","anchor_status":"O","blocked_by_adjudication":false},{"id":"A4","anchor":".github/ISSUE_TEMPLATE","anchor_status":"U","blocked_by_adjudication":false},{"id":"A5","anchor":"docs/CONTRIBUTOR_LADDER.md","anchor_status":"O","blocked_by_adjudication":false},{"id":"B1","anchor":"README.md#Quick-Start","anchor_status":"O","blocked_by_adjudication":false},{"id":"B2","anchor":"docs/QUICKSTART.md","anchor_status":"O","blocked_by_adjudication":false},{"id":"B3","anchor":"docs/CONFIGURATION.md","anchor_status":"O","blocked_by_adjudication":true},{"id":"B4","anchor":"README.md#One-Command-Install","anchor_status":"O","blocked_by_adjudication":true},{"id":"B5","anchor":"docs/DEVELOPMENT.md","anchor_status":"O","blocked_by_adjudication":false}],"feed_verdict":"NO runtime feed; replay-corpus only; requires owner amendment of docs/BOUNDARIES.md out-of-scope before any annotation design"}
```

Skipped: line-level anchors (no shell this run), issue bodies beyond one-line change spec, moderation/persona roles (no humans). Add when: grep pass returns exit 0 and owner authorizes A4.