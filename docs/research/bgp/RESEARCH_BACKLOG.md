# BGP Intelligence Research Backlog

Date: 2026-11-26
Rule: highest priority first. A completed task triggers frontier review.

## Ready

1. P2 — FlowSpec action compiler from explicit rule intent (not inferred).
2. P2 — Peer capability/authorization model; RPKI/ROV interaction.
3. P3 — PHAF prototype; reject if no decision gain.
4. P3 — SGM prototype; reject if phase parameters are not identifiable.

## In progress

- None.

## Blocked

- Production authority: requires operator ASN/prefix/peer authorization.
- Real-peer interop: requires FRR/BIRD lab and owner approval.
- Public BGP experiment: prohibited.

## Done

- D1 — PSF core + 3 simulation tests.
- D2 — RTBH `/32` adapter + 3 tests.
- D3 — Five-architecture dossier and research ledger.
- D4 — HEF temporal kernel + decision-divergence test.
- D5 — Intent record + expiry/mismatch gate + 7 adapter tests.
- D6 — Threshold-RTBH baseline + Beta posterior primitive.
- D7 — Beta integrated into `choose` + decision-divergence test.
- D8 — Node-dropout + delayed-observation tests.
- D9 — Two-source coupling test.

## Next assessment

After task 1: does HEF change the action, not just the score? If not,
reject HEF and prioritize intent record + baseline simulation.