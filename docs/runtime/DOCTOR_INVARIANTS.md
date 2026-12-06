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
