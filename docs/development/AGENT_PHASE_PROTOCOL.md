# RamShield Agent Phase Protocol

**Status:** active operating protocol
**Spine:** Maestro lifecycle (`GROUNDING → MOMENTUM → MASTERY → REPETITION`), see `docs/STAGE_MODEL.md` conventions.
**Rule:** every phase runs **exactly 3 iterations** and must pass its **health gate** before the next phase starts. Each iteration is a fixed lens (breadth → depth → convergence), never "do it again and hope".

This protocol wires the repo's existing gates (`scripts/verify.sh`, `scripts/review_pipeline.sh`, `scripts/qualification_check.sh`, `scripts/audit_verify.sh`, `scripts/backlog_gate.sh`) and the **hive agent army** (`http://127.0.0.1:8788`) into four phases.

---

## 0. Vocabulary (fixed — do not invent new terms)

| Term | Meaning |
|---|---|
| **Evidence class** | `VERIFIED` (executed, exit 0) · `OBSERVED` (read, cited) · `INFERRED` · `ASSUMED` · `PLANNED` · `BLOCKED` · `SUPERSEDED` |
| **Verdict** | `PASS` · `FAIL` · `BLOCKED` · `CONDITIONAL` |
| **Boundary** | An explicit limit that a phase may not cross (scope / permission / stop) |
| **Health gate** | The objective check set that must be green to exit a phase |
| **Iteration** | One full lens pass over the phase's work; three per phase |

A claim's evidence class is mandatory. `VERIFIED` requires an executed command with exit code and captured output. `OBSERVED` requires `file:line`. Anything else is not a pass.

---

## 1. The four phases

| # | Phase | Maestro stage | Question it answers | Hive role |
|---|---|---|---|---|
| 1 | **PROCESS** | GROUNDING | What is real, in scope, and next? | `savant` + `deepseek` fanout for independent reality reads |
| 2 | **FINDINGS** | MOMENTUM (research) | What is wrong, and how bad? | blackboard: 5 agents (`savant,deepseek,glm53flash,qwenf,particle`) |
| 3 | **VERIFICATION** | MOMENTUM (evidence) | Does the evidence actually prove the fix? | `reviewer` re-runs each claimed gate read-only |
| 4 | **REVIEW** | MASTERY + REPETITION | Does it hold under independent challenge? What did we learn? | `copilot` independent reviewer + `learner` |

Phases are **sequential**. A phase does not start until the previous phase's health gate is green. FAIL in any phase returns to phase 2 (FINDINGS) for that item only; it does not restart the whole run.

---

## 2. Per-phase definition

Each phase declares: **entry boundary**, **3 iteration lenses**, **health gate**, **exit boundary**.

### Phase 1 — PROCESS (12 min budget)

- **Entry boundary:** a concrete task/scope statement exists; the repo is at a known `git rev-parse HEAD`; `git status --short` captured.
- **Permission boundary:** read-only. No edits, no commits, no `cargo update`.

| Iter | Lens | Required output |
|---|---|---|
| 1.1 | **Reality** | `git rev-parse HEAD`, branch, `git status --short`, changed-file inventory |
| 1.2 | **Scope** | in-scope files/symbols, out-of-scope list, affected callers (`grep` whole tree incl. `tests/`) |
| 1.3 | **Plan** | the bounded increment + acceptance criteria + which gates in §4 will judge it |

- **Health gate:** HEAD recorded · changed files enumerated · scope boundary written · acceptance criteria named. All four present = healthy.
- **Exit boundary:** hand a Grounding Packet (§3) to FINDINGS.

### Phase 2 — FINDINGS (per-item, 15 min budget)

- **Entry boundary:** Grounding Packet accepted.
- **Permission boundary:** read-only. Findings are claims, not edits.

| Iter | Lens | Required output |
|---|---|---|
| 2.1 | **Breadth** — hive blackboard | dispatch 5-agent blackboard review of the diff/scope; collect every candidate finding |
| 2.2 | **Depth** — adversarial | for each candidate: reproduce at current HEAD, assign severity (P0–P3/INFO) + evidence class, discard claims the source contradicts |
| 2.3 | **Convergence** | dedupe by mechanism, rank, publish the findings table with `file:line` |

Hive dispatch (always include hive — mandatory):
```bash
# write payload {goal, mode:"blackboard", agents:[...], context:[diff file], outDir}
curl -s -X POST localhost:8788/api/hive -H 'content-type: application/json' --data-binary @payload.json
# poll: curl -s localhost:8788/api/hives  -> status done|error
```

- **Health gate:** every finding has severity + evidence class + `file:line`; every hive finding re-opened in source (subagent claims are self-reports); no `UNVERIFIED` row left unnamed.
- **Exit boundary:** findings table + ranked fix list handed to VERIFICATION.

### Phase 3 — VERIFICATION (per fix, 20 min budget)

- **Entry boundary:** findings table with at least one actionable item.
- **Permission boundary:** write allowed for the fix only; no scope expansion; no commit until phase 4 PASS.

| Iter | Lens | Required output |
|---|---|---|
| 3.1 | **Fix + narrow test** | apply minimum patch; run the single crate test; capture exit code + counts |
| 3.2 | **Teeth** | revert the exact fix line, prove the regression test FAILS, restore, prove PASS |
| 3.3 | **Gates** | run the touched crates' full test + `clippy -D warnings` + `fmt --check`; hive `reviewer` independently re-runs and confirms |

- **Health gate (all must be true):**
  - `cargo test -p <crate>` → 0 failed (evidence class VERIFIED)
  - `cargo clippy -p <crate> --all-targets -- -D warnings` → exit 0
  - `cargo fmt --all -- --check` → exit 0
  - regression test proven to fail-without-fix (3.2 captured)
  - hive `reviewer` returned PASS on the exact diff
- **Exit boundary:** Verification Packet handed to REVIEW. Any red gate → return to 2.2 for that item, not the whole phase.

### Phase 4 — REVIEW (15 min budget)

- **Entry boundary:** Verification Packet green.
- **Permission boundary:** reviewer is read-only; only the orchestrator may commit, and only after PASS.

| Iter | Lens | Required output |
|---|---|---|
| 4.1 | **Independent challenge** | hive `copilot` (separate from author) + blackboard re-read the **exact diff**; reproduce claims |
| 4.2 | **Verdict** | `PASS` / `CONDITIONAL` (list conditions) / `FAIL` (→ 2.2) / `BLOCKED` (park, keep state) |
| 4.3 | **Repetition** | hive `learner` records durable lessons; reconcile intent vs outcome; update BACKLOG; decide next cycle |

- **Health gate:** verdict issued with evidence · conditions listed · learning recorded · no `FAIL` left unresolved.
- **Exit boundary:** PASS → eligible to commit (owner-authorized) + next cycle GROUNDING. CONDITIONAL → commit with named open risks. FAIL/BLOCKED → no commit.

---

## 3. Packet contracts (handoff)

Every phase handoff is a packet. Minimum fields (missing field = BLOCKED):

```
schema_version, run_id, phase, iteration, cycle
head_sha (40-char), branch, changed_paths[]
claims[]: { id, file:line, severity, evidence_class, verdict, evidence }
gates[]:  { name, command, exit_code, counts, evidence_class }
conditions[] / blockers[]
next_action
timestamp (tz)
```

Rules:
- `PASS` requires every gate `VERIFIED` with exit 0 **and** candidate SHA unchanged.
- `SKIPPED`, `NOT RUN`, stale SHA, or empty output is **never** PASS — it is `BLOCKED`/`FAIL`.
- A hive subagent's self-report is `OBSERVED` until the orchestrator re-runs it → then `VERIFIED`. Never promote on the report alone.

---

## 4. Boundaries (global — apply in every phase)

**Scope boundary**
- Fix the named defect + directly necessary consequences only. Adjacent issues → new finding, not silent expansion.
- No dependency additions, no reformatting of untouched files, no drive-by refactors.

**Permission boundary (stop-and-ask)**
Explicit owner authorization required before: commit · push · merge · release · deploying · deleting branches/tags · touching production defaults · enabling mesh/experimental features.

**Stop rules (halt the run, preserve state)**
- Same hypothesis fails **twice** → root-cause task required before a third attempt.
- A P0/data-loss/security defect is found mid-verification → stop, report, do not layer another fix.
- Source of truth moves (HEAD changes under you) → candidate stale, re-ground.
- Approval authority ambiguous → stop.

**Health definition (whole run)**
A run is **healthy** only when, at the final cycle: all four phase gates are green on one immutable SHA, every finding has a closed disposition, the hive reviewer PASSed that exact SHA, no `UNRESOLVED`/`FAIL` rows remain, and limitations are documented.

---

## 5. Hive integration (always on)

The hive army participates in **every** phase — it is not optional:

| Phase | Hive mode | Agents | Consumes | Produces |
|---|---|---|---|---|
| PROCESS | `fanout` | `savant`,`deepseek` | scope note | independent reality reads |
| FINDINGS | `blackboard` | `savant,deepseek,glm53flash,qwenf,particle` | diff context file | candidate findings (deduped) |
| VERIFICATION | `fanout` | `reviewer` | fix diff | independent gate re-run |
| REVIEW | `blackboard` | `copilot` + 5 | exact diff | verdict + lessons |

- Start/health: `curl -s localhost:8788/api/status`. Restart if dead; never fake a dispatch.
- Every hive result is re-opened in source before it can become `VERIFIED`.
- Hive down = phase `BLOCKED`, not skipped.

---

## 6. Existing tools (do not re-implement)

| Gate | Command | Judges |
|---|---|---|
| Full build+test+smoke | `scripts/verify.sh` | workspace release gate (slow) |
| Review pipeline | `scripts/review_pipeline.sh` | fmt→check→clippy→test→runtime artifacts |
| Qualification matrix | `scripts/qualification_check.sh [--quick|--json]` | per-row pass/partial/fail |
| Audit verify | `scripts/audit_verify.sh [--quick]` | workspace tests + git/branch state |
| Backlog gate | `scripts/backlog_gate.sh` | fmt + tpacket + check |
| Scorecard | `scripts/scorecard_verify.py` | maturity scorecard |

Narrow per-item gates during VERIFICATION use `cargo test -p <crate>`, `cargo clippy -p <crate> ...`, `cargo fmt --all -- --check` — cheapest first.

---

## 7. One-line operating loop

```
GROUNDING (3 iters) → [gate] → FINDINGS (3 iters, hive blackboard) → [gate]
→ VERIFICATION (3 iters, fail-without-fix proof) → [gate]
→ REVIEW (3 iters, hive copilot verdict + learner) → [gate] → commit (owner-auth) → next cycle
```

Each `[gate]` is the phase health gate in §2. Each phase = exactly 3 iterations. A red gate loops the **item**, not the phase.
