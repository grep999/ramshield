//! Auditable routing intent.
//!
//! An intent binds a decision to evidence and an expiry. The BGP adapter
//! refuses to emit an expired or mismatched intent. No I/O, no clock access.

use crate::decision::{Action, Decision};

#[derive(Debug, Clone)]
pub struct Intent {
    pub decision_id: String,
    pub action: Action,
    pub score: f64,
    pub confidence: f64,
    pub entropy: f64,
    pub evidence_hash: String,
    /// Immutable prefix resolved when the intent was authorized. The adapter
    /// refuses to resolve a mutable node index to a different prefix.
    pub target_prefix: Option<String>,
    /// Immutable ports fingerprint resolved when the intent was authorized.
    /// The adapter refuses to emit a FlowSpec rule with different ports.
    pub target_ports: Option<Vec<u16>>,
    pub expires_at: u64,
}

/// Efficacy posteriors are equal iff both are absent or both hold the same
/// posterior. `Beta` carries no `PartialEq`, so compare its raw counts.
fn same_efficacy(a: &Option<crate::efficacy::Beta>, b: &Option<crate::efficacy::Beta>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.a == y.a && x.b == y.b,
        _ => false,
    }
}

impl Intent {
    /// `now` and `ttl_secs` are caller-supplied; the crate never reads a clock.
    pub fn new(
        decision: &Decision,
        evidence_hash: &str,
        now: u64,
        ttl_secs: u64,
    ) -> Result<Self, crate::Error> {
        let action = decision
            .action
            .clone()
            .ok_or(crate::Error::InvalidField("intent requires an action"))?;
        if evidence_hash.is_empty() {
            return Err(crate::Error::InvalidField("intent requires evidence"));
        }
        if ttl_secs == 0 {
            return Err(crate::Error::InvalidField("intent ttl must be > 0"));
        }
        let expires_at = now.saturating_add(ttl_secs);
        // RS-CUR-04: decision identity is the canonical decision fingerprint,
        // not just (evidence, kind, expiry). Every materially relevant field
        // — target, effect/collateral/churn/cost, efficacy posterior, score,
        // confidence, entropy — feeds the ID, so two different decisions can
        // never share an id. FNV-1a without a per-field separator would alias
        // ("ab"+"c" vs "a"+"bc"); tags keep it unambiguous.
        let mut hash = 0xcbf29ce484222325_u64;
        let mut mix = |tag: u8, bytes: &[u8]| {
            hash ^= tag as u64;
            hash = hash.wrapping_mul(0x100000001b3);
            for byte in bytes {
                hash ^= *byte as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        mix(1, evidence_hash.as_bytes());
        mix(2, &[action.kind as u8]);
        // Tag presence, not just bytes: `Some(usize::MAX)` encodes to
        // [0xFF; 8], byte-identical to a sentinel, so an absent target would
        // alias a max-index target in decision_id. `matches()` compares the
        // Option, but the id must also be distinct.
        match action.target.map(|t| t.to_le_bytes()) {
            Some(t) => mix(3, &t),
            None => mix(0x81, &[0u8]),
        }
        mix(4, &action.effect.to_le_bytes());
        mix(5, &action.collateral.to_le_bytes());
        mix(6, &action.churn.to_le_bytes());
        mix(7, &action.cost.to_le_bytes());
        match action.efficacy {
            Some(b) => {
                mix(8, &b.a.to_le_bytes());
                mix(9, &b.b.to_le_bytes());
            }
            None => mix(0x80, &[0u8]),
        }
        mix(10, &decision.score.to_le_bytes());
        mix(11, &decision.confidence.to_le_bytes());
        mix(12, &decision.entropy.to_le_bytes());
        mix(13, &expires_at.to_le_bytes());
        Ok(Self {
            decision_id: format!("{hash:016x}"),
            action,
            score: decision.score,
            confidence: decision.confidence,
            entropy: decision.entropy,
            evidence_hash: evidence_hash.to_string(),
            target_prefix: None,
            target_ports: None,
            expires_at,
        })
    }

    /// Bind the intent to the immutable prefix that was authorized at
    /// decision time. The BGP adapter refuses a target index whose prefix
    /// no longer matches.
    pub fn bind_target_prefix(&mut self, prefix: impl Into<String>) {
        self.target_prefix = Some(prefix.into());
    }

    /// Bind the intent to the immutable ports fingerprint that was authorized
    /// at decision time. The BGP adapter refuses a FlowSpec rule with
    /// different ports.
    pub fn bind_target_ports(&mut self, ports: &[u16]) {
        self.target_ports = Some(ports.to_vec());
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    /// Full decision fingerprint: action fields, score, confidence and
    /// entropy must all match the intent that was authorized.
    pub fn matches(&self, decision: &Decision) -> bool {
        match (&self.action, &decision.action) {
            (a, Some(b)) => {
                a.kind == b.kind
                    && a.target == b.target
                    && a.effect == b.effect
                    && a.collateral == b.collateral
                    && a.churn == b.churn
                    && a.cost == b.cost
                    && same_efficacy(&a.efficacy, &b.efficacy)
                    && self.score == decision.score
                    && self.confidence == decision.confidence
                    && self.entropy == decision.entropy
            }
            _ => false,
        }
    }

    /// The intent's evidence must still be the evidence in hand.
    pub fn matches_evidence(&self, decision: &Decision, evidence_hash: &str) -> bool {
        self.matches(decision) && self.evidence_hash == evidence_hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Field;
    use crate::decision::{Action, ActionKind, Decision};

    fn decision() -> Decision {
        Decision {
            action: Some(Action {
                kind: ActionKind::Rtbh,
                target: Some(0),
                effect: 1.0,
                collateral: 0.0,
                churn: 0.0,
                cost: 0.0,
                efficacy: None,
            }),
            score: 1.0,
            confidence: 1.0,
            entropy: 0.0,
        }
    }

    #[test]
    fn intent_requires_action_evidence_and_ttl() {
        assert!(
            Intent::new(
                &Decision::none(
                    &Field::new(
                        vec!["p".into()],
                        vec![1.0],
                        vec![],
                        crate::FieldConfig::default()
                    )
                    .unwrap()
                ),
                "e",
                0,
                60
            )
            .is_err()
        );
        assert!(Intent::new(&decision(), "", 0, 60).is_err());
        assert!(Intent::new(&decision(), "e", 0, 0).is_err());
    }

    /// RS-CUR-04: the fingerprint must cover every security-relevant field.
    /// Changing any single field must reject the previously sized intent.
    #[test]
    fn fingerprint_covers_every_field() {
        let base = decision();
        let intent = Intent::new(&base, "e", 0, 60).unwrap();
        let mutations: Vec<Decision> = vec![
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().target = Some(1);
                d
            },
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().kind = ActionKind::Flowspec;
                d
            },
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().effect = 0.5;
                d
            },
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().efficacy = Some(crate::efficacy::Beta::new(2.0, 3.0));
                d
            },
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().collateral = 0.5;
                d
            },
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().churn = 0.5;
                d
            },
            {
                let mut d = base.clone();
                d.action.as_mut().unwrap().cost = 0.5;
                d
            },
            {
                let mut d = base.clone();
                d.confidence = 0.5;
                d
            },
            {
                let mut d = base.clone();
                d.entropy = 0.5;
                d
            },
            {
                let mut d = base.clone();
                d.score = 0.5;
                d
            },
        ];
        for m in &mutations {
            assert!(!intent.matches(m), "mutation must be rejected: {m:?}");
        }
        // Materially different decisions must not share a decision_id.
        for m in &mutations {
            let other = Intent::new(m, "e", 0, 60).unwrap();
            assert_ne!(intent.decision_id, other.decision_id);
        }
        // An absent target must not collide with a max-index target: both
        // encode [0xFF; 8], so a byte sentinel would alias them.
        let mut absent = base.clone();
        absent.action.as_mut().unwrap().target = None;
        let mut maxed = base.clone();
        maxed.action.as_mut().unwrap().target = Some(usize::MAX);
        let absent = Intent::new(&absent, "e", 0, 60).unwrap();
        let maxed = Intent::new(&maxed, "e", 0, 60).unwrap();
        assert_ne!(
            absent.decision_id, maxed.decision_id,
            "None target must not share an id with Some(usize::MAX)"
        );
        assert!(intent.matches(&base));
    }

    #[test]
    fn intent_expires_and_matches() {
        let d = decision();
        let i = Intent::new(&d, "e", 10, 5).unwrap();
        assert!(!i.is_expired(14));
        assert!(i.is_expired(15));
        assert!(i.matches(&d));
    }
}
