> **Current-version applicability (2026-12-06):** Carried forward to current `master` baseline `9969832673f633d451640f2b3c989dd7cb3026a4`. This document states the intended module contract; its presence is **not** proof that the implementation satisfies it. Source-level compliance against this baseline remains subject to [docs/INVARIANTS_CURRENT_STATE.md](INVARIANTS_CURRENT_STATE.md). Review state: **CARRIED FORWARD — NOT YET REVALIDATED AGAINST THIS BASELINE**.

> **2026-12-11 audit address (76/100, baseline 965c79ee):** The 2026-12-06 applicability baseline 99698326 above is historical. Current HEAD is 0975ed1bb386087c90ad2c382ee36b36e486e6e6 on branch `mesh/audit-016-034-remediation`; F-06 per-doc revalidation against this HEAD is UNVERIFIED and tracked in `docs/RUNBOOK_AUDIT76_2026-12-11.md`. Do not read the note above as revalidation evidence.

> **2026-12-11 F-06 revalidation (cycle 3, HEAD `02368628`):** Types invariants 1, 4-5, 10 re-opened at source — canonical `IpNetwork::new` validates family/prefix and normalizes host bits (`crates/ramshield-types/src/ip_network.rs:52`, `:137-153` mask checks; tests `:328-371` normalize/prefix); round-trip via `FromStr :235-238`. Invariants 2-3, 6-9: **PARTIAL** (family bytes normalize at `:7`; TTL/enum semantics not re-opened). Tests: workspace suite PASS exit 0 cycle 2 (types included).

---

# ramshield-types — Invariants

**Meaning:** shared domain vocabulary: network identity, observations, commands, actions and errors. It defines semantics, not policy or persistence.

**Modules:** `ip_network.rs` canonical IP/CIDR; `events.rs` observations; `command.rs` enforcement commands; `error.rs` shared errors; `lib.rs` public contract.

## Local invariants
1. IpNetwork is canonical: valid family/prefix, normalized host bits, and equality/hash/order describe the same identity.
2. IPv4 and IPv6 never alias because of equal numeric encodings or hashes.
3. /0, /32 and /128 are explicit; /0 has zero prefix bytes and cannot alias /8 or /120.
4. Invalid prefix lengths error; never clamp or underflow shifts.
5. Display and serialization round-trip to the same canonical network.
6. Events carry observation facts, not implicit authorization.
7. Commands preserve target, family, reason, source and TTL semantics without lossy conversion.
8. Zero, absent and permanent TTL are distinct.
9. Serialized enum changes require compatibility review.
10. Public constructors validate; unchecked constructors remain private.

## Transitions
- IPC decoders create domain types only after wire bounds and semantic checks.
- Detection converts ConnectionEvent evidence to EnforceCommand intent.
- Enforcement remains responsible for authorization, policy, WAL and Store mutation.
- Storage preserves record identity; mesh/BGP/XDP/SHM adapters preserve family and canonical prefix.

## Proof obligations
Property tests for canonical CIDR, family distinction, /0/max prefixes, invalid lengths, parse/display and serialization round-trip, TTL/reason preservation, and identity parity across Store/XDP/SHM/mesh.
