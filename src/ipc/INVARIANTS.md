> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 2, HEAD `02368628`):** IPC invariants 2-4 re-opened at source — absolute deadlines at `src/ipc/server/connection.rs:19,26,32,89-127` (first frame 10s `:26`, per-frame budget `idle.max(first)` `:116`, close on expiry `:119-127`); total-byte cap `:129`; line-length guard `:262`. Invariant 3: **IMPLEMENTED (source-verified wiring)**; socket-level trickle-close test still open (predicate-only tests `:427-463`). Invariants 1, 5-11: **UNVERIFIED** pending auth/handlers/shutdown pass.

---

# src/ipc — Invariants

**Meaning:** authenticated machine-to-machine ingress; transports typed protocol requests but cannot bypass domain validation or enforcement.

**Modules:** `mod.rs` exports; `server.rs` listener; `server/connection.rs` framing/deadlines; `server/auth.rs` key-role/auth integration; `server/handlers.rs` authorization/batch/dispatch; tests.

## Local invariants
1. Listener starts only after final config validation and key-role resolution.
2. Connection has bounded frame size, total bytes, rate, concurrency and idle/absolute deadlines.
3. Every frame, including subsequent frames, has absolute assembly deadline; trickle bytes cannot reset total deadline.
4. Max line length enforced while reading, before unbounded growth.
5. Authentication/replay complete before privileged handling.
6. Key role checked against operation class; valid MAC != authorization.
7. Every visited batch item consumes batch budget, including shed/ignored/rejected.
8. Queue full is explicit rejection; no cooldown/partial success.
9. Handler validates semantic fields before creating ConnectionEvent/EnforceCommand.
10. Errors bounded and secret-safe.
11. Shutdown stops accepts and closes active connections within grace.

## Transitions
protocol owns framing/MAC; connection owns deadlines; server owns role/routing; handlers create typed events/commands; detection gets telemetry; enforcement receives commands only through bounded queue.

## Proof obligations
Slowloris/trickle subsequent frame, oversized unterminated frame, invalid roles, replay, all-shed batch, queue-full retry, concurrency cap, auth failure and graceful shutdown.
