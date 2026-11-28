# RamShield BGP Intelligence Engine — Drawing-Board Research

Date: 2026-11-26
Status: design baseline for implementation. No production routing authority.

## 1. Scope and non-goals

This is not a BGP daemon. It is a decision engine that consumes RamShield
observations and emits auditable routing intents. The existing
`ramshield-bgp` crate remains the protocol encoder/session layer.

Non-goals:

- importing routes or computing a general RIB/FIB;
- replacing XDP, detection, enforcement, WAL or storage;
- autonomous production announcements;
- a new general-purpose BGP implementation.

## 2. Actual RamShield seams (verified)

- `crates/ramshield-detection/src/lib.rs:110` — `DetectionEngine` owns the
  event channel, pre-aggregation, shared state and enforcement sender.
- `crates/ramshield-detection/src/batch.rs:19` — `IpAgg` carries per-IP
  count, bytes, status distribution, protocol fingerprint, timestamps and
  bounded L7 route aggregates.
- `crates/ramshield-detection/src/subnet_scan.rs:127` —
  `subnet_batch_scan` is the current dual-gate subnet decision point.
- `crates/ramshield-storage/src/record.rs:202` — `SubnetRecord` carries
  `network`, `total_rps`, a v4 host bitmap and `last_updated_ns`.
- `crates/ramshield-types/src/events.rs:65` — `ConnectionEvent` is the
  normalized observation input.
- `crates/ramshield-types/src/command.rs:23` — `EnforceCommand` is the
  local enforcement vocabulary; BGP must not write XDP directly.
- `crates/ramshield-bgp/src/controller.rs:11` — `SchmittTrigger` is the
  current flap-driven controller. It reasons about session flaps, not
  attack structure.
- `crates/ramshield-bgp/src/session.rs:31` — `BgpSession` owns one TCP/179
  session and emits encoded UPDATEs.
- `crates/ramshield-bgp/src/flowspec.rs` — FlowSpec NLRI encode/decode.
- `crates/ramshield-bgp/src/rtbh.rs` — RFC 7999 RTBH announcement.

Consequence: the intelligence layer belongs between detection/storage and
BGP, not inside packet processing.

## 3. Prior art (concise)

| System / work | What it optimizes | Architectural limit |
|---|---|---|
| FRRouting / BIRD / GoBGP | general BGP route selection, policy, RIB | control-plane routes; no attack-state model |
| RFC 7999 RTBH | coarse blackhole by prefix/community | high collateral, no temporal reasoning |
| RFC 8955/8956 FlowSpec | n-tuple filtering | rule selection is policy/impact driven, not a unified state model |
| MESSI (NSDI 2024) | BGP implementation correctness | tests RFC behavior, not mitigation quality |
| xBGP (NSDI 2023) | programmable BGP extensions | extension mechanism, not intelligence |
| diffusion source detection | source localization on graphs | usually assumes known graph and snapshots |
| persistent homology / TDA | topological anomaly detection | expensive, hard to map to BGP actions |
| impact-based FlowSpec optimization | weighted rule impact | static weights, no field dynamics |

Sources:
- RFC 7999: https://www.rfc-editor.org/rfc/rfc7999.html
- RFC 8955: https://www.rfc-editor.org/rfc/rfc8955.pdf
- MESSI: https://www.usenix.org/system/files/nsdi24-singha.pdf
- xBGP: https://www.usenix.org/system/files/nsdi23-wirtgen.pdf
- TDA review: https://arxiv.org/html/2202.08037v1
- diffusion source detection: https://arxiv.org/html/2611.34652

Original claim is limited to the composition: a prefix-strain field with
intervention-as-boundary-condition control, native to RamShield. The
mathematical components have prior art; the architecture does not.

## 4. Three competing architectures

### A. Prefix Strain Field (PSF)

Fundamental abstraction: attack traffic is a scalar field on a prefix
graph; routing actions are boundary conditions that displace the field.

State per node i:

- `m_i` — observed mass (events/s or bytes/s);
- `b_i` — baseline mass;
- `phi_i` — strain (excess displacement potential);
- `sigma_i` — source belief;
- `q_i` — observation confidence.

Dynamics (discrete time):

```
phi_i(t+1) = (1-k) phi_i(t)
           + k [ e_i(t) + sum_j w_ji phi_j(t) ]
           - sum_a A_ai d_a(t)

e_i(t) = max(0, m_i(t) - b_i)
```

`w_ji` is prefix-tree/peer coupling; `A_ai` is the effect of action a on
node i; `d_a` is action intensity.

Decision utility for action a:

```
U(a) = q * [ alpha * sum_i A_ai e_i
           - beta  * sum_i C_ai b_i
           - gamma * churn(a)
           - delta * cost(a) ]
       - lambda * H(sigma)
```

Act only if `max U(a) > tau`, `q > q_min`, and churn/expiry gates pass.
Otherwise no action.

Complexity: O(N + E + A N) per tick, bounded memory O(N + E).
Failure modes: unknown topology, mis-set baselines, collateral under
partial observation. Mitigations: confidence gate, hysteresis, expiry,
shadow mode.

Why selected: direct mapping to existing observations and BGP actions;
linear state is explainable and bounded; no new dependency.

### B. Persistent Homology Attack Filtration (PHAF)

Abstraction: sublevel sets of traffic density over the prefix tree;
persistent components/holes represent attack structure.

State: persistence diagrams per window.
Decision: choose action that minimizes bottleneck distance to the
previous benign diagram, subject to collateral.

Complexity: O(N^2) naive filtration, O(N^3) worst-case homology.
Failure: unstable under noisy/partial observation; difficult to explain
why a specific BGP prefix is chosen; high engineering cost.

### C. Causal Intervention Lattice (CIL)

Abstraction: posterior over attack source and intervention efficacy;
actions are Bayesian experiments.

State: joint posterior `P(source, efficacy | observations)`.
Decision: maximize expected information gain per unit routing cost.

Complexity: O(A N^2) per decision with pairwise posteriors.
Failure: model mismatch, slow convergence, requires many observations;
risk of uncontrolled exploration.

## 5. Selection

Select PSF.

Reasons:

1. RamShield already has per-prefix mass and confidence; no new sensor.
2. Linear field update is bounded and deterministic.
3. Actions map to RTBH/FlowSpec without inventing protocol behavior.
4. Decision is auditable: every term is an observable quantity.
5. PHAF/CIL remain research alternatives, not production dependencies.

## 6. Integration specification

New crate: `ramshield-bgp-intel`.

Boundaries:

```
ConnectionEvent / SubnetRecord
          |
          v
  ramshield-bgp-intel (field + decision)
          |
          v
  routing intent (audited, expiring)
          |
          v
  ramshield-bgp (encoder/session)
```

Rules:

- The intelligence crate never writes XDP or WAL.
- It emits `Decision` values; the `ramshield-bgp::intel` adapter maps RTBH
  `/32` decisions to `announce_rtbh`. FlowSpec is not inferred.
- Production requires operator authorization and explicit prefix
  authorization.
- Modes: observation, shadow, simulated, staging, production.
- Every intent has decision id, expiry, confidence, evidence snapshot hash.

## 7. Failure-mode analysis

- Partial observation: confidence gate and no-action default.
- Baseline drift: EWMA with bounded rate; operator-visible baseline.
- Topology error: coupling is configurable; default is prefix tree only.
- Route instability: churn penalty, rate limit, hysteresis, expiry.
- Collateral: explicit collateral term and prefix authorization.
- Replay/old decision: decision expiry and monotonic policy version.
- Peer failure: session state remains in `ramshield-bgp`; no new authority.

## 8. Simulation plan

Scenarios:

- single-source attack on a /24;
- distributed attack across sibling /24s;
- flash crowd (high mass, low unique-source confidence);
- spoofed source (high unique, low confidence);
- peer failure / partial observation;
- route churn baseline.

Metrics:

- mitigation effectiveness;
- time to effective intervention;
- false intervention rate;
- collateral fraction;
- routing churn;
- decision stability;
- memory/time per tick.

Baselines:

- no action;
- current Schmitt trigger;
- threshold RTBH;
- impact-weighted FlowSpec (static).

## 9. Open questions (blocking only)

- Who is the authorized prefix origin for each protected prefix?
- Which peers honor RTBH/FlowSpec, and what are their max-prefix limits?
- Is production authorization per-prefix or per-session?

These are operator/configuration questions, not algorithm questions.

## 10. Next implementation artifact

`crates/ramshield-bgp-intel` implements the PSF core with no dependencies:
observation ingestion, field step, utility decision, and a simulation test
comparing no-action baseline against PSF.

Implemented in `crates/ramshield-bgp-intel`: PSF core, HEF temporal term,
expiring `Intent`, threshold baseline and Beta efficacy posterior.
Not implemented: intent hysteresis. The RTBH `/32` adapter exists in
`ramshield-bgp::intel`; FlowSpec and production authority do not.