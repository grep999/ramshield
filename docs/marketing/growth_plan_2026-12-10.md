# RamShield growth plan (G1)
hive run: 4fad9efd-d4f1-4ac5-8314-8475ef1026d4 · agents: particle, nemotron
Status: DRAFTS ONLY. Owner is the only sender. Nothing sent/starred/voted/pumped.
Claim-guard: PASSED after fixes (see claim_audit_2026-12-10.md; defects below resolved).

---

## Gate before any listing / Show HN

- `README.md:5` uses reserved verb `blocks`. Replace with `drop` / `enforce at XDP`.
- Delete the performance block. It contains figures held by `docs/BOUNDARIES.md` "Evidence boundary"
  (single historical run, raw data not in-tree). Do not repeat the values anywhere.
- Delete the Architectural Comparison rows. G6-blocked: unsourced vendor cells + ❌ glyph negatives.
- Drop any claim of shared fleet/mesh signaling. `ramshield-mesh` is "disabled in production"
  (`README.md` module table), so no fleet-signal capability may appear in copy.
- GitHub About = tagline. Listing crawlers (libhunt/AlternativeTo) mirror repo metadata, so the
  repo description/README lead must be claim-clean before listing. (Crawl behavior ASSUMED —
  verify at submission time.)

## Canonical copy

Tagline, 20 words:
`Self-hosted XDP/eBPF L3/L4 ingress defense for one Linux host. Single Rust binary, local WAL durability, no cloud or threat-feed dependency.`

80-char use:
`Self-hosted XDP/eBPF L3/L4 ingress defense for one Linux host.`

Never in any draft: eps/RSS/latency · competitor names+stats · `blocks` as marketing verb ·
`fleet`/`mesh`/`FlowSpec` as capability · deployment/customer counts > 0.

## (1) Directory submission pack

Submission-policy rules below are ASSUMED from each list's public conventions; verify against the
target list's CONTRIBUTING at PR time. License fact is VERIFIED: `Cargo.toml:30` `license = "MIT"`,
`LICENSE` present.

| Target | Paste text | Rule it must satisfy | Status |
|---|---|---|---|
| **awesome-rust** | `- [ramshield](https://github.com/grep999/ramshield) - Self-hosted XDP/eBPF L3/L4 ingress defense for one Linux host.` | PR to list; alphabetical; single-line desc; OSS + license file (VERIFIED MIT). Category ASSUMED. | PASS text / owner-authorized PR |
| **awesome-xdp** | `- [RamShield](https://github.com/grep999/ramshield) - Self-hosted XDP/eBPF L3/L4 ingress defense for one Linux host.` | XDP/eBPF-relevant (VERIFIED via `crates/ramshield-xdp`); alphabetical; single-line desc; link resolves. | PASS |
| **awesome-selfhosted** | ``- [RamShield](https://github.com/grep999/ramshield) - Self-hosted XDP/eBPF L3/L4 ingress defense for one Linux host. ([Source Code](https://github.com/grep999/ramshield)) `MIT` `` | Free/OSS + license file (VERIFIED); self-hostable; no proprietary service; source link. Stability rule ASSUMED. | BLOCKED: version skew (see below) |
| **AlternativeTo** | Name `RamShield`; URL repo; license `MIT` (VERIFIED `Cargo.toml:30`); platform `Linux`; tags `security, ddos-mitigation, self-hosted, xdp`; desc = tagline | Real installable software; no invented ratings/user counts; license + platform fields. | PASS |
| **libhunt** | Auto-ingested GitHub repo; claim listing; desc = tagline; tags as above | Mirrors GitHub metadata → repo description/README lead must be claim-clean first. | BLOCKED on repo metadata fix |
| **r/selfhosted** | Title: `RamShield – self-hosted XDP/eBPF L3/L4 ingress defense, one Rust binary` | Self-hostable + license/source (VERIFIED); no referral links. Self-promo ratio + flair name ASSUMED — read sub rules at post time. | owner account eligibility; DRAFT only |

Version skew (VERIFIED): root `Cargo.toml:28` `version = "0.7.0"`; `crates/ramshield-mesh/Cargo.toml`
`version = "0.3.0"`; `crates/ramshield-bgp/Cargo.toml` `version = "0.1.0"`. Unify before
awesome-selfhosted "stable release" listing.

## (2) Launch checklist — drafts only

| # | Draft | Artifact | Claim-guard |
|---|---|---|---|
| 1 | Show HN | `docs/marketing/drafts/hn_show.md` — title `Show HN: RamShield – self-hosted XDP/eBPF ingress defense in one Rust binary`; body = tagline + userspace build/run + limits sentence; first comment discloses real traction (stars/forks measured at post time, 0 production deployments), MIT, solo dev | PASS if gate done; userspace `--no-xdp` satisfies "runnable" |
| 2 | Reddit r/selfhosted | `docs/marketing/drafts/reddit_selfhosted.md` — same body; explicit MIT + source; feedback framing | PASS text / owner account promo ratio |
| 3 | Blog 1: local-only detection | `docs/marketing/drafts/blog_01_local_first.md` — no feed dependency; cite `docs/BOUNDARIES.md`; no numbers | PASS |
| 4 | Blog 2: XDP without cloud | `docs/marketing/drafts/blog_02_xdp.md` — mechanism only; `crates/ramshield-xdp`; no FlowSpec claim | PASS |
| 5 | Repo cleanup | edit `README.md` lead, remove performance block, remove comparison table, remove fleet sentence; GitHub About = tagline | gating item |

## (3) Traction tracker

`docs/marketing/traction.csv` (append-only; one row per measurement date; values captured from a real
source at that date, never projected):

```csv
date,source,stars,forks,production_deployments,evidence_note
```

Rules: `source` ∈ `github_api|gh_cli|manual_ui`; `production_deployments` stays literal `0` until an
`evidence/` artifact exists; no delta/target columns. Fork count is recorded only from a live capture,
not asserted here.

## Order

1. Repo cleanup (gate) → 2. blogs → 3. Show HN → 4. Reddit → 5. directories after version unify.

Owner decisions: version string; tracker choice; final GitHub org/repo name.

Skipped: per-listing submission-state tracker. Add when >1 listing live.
