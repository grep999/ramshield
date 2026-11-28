# BGP Intelligence Hypothesis Ledger

Date: 2026-11-26
Status values: proposed, under_investigation, supported,
partially_supported, rejected, requires_further_investigation.

## H1 — Strain field beats threshold RTBH on residual strain

- Origin: PSF design.
- Math: `phi` diffusion with action sink.
- Evidence: simulation test `psf_beats_no_action_on_a_sustained_attack`.
- Counter: only one topology, no baseline churn.
- Status: partially_supported.
- Validation: compare against threshold RTBH and Schmitt trigger.

## H2 — Temporal excitation distinguishes attack regimes

- Origin: Hawkes/Wold network traffic literature.
- Math: `lambda_i(t)=mu_i+sum alpha exp(-beta dt)+coupling`.
- Status: partially_supported.
- Evidence: `temporal_field_changes_decision_on_first_tick` shows HEF can
  change the action while PSF abstains.
- Counter: parameter noise; flash crowd mimicry.
- Validation: multi-regime simulation with accelerating, decaying, flash crowd.

## H3 — Action efficacy can be learned per prefix with bounded Beta posterior

- Origin: causal active learning, but bounded to avoid exploration.
- Math: `theta_a ~ Beta(a_a,b_a)`, update on outcome.
- Status: partially_supported.
- Evidence: `beta_efficacy_changes_decision` shows posterior mean changes the
  action at fixed tau.
- Counter: outcome attribution is confounded by concurrent actions.
- Validation: shadow-mode replay; operator audit.

## H4 — Confidence veto prevents unsafe action under partial observation

- Origin: RamShield partial telemetry.
- Math: `q > q_min` and no-action default.
- Evidence: `low_confidence_never_auto_intervenes`, `node_dropout_vetoes_action`,
  `delayed_observation_decays_below_threshold`.
- Counter: confidence may be miscalibrated.
- Status: partially_supported.
- Validation: node-dropout simulation.

## H5 — Collateral term reduces false RTBH

- Origin: RTBH RFC 7999 coarse blackhole.
- Math: `beta * collateral * baseline` in utility.
- Evidence: none.
- Counter: collateral estimate may be wrong.
- Status: proposed.
- Validation: flash crowd and spoofed-source scenarios.

## H6 — Persistent homology adds value for coordinated attacks

- Origin: TDA anomaly detection.
- Evidence: none.
- Counter: O(N^3), unstable, hard to map to BGP.
- Status: requires_further_investigation.
- Validation: small PHAF prototype; reject if no decision gain.

## H7 — Spin model predicts congestion phase earlier than threshold

- Origin: Ising/traffic phase literature.
- Evidence: none.
- Counter: parameter identifiability.
- Status: requires_further_investigation.
- Validation: small SGM simulation.

## H8 — Joint multi-attack action beats sequential

- Origin: multi-prefix coupling.
- Evidence: `two_source_attack_keeps_both_sources_and_selects_higher`.
- Counter: action interactions may be independent.
- Status: partially_supported.
- Validation: joint vs sequential action simulation.

## H9 — RTBH `/32` adapter is safe without intent expiry

- Origin: current adapter.
- Evidence: 3 adapter tests.
- Counter: replay/old decision can blackhole wrong prefix.
- Status: rejected.
- Reason: no expiry or operator ack; unsafe for production.
- Next: intent record with expiry and snapshot hash.

## H10 — PSF is sufficient; no temporal kernel needed

- Origin: minimal implementation.
- Evidence: PSF tests pass.
- Counter: cannot distinguish spike vs sustained.
- Status: under_investigation.
- Validation: HEF vs PSF decision divergence.