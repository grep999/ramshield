# BGP Intelligence Research Frontier

Date: 2026-11-26
Owner: principal investigator
Rule: every closed item must add a new question. Rank by impact, value,
feasibility, uncertainty.

## Open questions

| ID | Question | Impact | Value | Feasible | Uncertainty | Next action |
|---|---|---|---|---|---|---|
| F1 | Does Hawkes excitation improve temporal regime discrimination over PSF? | high | high | high | medium | closed: HEF changes first-tick decision in simulation |
| F2 | Can Beta efficacy posterior learn per-prefix action without unsafe exploration? | high | high | medium | high | add bounded posterior + shadow-only update |
| F3 | What is the minimum observation graph that identifies attack source? | high | high | medium | high | closed for veto: node dropout and delayed observation abstain |
| F4 | Does collateral term reduce false RTBH vs threshold baseline? | high | high | high | low | add baseline simulation |
| F5 | Can RPKI-invalid RTBH be authorized without route leak? | high | medium | low | high | model owner-ack intent record |
| F6 | Does multi-attack coupling require joint action or sequential? | medium | high | medium | high | partially: two sources retained; joint action untested |
| F7 | Is persistent homology worth its cost for coordinated attacks? | medium | medium | low | high | small PHAF prototype, reject if no gain |
| F8 | Can a spin model predict congestion phase before threshold? | medium | medium | low | high | literature + small simulation |
| F9 | What is the safe churn budget per peer? | high | high | medium | medium | derive from peer max-prefix and dampening |
| F10 | How to make decisions replayable from evidence hash? | high | high | high | low | closed: `Intent` binds evidence hash + expiry |

## Recently closed

- C1: PSF core can be dependency-free and testable. Result: yes, 3 tests.
- C2: RTBH adapter can be isolated from intelligence. Result: yes, `/32` only.
- C3: Five architectures are genuinely distinct. Result: dossier §5.

## Weaknesses in current model

- Baseline is fixed; no EWMA or seasonality.
- Topology is supplied, not inferred.
- No temporal kernel.
- No efficacy learning.
- No intent expiry or audit record.
- No FlowSpec action compiler.
- No distributed peer state.

## Potential breakthroughs

- A field model that treats BGP action as a boundary condition, not a rule.
- A confidence-veto decision rule that abstains under partial observation.
- A per-peer efficacy posterior that learns without production authority.

## Next review

After HEF simulation: does temporal kernel change the decision, or only the
score? If only the score, reject HEF and keep PSF.