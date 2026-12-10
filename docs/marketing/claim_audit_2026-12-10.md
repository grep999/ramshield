# Claim-guardian audit (G9)
hive run: d7112c97-8c88-4a0c-8c69-e83f0711f529 · agents: savant, particle
Verdict: growth_plan FAIL, content_drafts FAIL. Drafts are NOT reviewable until fixed.

---

Ground truth: **2 stars, 0 deployments**.

## growth_plan_2026-12-10.md: FAIL

- `2 stars / 1 fork / 0 deployments` + traction row `2026-12-10,github_api,2,1,0` → fork `1` has no cite. Fix: cite github_api capture for forks, or drop fork field.
- `pre-1.0 version skew 0.7.0/0.3.0/0.1.0` → version numbers, no repo path. Fix: cite `crates/*/Cargo.toml` or delete numbers.
- `Sitewide 10% self-promo rule` → external rule asserted, no source. Fix: mark ASSUMED, read sub rules at post time.
- `OSS + license file matching MIT badge` / `` `MIT` `` → license claim, no path. Fix: cite `LICENSE` or `Cargo.toml` `license = "MIT"`, else mark ASSUMED.
- `alphabetical; one-line desc ends period` / `desc must not start A/An/The; stability requirement` → submission-policy facts, no source. Fix: mark ASSUMED, read list CONTRIBUTING at PR time.
- `libhunt/AlternativeTo ingest repo metadata; crawler leaks claims otherwise` → third-party crawl behavior asserted. Fix: mark ASSUMED or delete causal clause.
- `95 653 eps`, `266 KB`, RFC 9411 table → quoted inside deletion gate; must never leak. Fix: refer to "performance block" without repeating values.
- `fail2ban/CrowdSec` named in gate despite `Never in any draft: competitor names+stats`. Fix: say "comparison-table rows".

PASS: canonical tagline + 80-char copy grounded in `docs/BOUNDARIES.md` in-scope list; `0 deployments` matches ground truth; `blocks`/`fleet`/`FlowSpec` held out of copy.

## content_drafts_2026-12-10.md: FAIL

- `<60 ms` (checkpoint recovery) → performance number; violates `docs/BOUNDARIES.md` Evidence boundary and growth plan `Never in any draft: eps/RSS/latency`. Fix: delete number, keep "checkpoint recovery, reproduce via docs/REPRODUCE.md".
- `95 653 eps`, `4496 ops/s` → unbacked numbers printed verbatim. Fix: delete numbers, name README block only.
- `or README benchmark table` (glm blog 2 bullet 3) → table itself unpublishable per Evidence boundary. Fix: delete clause.
- `needs BGP FlowSpec/RTBH escalation` + `[Escalated via BGP FlowSpec/RTBH?]` → `docs/BOUNDARIES.md` out of scope lists `Anycast, BGP FlowSpec/RTBH, upstream scrubbing`; FlowSpec named as solution. Fix: replace with `upstream scrubbing (out of scope)`.
- `(17)`, `(15)`, `(14)` → wrong word counts (actual 16/14/13). Fix: delete parenthetical counts.
- `zero external dependency` → broader than `No external feed or cloud account required`. Fix: `no external feed or cloud dependency`.
- `No external reputation score decides blocks` (glm bullet 3; qwenf revised bullet 3) → reserved verb `blocks`. Fix: `decides drops`.
- `Deterministic.` / `Deterministic detection` → capability adjective, no behavior anchor. Fix: anchor to `crates/ramshield-detection/README.md` EWMA+CUSUM cite, or delete word.
- `RAMSHIELD_SYNPROXY__ENABLED=false` + `cite config.baseline.toml gate` → env var/config path absent from source material. Fix: cite actual config path from tree or delete.

PASS: `drops` used, `blocked` held; limits stated; no customer/deployment claim; `CRC32-C` / `Stateless XDP PPS Budgets` / `trusted RamShield fleet signals` only as violation quotes, not copy. Never reuse those terms in an artifact.

Verdict: **BOTH FAIL**. Fix listed items, re-audit.