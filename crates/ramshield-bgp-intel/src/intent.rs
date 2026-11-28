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
    pub evidence_hash: String,
    pub expires_at: u64,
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
        let mut hash = 0xcbf29ce484222325_u64;
        for byte in evidence_hash.bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        let kind = action.kind as u8;
        hash ^= kind as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        for byte in expires_at.to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        Ok(Self {
            decision_id: format!("{hash:016x}"),
            action,
            score: decision.score,
            confidence: decision.confidence,
            evidence_hash: evidence_hash.to_string(),
            expires_at,
        })
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    pub fn matches(&self, decision: &Decision) -> bool {
        match (&self.action, &decision.action) {
            (a, Some(b)) => {
                a.kind == b.kind
                    && a.target == b.target
                    && a.effect == b.effect
                    && a.collateral == b.collateral
                    && a.churn == b.churn
                    && a.cost == b.cost
            }
            _ => false,
        }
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

    #[test]
    fn intent_expires_and_matches() {
        let d = decision();
        let i = Intent::new(&d, "e", 10, 5).unwrap();
        assert!(!i.is_expired(14));
        assert!(i.is_expired(15));
        assert!(i.matches(&d));
    }
}
