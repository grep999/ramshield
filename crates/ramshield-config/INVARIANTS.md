> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 2, HEAD `02368628`):** Config invariants 5-6 re-opened at source — bounded field/cross-field validation (`crates/ramshield-config/src/validate.rs:12-102+`, `bail!` per field). Invariant 8 / CF-09: **VIOLATED** — `deny_unknown_fields` absent workspace-wide (grep count 0 in `crates/ramshield-config/src`), unknown keys still silently ignored. Invariants 1-4, 7, 9-12: **UNVERIFIED** here. Tests: workspace suite PASS exit 0 cycle 2 (config crates included).

> **2026-12-13 phase-0 patch baseline (HEAD `eec33f94`):** Doc-drift sync only — baseline bumped from the stale `02368628` reference. No invariant text changed. CF-09 (`deny_unknown_fields` absence) and CF-04 (unblock tombstone capacity gate) dispositions above remain as previously recorded; the 2026-12-13 patch set did not alter the config crate.

> **2026-12-13 audit follow-up (HEAD `276cad11`):** Invariant 8 / CF-09: **SATISFIED** at source — `deny_unknown_fields` present on all 9 config sections (`sections/{wal,forecasting,dashboard,engine,bgp,detection,xdp,ipc,security}.rs`) plus `lib.rs` top-level config (16 sites, verified by grep). The 2026-12-11 F-06 note above predates the fix and is historical.

---

# ramshield-config — Invariants

**Meaning:** validated process policy input. A parsed or ArcSwap-published Config is not proof every live component applied it.

**Modules:** `sections/*` typed domains; `env.rs` override parsing; `net.rs` bind/proxy interpretation; `validate.rs` field/cross-field checks; `lib.rs` load/merge/publish.

## Local invariants
1. Effective config = file parse + environment overrides + validation of final merged value.
2. Parse, override or validation failure returns error; no partial config is published.
3. Public binds require corresponding authentication/security prerequisites.
4. Secret fields are redacted on output; redaction placeholder is rejected on input.
5. Every duration, count, capacity, prefix, worker count, queue, Argon2 cost and integer conversion has safe lower and upper bounds.
6. Cross-field dependencies are validated together; enabling a feature requires keys, roles, paths and compatible settings.
7. IPC key IDs are unique, key material valid, required roles resolved before listener start.
8. Unknown keys are rejected or surfaced; security typos cannot silently retain defaults.
9. Defaults are safe and documented.
10. Environment parsing is typed/fail-fast and cannot bypass validation.
11. ArcSwap publication is atomic, but components may have copied startup settings. Reload must apply live or report restart-required.
12. Dashboard cannot claim runtime reconfiguration from ArcSwap store alone.

## Transitions
main loads final config before services; Engine passes startup config; dashboard validates candidate, classifies changed fields, applies live consumers or reports restart-required; each consumer has one documented interpretation of each field.

## Proof obligations
File/env precedence, invalid merged config, public-bind prerequisites, duplicate/missing roles, unknown keys, integer boundaries, all duration extremes and per-consumer reload behavior.
