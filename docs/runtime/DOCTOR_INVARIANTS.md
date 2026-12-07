> **Current-version applicability (2026-12-07):** Carried forward to current `master` baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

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
