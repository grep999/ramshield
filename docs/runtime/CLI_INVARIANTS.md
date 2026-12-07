> **Current-version applicability (2026-12-07):** Carried forward to current `master` baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](../../docs/INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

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
