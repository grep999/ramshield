# RamShield launch-prep plan (grounded on /home/m/Downloads/Freepi Bots.pdf, 2026-12-12)

Sources: PDF checklist (39 items, 4 go/no-go blocks, gate), hive round 1df1402e
(reviewer + glm53flash, blackboard mode), verified against local checkout at
ae42b53f. Maestro lane BLOCKED (no `maestro` binary); this file is the ledger.

## Already shipped (before this plan — do not redo)
- R2 pin bump: QUICKSTART.md 0.7.0 -> 0.7.1, raw URL now refs/tags/v0.7.1.
- R2 pin check: claim_guard.sh checks README.md + QUICKSTART.md pins against
  newest tag (ci.yml runs it). Zero stale pins verified.
- R1 partial: guard scans docs/ minus docs/archive/** minus docs/BENCHMARKS.md.
- R8 partial: comparison docs glyph/metric rows removed (guard PASS).

## Corrected findings from hive (verified, not raw agent text)
1. Archive name: doc says `BENCHMARKS_0.3.4.md` but git history shows no 0.3.4
   provenance for the numbers -> use `docs/archive/BENCHMARKS_0.3.4.md`
   with do-not-cite header (agent finding 8; version claim itself unsourced).
2. feat/ is NOT empty: 6 design docs (bgp x3, mesh x3). Move them with the
   audit artifacts, then rmdir feat/. Doc's "delete" would lose content.
3. The 8 audit/process artifacts contain ZERO perf numbers -> safe to move
   into docs/process/ under the widened gate (agent finding 5 resolved).
4. Window arithmetic: doc item times sum ~2.5x the 360-min window. Resolution
   (agent finding 1+2): all drafting is pre-window (Mon-Tue); Wed 15:00-21:00
   holds only gate run + posting + monitoring. No trim-vs-move needed.
5. R2/R9 contradiction (doc: "leave for Sunday" vs "re-record tonight"):
   pin already landed tonight, so recordings can proceed; gate-widen PR still
   goes in the ONE Sunday PR as the doc requires.

## Execution plan

### Pre-window (Mon-Tue evenings; agent-writable in local checkout)
| Block | Items | Min | Owner |
|---|---|---|---|
| A. R1+R5 finish | archive BENCHMARKS.md -> docs/archive/BENCHMARKS_0.3.4.md w/ header; move 8 audit artifacts + 6 feat/ docs -> docs/process/; rmdir feat/; re-run guard | 30 | agent |
| B. Drafts | launch-kit.md we->I sweep (R4, 10); README above-fold final (90); post #1 dev.to draft (60); r/selfhosted rewrite (90); 12-answer comment bank (120) — drafted pre-window, not posted | 370 (spread over evenings) | agent drafts, human edits |
| C. Triage (human, GitHub) | R6 close 13 stale draft PRs one honest line each (20 min trim), prune 145->10 branches behind tags (30), issues 12->8 + 3 good-first (45); R4 description: drop 'Autonomous', add 'Not a WAF - limits published' (5); homepage off QUICKSTART blob (5); #99 'forgerable' typo fix (2); label #99/#100/#101 known+scoped (R3, 5) | 140 | human (API/UI writes) |
| D. Sunday PR | ONE PR 'chore(prep): tighten claim gate to docs/, fix stale pin' — the R1/R8 remainder; merge once CI settles | 15 | human |

### Capture (Sat-Mon; cannot live in Wed window)
- Clean-VM Debian 12 + Ubuntu 24.04, both install paths, wall-clock (75)
- docker compose up smoke (45); uninstall vs UNINSTALL.md (20)
- Terminal recording install->...->WAL recovery at 0.7.1 (60); 3 stills (25)
- R9 GIF re-record <=18s at 0.7.1, honest caption (45)
Real capture cost ~270 min (doc table undercounted 85 min — agent finding 2).

### Wed 16 Dec 15:00-21:00 (six-hour window; human + agent verify)
1. Gate run: all 12 tickables; fake ops/s line tested on scratch file LOCALLY,
   never pushed (agent finding 6 — a pushed red check hands HN a screenshot)
2. master last commit = prep commit, CI green, nothing red open
3. Post: HN first person, gate-led, mesh paragraph (#99/#100/#101 named
   known+unfixed, single-host supported), no number, no dig, one URL
4. dev.to + Discussion posts; 7-day reply-only monitoring begins
5. If window not booked: post moves to Thu 17 Dec (doc's own clause)

## Top-3 pitch-kill risks and de-risk status
1. R1 unretained numbers in unguarded file — gate widened (shipped); archive
   + do-not-cite header = Block A. Story angle kept.
2. R2 stale pin on homepage — shipped today; homepage URL change in Block C.
3. R3 open mesh issues — banner + labels Block C; HN body names them first.

## Agent right-now queue (local checkout, no push)
Block A entirely (git mv + header + guard re-run). No other agent action
until human confirms calendar split.
