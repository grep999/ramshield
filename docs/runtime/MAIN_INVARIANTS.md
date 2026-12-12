> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 5, HEAD `02368628`):** Main invariants 1-3,5,7,10 re-opened at source — `src/main.rs:82` `main() -> Result`, Engine constructed from validated config+store+metrics `:195`, signals converge at `:267-269` (SIGINT/SIGTERM/SIGHUP unix), dashboard serve after engine `:249`. Invariants 4,6,8-9: **UNVERIFIED** here. Tests: `cargo test -p ramshield --lib --offline` dashboard 40 passed EXIT 0 cycle 5.

---

# Process Entrypoint — Invariants

The binary entrypoint owns CLI/config selection, signals and process lifecycle; it does not duplicate domain policy.
1. Resolve arguments/config path before services.
2. Load, merge and validate final config before listeners or privileged integrations.
3. Do not serve until Engine startup handshake succeeds.
4. Startup errors are visible and non-zero; no silent empty-state startup.
5. Signals converge on one shutdown path.
6. Shutdown is bounded and joins Engine/workers; no blind sleep instead of lifecycle synchronization.
7. Exit status reflects startup/runtime failure.
8. Process privileges/systemd sandbox must permit configured XDP/SYNPROXY operations.
9. Never log secrets.
10. Entrypoint never mutates Store/XDP.
Transition: CLI -> config -> Engine -> startup handshake -> serve -> signal -> Engine shutdown -> joins -> exit.
