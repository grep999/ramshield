# Root Library Facade — Invariants

**Current-version applicability (2026-12-07):** Carried forward to current `master` baseline `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`. Source conformance remains **UNVERIFIED**.

**Source:** `src/lib.rs`  
**Code baseline:** `6acfb5aff6f5364cd4fec6da18336f1231e2ce1d`  
**Status:** specification carried onto current master; source conformance remains unverified.

The root library is a facade over workspace crates. It may re-export canonical APIs and provide narrow process utilities; it must not create parallel domain authority.

## Local invariants

1. Public domain types and engines are re-exports of their owning workspace crates; the facade does not define competing representations or duplicate authoritative state.
2. Re-exported APIs preserve the owning crate's feature/availability contract; the facade must not imply that optional integrations are active merely because a type is re-exported.
3. The panic hook is installed deliberately at process startup, before worker/listener creation, and is not repeatedly replaced during runtime.
4. Panic formatting is best-effort and must not itself panic; timestamp formatting is UTC RFC 3339 and handles the supported Unix timestamp range without unchecked overflow.
5. Panic diagnostics must not disclose secrets, authentication material or sensitive configuration values; payloads are untrusted diagnostic input.
6. Facade-level utility functions do not mutate Store, WAL, enforcement or dataplane state.

## Proof obligations

Public API/re-export feature matrix; duplicate type/state search; panic-hook call-site inventory; repeated installation behavior; panic payload types and redaction; timestamps before/after epoch and supported integer boundaries.
