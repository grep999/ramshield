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
