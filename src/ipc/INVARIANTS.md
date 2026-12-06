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
