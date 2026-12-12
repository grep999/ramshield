> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 6, HEAD `02368628`):** CLI invariants 1,4 re-opened at source — CLI is external IPC client via protocol crate (`src/bin/cli.rs` present); protocol framing/auth/replay in `crates/ramshield-protocol/src/auth.rs:95-111` (cycle 4). Invariants 2,3,5-7: **UNVERIFIED** here. Tests: `cargo test -p ramshield --lib dashboard --offline` 40 passed EXIT 0 cycle 5 (CLI bin builds in workspace cycle 2).

---

# CLI Client — Invariants

CLI is an external IPC client, not privileged in-process Store/enforcement access.
1. Use documented protocol version, framing, authentication and replay.
2. Local validation improves UX; server validation remains authoritative.
3. Secrets come from protected sources and are never echoed/logged or placed in argv where avoidable.
4. Timeouts and response sizes are bounded.
5. Client timeout is unknown outcome, not proof of no commit; retry must be idempotent or carry request identity.
6. Output distinguishes accepted, queued, committed and projected.
7. Exit status accurately represents server response and transport ambiguity.
Transition: command -> typed Request -> authenticated frame -> server role authorization -> handler -> queue -> typed response.
