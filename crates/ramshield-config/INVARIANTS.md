# ramshield-config — Invariants

**Meaning:** validated process policy input. A parsed or ArcSwap-published Config is not proof every live component applied it.

**Modules:** `sections/*` typed domains; `env.rs` override parsing; `net.rs` bind/proxy interpretation; `validate.rs` field/cross-field checks; `lib.rs` load/merge/publish.

## Local invariants
1. Effective config = file parse + environment overrides + validation of final merged value.
2. Parse, override or validation failure returns error; no partial config is published.
3. Public binds require corresponding authentication/security prerequisites.
4. Secret fields are redacted on output; redaction placeholder is rejected on input.
5. Every duration, count, capacity, prefix, worker count, queue, Argon2 cost and integer conversion has safe lower and upper bounds.
6. Cross-field dependencies are validated together; enabling a feature requires keys, roles, paths and compatible settings.
7. IPC key IDs are unique, key material valid, required roles resolved before listener start.
8. Unknown keys are rejected or surfaced; security typos cannot silently retain defaults.
9. Defaults are safe and documented.
10. Environment parsing is typed/fail-fast and cannot bypass validation.
11. ArcSwap publication is atomic, but components may have copied startup settings. Reload must apply live or report restart-required.
12. Dashboard cannot claim runtime reconfiguration from ArcSwap store alone.

## Transitions
main loads final config before services; Engine passes startup config; dashboard validates candidate, classifies changed fields, applies live consumers or reports restart-required; each consumer has one documented interpretation of each field.

## Proof obligations
File/env precedence, invalid merged config, public-bind prerequisites, duplicate/missing roles, unknown keys, integer boundaries, all duration extremes and per-consumer reload behavior.
