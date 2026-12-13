# PR: chore(prep): tighten claim gate to docs/, fix stale pin

Branch: mesh/audit-016-034-remediation. Open against master, merge once CI
settles (a closed loop beats a force-push). Not pushed yet — needs owner word.

## Body (paste)

Tightens the claim guard to match docs/BOUNDARIES.md as the launch checklist
requires, and fixes the one stale install pin.

- Extend `scripts/claim_guard.sh` perf-number scan from README-only to
  `docs/**/*.md` (docs/archive/** exempt as the record). Scan is fail-closed:
  zero docs/ files is an error, not a pass.
- Install-pin check now covers QUICKSTART.md alongside README.md and errors
  on an unreadable pin file instead of passing silently.
- `QUICKSTART.md`: pin 0.7.0 → 0.7.1 (newest tag), install one-liner now
  fetches install.sh from the `v0.7.1` tag instead of mutable `master`.
- `docs/BENCHMARKS.md` moved to `docs/archive/BENCHMARKS_0.3.4.md` with a
  do-not-cite header; all in-tree references updated.
- Audit artifacts and feat/ design docs moved to `docs/process/`; `feat/`
  directory removed.
- Comparison docs: vendor-lab figures without published sources replaced with
  labeled, unsourced-number-free rows; self-measured eps bullet reduced to a
  methodology pointer.

Verification: `scripts/claim_guard.sh` PASS, `--self-test` PASS, zero stale
`--version` pins repo-wide, fake ops/s line fails the guard on a scratch file
(tested locally, never pushed).
