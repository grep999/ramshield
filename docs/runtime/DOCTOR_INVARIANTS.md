> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 6, HEAD `02368628`):** Doctor invariants 1,2 re-opened at source — `--doctor` dispatches to `ramshield::doctor::run` and exits with its code, no Engine/Store startup (`src/main.rs:99-101`); subsystem arg validated `:35-44`. Invariants 3-7: **UNVERIFIED** here. Tests: `cargo test -p ramshield --lib doctor --offline` (filter) EXIT 0 cycle 2 workspace.

---

# Doctor / Diagnostics — Invariants

Doctor is diagnostic and read-only; it must not silently mutate security state.
1. Read-only checks never modify firewall, XDP, WAL, config or Store.
2. Each check distinguishes pass/fail/warning/not-applicable; unknown is not pass.
3. Report actual runtime state, not config intent.
4. Redact secrets and sensitive paths.
5. External commands use fixed argument arrays, bounded timeout and output.
6. Suggestions are distinct from automatic remediation.
7. Health conclusions follow Engine protection-state semantics.
Transition: read validated config/component status; never become alternate boot or enforcement coordinator.
