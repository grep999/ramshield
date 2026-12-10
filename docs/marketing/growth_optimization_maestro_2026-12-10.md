# RamShield growth optimization (Maestro × hive)
hive run: 40819d6a-624f-4915-a6d0-0f5976addf8b · agents: savant, deepseek, glm53flash, qwenf, particle · mode: blackboard
Structure: GROUNDING → MOMENTUM → MASTERY → REPETITION (repo AGENT_PHASE_PROTOCOL). DRAFTS ONLY.

---

# RamShield growth plan — MAESTRO synthesis

Grounding: `docs/marketing/GAP_CLOSURE_PLAN.md`, `growth_plan_2026-12-10.md`, `competitive_matrix_2026-12-10.md`, `README.md`, `docs/BOUNDARIES.md`, `Cargo.toml`.
Fact classes inline: (O) observed, (A) assumed, (P) planned. No publish/send/star/vote. Agents draft; owner sends.

## MOMENTUM — single highest-leverage action

**One repo front-door commit: README + `docs/` claim cleanup, plus GitHub About/topics set by owner. Not Show HN.**

Why: every channel funnels through repo metadata. HN traffic lands there first. Current front door contradicts itself in ~10 seconds:

- `README.md:5` "Detects and blocks" vs reserved verb policy in `docs/BOUNDARIES.md` (O)
- `ramshield-mesh` row says "disabled in production" but README later claims "trusted RamShield fleet signals" (O)
- `README.md:136` "RTBH/FlowSpec speaker" vs `BOUNDARIES.md:15` FlowSpec/RTBH out of scope (O)
- Performance block holds figures the evidence boundary withholds (O)
- Comparison table carries unsourced competitor cells + glyph negatives (O)

HN is one-shot. Gate is durable. Ship gate first.

## Repo-cleanup gate — blocks ALL listings and Show HN

Split in two. Part A needs no decision; do it day 0. Part B waits on owner ruling.

### Part A — pure deletion/edit, no decision (agent drafts diff, owner merges)

| # | Target | Action | Evidence |
|---|---|---|---|
| A1 | `README.md:5` "Detects and blocks" | Marketing verb → `drop` / `enforce at XDP` | `docs/BOUNDARIES.md` reserved verb (O) |
| A2 | README "Performance & Benchmarks" block | Delete entirely. Do not restate values anywhere | `docs/BOUNDARIES.md` evidence boundary; `GAP_CLOSURE_PLAN.md` "do not repeat publicly" (O) |
| A3 | Same as A2 in `docs/BENCHMARKS.md`, `docs/REPRODUCE.md`, `docs/ENGINE_COMPARISON.md`, `docs/DEMO_TRANSCRIPT.md` | Sweep + delete held numbers. README links them, so deleting only README leaks | links present in README Documentation line (O); file contents (A) until grepped |
| A4 | README "Architectural Comparison" table | Delete whole table | G6 OPEN; skills `comparison-tables-need-evidence-class-per-cell-and-no-glyph-negatives`, `named-mechanism-claims-need-behavior-anchor` (O) |
| A5 | README "trusted RamShield fleet signals" sentence | Remove fleet claim | `ramshield-mesh` row "disabled in production" (O) |
| A6 | README module table coined labels: `CRC32-C` (comparison row), "Stateless XDP PPS Budgets", "Prefix Strain Field", "CRDT Aworset" | Audit module table too, not only comparison table. Keep label only if a module behavior anchors it | skill `named-mechanism-claims-need-behavior-anchor` (O) |
| A7 | GitHub About + topics | Description = `Self-hosted XDP/eBPF L3/L4 ingress defense for one Linux host.`; topics `xdp, ebpf, ddos, self-hosted, rust, linux, security`. Agent drafts, owner sets | crawler mirroring (A); topics indexing (A) |
| A8 | Version pin in README install one-liners (`--version 0.7.0`, both kernel + userspace) | Reconcile with version decision; check crate manifests use `version.workspace` before assuming 1 edit | `Cargo.toml:28` 0.7.0; mesh 0.3.0; bgp 0.1.0 (O); workspace inheritance (A) |
| A9 | Install one-liner reachability | Fetch `raw.githubusercontent.com/grep999/ramshield/master/scripts/install.sh` (200?) and confirm a `0.7.0` release asset resolves. Default branch may be `main` → 404 on launch day | branch name (A); asset (A) |
| A10 | Install trust path | Add `sha256sum`/GPG verify snippet to `docs/QUICKSTART.md` + per-release checksum. `curl \| sudo bash` will be the top HN objection | install commands in README (O) |
| A11 | Tagline `L3/L4` | Verify BOUNDARIES scopes L4 before freezing into About. SYNPROXY/forward proxy is L7-adjacent | `docs/BOUNDARIES.md` (A pending read) |

### Part B — decision-gated (owner ruling first)

| # | Target | Action | Evidence |
|---|---|---|---|
| B1 | `README.md` module row, "Where It Loses", "Security Gateway Architecture" (3+ sites, one names `ExaBGP` while tree has `ramshield-bgp`, one says stale "0.6") | Owner rules: (a) keep safe copy `optional eBGP RTBH escalation, off by default` and carve local RTBH /32 out of BOUNDARIES, or (b) drop BGP from all copy. Then rewrite all 3 sites + `docs/SECURITY_GATEWAY.md` + `docs/BOUNDARIES.md:15` in same commit | `README.md:136` vs `BOUNDARIES.md:15` (O); `flowspec.rs` + SAFI 133 partial (O per matrix doc) |
| B2 | Version strategy | Unify to `0.7.0` or document skew. Blocks awesome-selfhosted | three versions (O) |
| B3 | GitHub org/repo name | Decide **before** A7/A8. `grep999/ramshield` is hardcoded in badges, install URLs, clone URL. Rename later breaks every listing link | README URLs (O) |

### Gate exit criterion

Do **not** use `grep -c blocks`. Legit uses must survive: `ramshield-cli block <ip> --reason manual --ttl 300`, `unblock`, `unblock-cidr`, "Blocks have TTLs", "announces BLACKHOLE /32 per blocked IPv4" (O, README). Sweep **quoted marketing phrases**, prose only:
`Detects and blocks` · `eps` as a performance figure · `fleet` as a signal source · `FlowSpec` as capability · `CRC32-C` · `Stateless XDP` · competitor names+stats.
Exit = zero marketing-phrase hits in `README.md` + `docs/**`. Raw token count is not the gate.

## 30-day sequenced presence plan

| P | Days | Action | Owner | Agent | Exit |
|---|---|---|---|---|---|
| P0 | 0–3 | B3 name decision → Part A diff → owner merges + sets About/topics | decides name, merges, sets About | drafts README/`docs/` diff, topics array | phrase sweep clean; About live |
| P1 | 3–5 | B1 BGP ruling → Part B rewrite; B2 version unify; A9/A10 install check + verify snippet | rules BGP, picks version | drafts BGP rewrite + checksum block | BOUNDARIES reconciled; install URL 200 |
| P2 | 5–6 | Capture baseline `traction.csv` row **before** any launch | approves | appends live row | 1 baseline row exists |
| P3 | 6–8 | Show HN packet: title, body (tagline + `--no-xdp` runnable path + limits), first comment (live stars/forks, MIT, 0 deployments, solo dev), FAQ (root for XDP, no feed, no WAF, BGP off) | posts | drafts `docs/marketing/drafts/hn_show.md` | packet claim-guarded |
| P4 | 8–10 | r/selfhosted thread, same body, feedback framing | posts from eligible account | drafts `reddit_selfhosted.md` | draft ready |
| P5 | 11–18 | Directories in order: awesome-rust → awesome-xdp → AlternativeTo → awesome-selfhosted (only after B2). **Drop libhunt** — auto-ingest, no submission action exists | submits | drafts PR/listing text (tagline + `MIT` per `Cargo.toml:30`) | submissions sent |
| P6 | 12–20 | Blog venue decision + 2 posts (local-first, XDP-without-cloud) | picks venue (own domain / dev.to / GH Discussions) | finalizes drafts, no numbers, no FlowSpec | 2 posts live |
| P7 | 19–26 | Open 3 good-first-issues from `community_plan_2026-12-10.md` pool + templates | opens | drafts issue bodies | 3 issues open |
| P8 | 27–30 | Triage replies/PRs, merge doc fixes, weekly note | replies | compiles report | week-4 row appended |

No agent step sends, stars, votes, or posts.

## Weekly measurement loop

Location: `docs/marketing/traction.csv` (append-only) + `docs/marketing/weekly_<date>.md`.

```csv
date,source,stars,forks,production_deployments,evidence_note,gh_views,gh_uniques,gh_clones,top_referrers,top_paths,release_downloads,issues_opened,contributors_new,claim_sweep_hits
```

- `source` ∈ `github_api|gh_cli|manual_ui`.
- `production_deployments` stays literal `0` until an `evidence/` artifact exists (`GAP_CLOSURE_PLAN.md` grounding fact: 2 stars, 1 fork, 0 deployments).
- GitHub traffic API keeps **14 days only** → capture at launch +1d, +3d, +7d, then weekly Monday. A slipped week deletes the HN window permanently.
- `top_paths` + `top_referrers` order the next doc fixes with real data instead of guesses.
- `claim_sweep_hits` = marketing-phrase count from the gate sweep.
- No delta, target, or projection columns. A number not captured live is omitted, not estimated. Never print traction figures in copy.

## Findings that change the plan

- FlowSpec claim sites are plural (module row, "Where It Loses", Security Gateway), not one row. Cleanup must be exhaustive or the contradiction survives.
- Gate scope is `README.md` **+ `docs/**`**, not README. Held numbers are one click away via linked docs.
- `docs/BOUNDARIES.md:15` must be edited in the same commit as B1, else contradiction survives the sweep.
- Org/repo name is a P0 decision, not last. Rename breaks install URLs and every submitted listing.
- Raw token sweep is unachievable. Phrase-based sweep only.
- Competitive copy has zero publishable rows. Every competitor cell `[unverified]` → keep comparison prose out of all launch drafts until G6 is sourced.
- Perf figures (e.g. `761 GB/s` SHM) are plausibility risk independent of the evidence boundary. Reinforces full deletion over hedging.
- Planned P1/P6 doc fixes stay guesses until `top_paths` data exists.

## Owner decisions pending

1. BGP: carve local RTBH /32 out of BOUNDARIES, or drop BGP from copy (gates 3 docs + Part B).
2. GitHub org/repo name (gates About + all URLs).
3. Version strategy: unify to `0.7.0` or document skew.
4. Blog venue (none known to exist today, ASSUMED).
5. Tracker source: `gh` CLI vs API vs manual.

skipped: enterprise/sovereign SLA docs (G3/G8). Add when a paid SKU is approved by product-owner.
---

## Post-hive verification (evidence discipline — findings checked against repo)

**CRITICAL — default branch is stale (hive missed this):**
- `git ls-remote --heads origin` → default `refs/heads/main` at `bb1a6c1d`; `refs/heads/master` at `4470dd22`.
- `git rev-list --left-right --count origin/main...origin/master` → `0  1140`: **main is 1140 commits behind master** (main is a strict ancestor; master is the superset).
- Impact: the GitHub landing page, repo badges, and every listing crawler (libhunt/AlternativeTo) render `main` by default — a 1140-commit-stale front door. This overrides most downstream presence work until fixed.
- Fix (OWNER DECISION — repo setting + shared branch): either fast-forward `main` to `master` (`git push origin master:main`, ff-safe since main is an ancestor) or change the GitHub default branch to `master`. Not done unilaterally.

**A3 — REFUTED:** `docs/BENCHMARKS.md`, `REPRODUCE.md`, `ENGINE_COMPARISON.md`, `DEMO_TRANSCRIPT.md` each carry **0** of the held numbers (95 653 / 4496 / 222400 / 2606343 / 761 M / 7702531). Only `README.md:173-192` holds them. The sweep scope is README alone, not the linked docs.

**A9 — install reachability:** both `raw.githubusercontent.com/.../master/scripts/install.sh` and `.../main/...` return HTTP 200 today (both branches carry the scripts). No 404 risk currently, but the install pins `--version 0.7.0` while a `0.7.0` release asset was not verified — check before launch.

**A1/A2/A4/A5 — confirmed still present:** `README.md:5` "Detects and blocks"; perf block at :173-192; comparison table at :203-215 (fail2ban/CrowdSec cells); "trusted RamShield fleet signals" at :239.
