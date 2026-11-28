# BGP Intelligence Engine — Integration and Operations

Date: 2026-11-26
Status: design + core implementation. Not production-authorized.

## 1. Position in RamShield

```
ConnectionEvent / SubnetRecord
        |
        v
ramshield-bgp-intel  (field + decision)
        |
        v
RoutingIntent (audited, expiring)
        |
        v
ramshield-bgp (RTBH / FlowSpec encoder + session)
```

The intelligence crate must not import XDP, enforcement, storage or WAL.
It consumes a bounded observation slice and returns a decision value.

## 2. Configuration (proposed)

```toml
[bgp_intel]
mode = "shadow"                 # observation|shadow|simulated|staging|production
decay = 0.35
coupling = 0.25
alpha = 1.0
beta = 1.0
gamma = 0.5
delta = 0.25
lambda = 0.1
tau = 0.0
q_min = 0.5
max_prefixes = 4096
decision_ttl_secs = 30
require_operator_ack = true
```

Production mode requires `require_operator_ack = true` and an explicit
authorized-prefix list. Unknown prefixes are never announced.

## 3. Operational modes

1. Observation: field updates only; no intent.
2. Shadow: decisions logged; no BGP mapping.
3. Simulated: decisions run against the simulation harness.
4. Staging: announce only to a configured test peer.
5. Production: announce only with operator ack and authorized prefix.

## 4. Intent record

Every emitted intent carries:

- decision id;
- target prefix;
- action kind;
- confidence, entropy, score;
- evidence snapshot reference;
- expiry timestamp;
- operator ack id (production only).

A replayed or expired intent is rejected by the adapter.

Implemented in `crates/ramshield-bgp-intel`: `Intent` with evidence hash and
expiry. The RTBH `/32` adapter rejects expired or mismatched intents. FlowSpec
and production authority are not implemented. Expiry/TTL and operator-ack
fields exist as config (`decision_ttl_secs`, `require_operator_ack`); the
intent expiry is enforced, operator ack is not yet enforced.

The field supports an optional Hawkes temporal term
(`FieldConfig::excitation > 0.0`); `excitation == 0.0` is pure PSF. The
temporal path is tested by `temporal_field_changes_decision_on_first_tick`.

`Beta` provides a bounded efficacy posterior (mean/variance/update). `choose`
consumes it via `Action::efficacy` and `DecisionConfig::kappa`; absent
efficacy means 1.0. No production learning is enabled.

## 5. Recovery

- On daemon restart, field state is rebuilt from storage observations;
  no routing state is inferred from BGP.
- Expired intents are withdrawn before new intents are emitted.
- Peer/session failure is handled by `ramshield-bgp`; the intelligence
  layer does not retry announcements.
- Rollback: withdraw the intent, return to shadow, preserve the audit log.

## 6. Acceptance gate

The engine is not complete until simulation shows, against no-action and
threshold baselines:

- lower residual strain;
- bounded collateral;
- lower churn;
- no action under low confidence;
- deterministic replay of the same evidence.

## 7. Open operator inputs

- authorized origin ASNs and prefixes;
- peer RTBH/FlowSpec capability and max-prefix;
- production ack procedure;
- decision TTL and churn budget.