//! Decision model.
//!
//! A routing action is scored by expected mitigation minus collateral,
//! churn, cost and uncertainty. No action is the default.

use crate::efficacy::Beta;
use crate::field::Field;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    None,
    Rtbh,
    Flowspec,
}

#[derive(Debug, Clone)]
pub struct Action {
    pub kind: ActionKind,
    pub target: Option<usize>,
    /// Fraction of strain removed at the target, in [0,1].
    pub effect: f64,
    /// Fraction of baseline traffic collaterally affected, in [0,1].
    pub collateral: f64,
    /// Relative routing churn, in [0,1].
    pub churn: f64,
    /// Relative operational cost, in [0,1].
    pub cost: f64,
    /// Optional efficacy posterior; absent means assumed efficacy 1.0.
    pub efficacy: Option<Beta>,
}

impl Action {
    pub fn none() -> Self {
        Self {
            kind: ActionKind::None,
            target: None,
            effect: 0.0,
            collateral: 0.0,
            churn: 0.0,
            cost: 0.0,
            efficacy: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DecisionConfig {
    pub alpha: f64,
    pub beta: f64,
    pub gamma: f64,
    pub delta: f64,
    pub lambda: f64,
    pub kappa: f64,
    pub tau: f64,
    pub q_min: f64,
}

impl Default for DecisionConfig {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            beta: 1.0,
            gamma: 0.5,
            delta: 0.25,
            lambda: 0.1,
            kappa: 0.0,
            tau: 0.0,
            q_min: 0.5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub action: Option<Action>,
    pub score: f64,
    pub confidence: f64,
    pub entropy: f64,
}

impl Decision {
    pub fn none(field: &Field) -> Self {
        Self {
            action: None,
            score: 0.0,
            confidence: field.mean_confidence(),
            entropy: field.belief_entropy(),
        }
    }
}

pub fn choose(field: &Field, actions: &[Action], cfg: DecisionConfig) -> Decision {
    let entropy = field.belief_entropy();
    let mut best = Decision::none(field);
    // F-011: strain is a physical magnitude and must NOT be normalized in
    // place. Decision thresholds are defined on the normalized belief, so
    // derive a temporary distribution locally instead of mutating the field.
    let total_strain: f64 = field.nodes.iter().map(|n| n.strain.max(0.0)).sum();
    let total_strain = total_strain.max(f64::EPSILON);

    for action in actions {
        let Some(target) = action.target else {
            continue;
        };
        if target >= field.nodes.len() {
            continue;
        }
        let node = &field.nodes[target];
        let q = node.confidence;
        let strain = (node.strain.max(0.0) / total_strain).clamp(0.0, 1.0);
        let baseline = node.baseline.max(1.0);
        let (efficacy_mean, efficacy_var) = action
            .efficacy
            .map(|b| (b.mean(), b.variance()))
            .unwrap_or((1.0, 0.0));
        let score = q
            * (cfg.alpha * efficacy_mean * action.effect * strain
                - cfg.beta * action.collateral * baseline
                - cfg.gamma * action.churn
                - cfg.delta * action.cost
                - cfg.kappa * efficacy_var)
            - cfg.lambda * entropy;
        if score > best.score {
            best = Decision {
                action: Some(action.clone()),
                score,
                confidence: q,
                entropy,
            };
        }
    }

    if best.score > cfg.tau && best.confidence > cfg.q_min {
        best
    } else {
        Decision::none(field)
    }
}
