# ramshield-bgp-intel

Prefix Strain Field (PSF) core with an optional Hawkes temporal term.
Consumes bounded per-prefix observations, maintains a strain field, and
produces a scored `Decision` plus an evidence-bound, expiring `Intent`.

No protocol encoding, no XDP, no WAL, no I/O, no dependencies.

## Model

```
phi_i(t+1) = (1-k) phi_i(t) + k [e_i + c sum_j w_ji phi_j(t)] - effect
e_i = max(0, mass_i - baseline_i)
e_i += alpha * exp(-beta * (t - last_event_i))   when excitation > 0
```

With `excitation == 0.0` the model is pure PSF. With `excitation > 0.0` each
observed excess-mass event adds a decaying Hawkes term to that node's source.

Decision utility:

```
U(a) = q [alpha effect strain - beta collateral baseline
          - gamma churn - delta cost] - lambda entropy
```

Act only when `U(a) > tau` and `q > q_min`; otherwise no action.

## Boundaries

- Input: `Observation { node, mass, confidence }`.
- Output: `Decision { action, score, confidence, entropy }`.
- `Intent` binds a decision to evidence and expiry; the adapter rejects
  expired or mismatched intents.
- `Beta` is a bounded efficacy posterior; `choose` consumes its mean and
  variance (`kappa` weights variance). Shadow-only by default; no production
  learning is enabled.
- A separate adapter maps `ActionKind::Rtbh` `/32` to
  `ramshield-bgp::announce_rtbh` (`ramshield-bgp::intel::to_rtbh`).
  FlowSpec is not inferred. This crate never emits packets.
- Production requires operator authorization, prefix authorization and
  shadow/staging validation.

## Test

```
cargo test -p ramshield-bgp-intel
```

The simulation test compares no-action baseline against PSF on a sustained
attack and verifies low-confidence observations never auto-intervene.