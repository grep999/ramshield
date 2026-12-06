# Root Library Facade — Invariants

**Source:** `src/lib.rs`  
**Code baseline:** `33839b48feadeef663062736a1200b0a6c149851`  
**Status:** specification added after direct source inspection; conformance remains unverified.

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
