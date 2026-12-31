# ramshield-domain-intel

Signed domain-intelligence feed format for RamShield and constrained DNS consumers.

This crate does not run DNS, fetch remote feeds, change firewall state, or connect itself to detection/enforcement. It produces and verifies a deterministic binary artifact; consumers decide how to apply policy.

## Trust and format

- RSDI format version 1.
- Ed25519 signature over the complete header and payload.
- Canonical ASCII domain names, category, confidence and per-entry expiry.
- Signed generation, creation and global expiry.
- Consumer pins the verifying key out of band and persists the highest accepted generation.
- Private signing key belongs only to the feed producer.

Domains must be ASCII DNS A-labels. Convert internationalized names to IDNA A-label form before insertion. Unicode is rejected rather than normalized inconsistently.

Verification rejects malformed labels, duplicate entries, invalid lifetimes, oversized feeds, invalid signatures, expired feeds and rollback below the caller's persisted generation. Expired individual entries are discarded.

## Consumer requirements

1. Pin the public key independently of the feed download.
2. Persist minimum_generation in durable state.
3. Verify the complete artifact before atomically activating it.
4. Keep the last known-good feed if download, verification or activation fails.
5. Apply explicit allowlist policy at the consumer.
6. Do not treat confidence or category as proof that a domain is malicious.

## ESP32 projection

The referenced ESP32-C3 project uses 40-bit FNV hashes in flash. That is a lossy projection: it cannot preserve category, expiry or exact domain identity and is not the canonical signed artifact. A future exporter must detect hash collisions and refuse ambiguous output.
