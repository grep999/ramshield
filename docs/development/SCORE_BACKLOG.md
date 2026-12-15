# RamShield Module Score >=85 Backlog

Tracks bounded fixes to raise module scores to >=85.

| ID | Status | Task | Notes |
|----|--------|------|-------|
| E01 | DONE | Fix collapsible_if in src/engine/boot.rs: collapse nested if autonomous.enabled { if let Err(e) = configure_autonomous... into single if | Already applied on master; uses && let with inner hard_xdp if allow(clippy::collapsible_if) |
| E02 | DONE | Collapse collapsible_if in crates/ramshield-detection/src/flush.rs: if threat > 0.5 { if let Some(samples) = threat_sample.as_mut() into single if threat > 0.5 && let Some(samples) = ... | Removed #[allow(clippy::collapsible_if)]; edition 2024 let-chain applied |

## Run log

- 2026-12-14T19:01:00Z E01: marked DONE, already collapsed in boot.rs (no code change)
- 2026-12-15T07:00:00Z E02: collapsed collapsible_if in detection/flush.rs
