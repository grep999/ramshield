//! Prefix strain field.
//!
//! The field is a discrete-time linear diffusion with a source term and an
//! intervention term. It is intentionally small: O(N + E) memory and
//! O(N + E) per step.

use crate::observation::Observation;

const MAX_STRAIN: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy)]
pub struct FieldConfig {
    /// Strain decay per step, in (0,1].
    pub decay: f64,
    /// Neighbor coupling gain, in [0,1].
    pub coupling: f64,
    /// Hawkes excitation amplitude. 0 disables temporal mode (PSF).
    pub excitation: f64,
    /// Hawkes decay rate per tick, in (0,1].
    pub excitation_decay: f64,
}

impl Default for FieldConfig {
    fn default() -> Self {
        Self {
            decay: 0.35,
            coupling: 0.25,
            excitation: 0.0,
            excitation_decay: 1.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub prefix: String,
    pub baseline: f64,
    pub mass: f64,
    pub strain: f64,
    pub confidence: f64,
    /// Last tick with observed excess mass; used by the Hawkes term.
    pub last_event: Option<u64>,
}

impl Node {
    pub fn new(prefix: impl Into<String>, baseline: f64) -> Self {
        Self {
            prefix: prefix.into(),
            baseline: baseline.max(1.0),
            mass: 0.0,
            strain: 0.0,
            confidence: 0.0,
            last_event: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub nodes: Vec<Node>,
    /// Current discrete tick; advances on every [`Self::step`].
    pub tick: u64,
    adj: Vec<Vec<(usize, f64)>>,
    cfg: FieldConfig,
}

impl Field {
    pub fn new(
        prefixes: Vec<String>,
        baselines: Vec<f64>,
        edges: Vec<(usize, usize, f64)>,
        cfg: FieldConfig,
    ) -> Result<Self, crate::Error> {
        if prefixes.len() != baselines.len() {
            return Err(crate::Error::InvalidField(
                "prefix/baseline length mismatch",
            ));
        }
        let n = prefixes.len();
        let mut adj = vec![Vec::new(); n];
        for (a, b, w) in edges {
            if a >= n || b >= n {
                return Err(crate::Error::NodeOutOfBounds(a.max(b)));
            }
            adj[a].push((b, w));
            adj[b].push((a, w));
        }
        Ok(Self {
            nodes: prefixes
                .into_iter()
                .zip(baselines)
                .map(|(p, b)| Node::new(p, b))
                .collect(),
            adj,
            cfg,
            tick: 0,
        })
    }

    pub fn observe(&mut self, obs: &[Observation]) -> Result<(), crate::Error> {
        for o in obs {
            let node = self
                .nodes
                .get_mut(o.node)
                .ok_or(crate::Error::NodeOutOfBounds(o.node))?;
            node.mass = o.mass.max(0.0);
            node.confidence = o.confidence.clamp(0.0, 1.0);
        }
        Ok(())
    }

    /// Advance the strain field one tick. Action effects are applied by
    /// [`Self::apply_effect`] before or after this call.
    pub fn step(&mut self) {
        self.tick = self.tick.saturating_add(1);
        let tick = self.tick;
        let old: Vec<f64> = self.nodes.iter().map(|n| n.strain).collect();
        let k = self.cfg.decay.clamp(0.0, 1.0);
        let c = self.cfg.coupling.clamp(0.0, 1.0);
        let alpha = self.cfg.excitation.max(0.0);
        let beta = self.cfg.excitation_decay.max(f64::EPSILON);
        for i in 0..self.nodes.len() {
            let previous_event = self.nodes[i].last_event;
            if self.nodes[i].mass > self.nodes[i].baseline {
                self.nodes[i].last_event = Some(tick);
            }
            let mut excess = (self.nodes[i].mass - self.nodes[i].baseline).max(0.0);
            let has_event = previous_event.is_some() || self.nodes[i].mass > self.nodes[i].baseline;
            if alpha > 0.0 && has_event {
                let last = previous_event.unwrap_or(tick);
                let dt = tick.saturating_sub(last) as f64;
                excess += alpha * (-beta * dt).exp();
            }
            let inflow: f64 = self.adj[i]
                .iter()
                .map(|(j, w)| w * old[*j])
                .sum::<f64>()
                .min(MAX_STRAIN);
            let next = (1.0 - k) * old[i] + k * (excess + c * inflow);
            self.nodes[i].strain = next.clamp(0.0, MAX_STRAIN);
        }
        // Physical strain is never normalized in place; belief_entropy()
        // derives a temporary distribution locally.
    }

    /// Apply an intervention effect at one node. Negative effect reduces
    /// strain; the caller is responsible for authorization.
    pub fn apply_effect(&mut self, node: usize, effect: f64) -> Result<(), crate::Error> {
        let n = self
            .nodes
            .get_mut(node)
            .ok_or(crate::Error::NodeOutOfBounds(node))?;
        n.strain = (n.strain + effect).clamp(0.0, MAX_STRAIN);
        Ok(())
    }

    pub fn min_confidence(&self) -> f64 {
        self.nodes
            .iter()
            .map(|n| n.confidence)
            .fold(1.0_f64, f64::min)
    }

    pub fn mean_confidence(&self) -> f64 {
        if self.nodes.is_empty() {
            return 0.0;
        }
        self.nodes.iter().map(|n| n.confidence).sum::<f64>() / self.nodes.len() as f64
    }

    /// Normalized Shannon entropy of the source belief, in [0,1].
    pub fn belief_entropy(&self) -> f64 {
        let n = self.nodes.len();
        if n < 2 {
            return 0.0;
        }
        let h = -self
            .nodes
            .iter()
            .map(|n| {
                let p = n.strain / (self.total_strain() + f64::EPSILON);
                if p > 0.0 { p * p.ln() } else { 0.0 }
            })
            .sum::<f64>();
        (h / (n as f64).ln()).clamp(0.0, 1.0)
    }

    fn total_strain(&self) -> f64 {
        self.nodes.iter().map(|n| n.strain).sum()
    }
}

#[cfg(test)]
mod field_tests {
    use super::*;

    #[test]
    fn all_zero_field_stays_zero_after_step() {
        let mut f = Field::new(
            vec!["192.0.2.0/24".into(), "192.0.2.1/32".into()],
            vec![100.0, 100.0],
            vec![],
            FieldConfig::default(),
        )
        .unwrap();
        f.step();
        f.step();
        for n in &f.nodes {
            assert_eq!(n.strain, 0.0);
        }
        assert_eq!(f.total_strain(), 0.0);
        assert_eq!(f.belief_entropy(), 0.0);
    }

    #[test]
    fn below_baseline_observation_creates_no_strain() {
        let mut f = Field::new(
            vec!["192.0.2.0/24".into()],
            vec![100.0],
            vec![],
            FieldConfig::default(),
        )
        .unwrap();
        f.observe(&[crate::observation::Observation {
            node: 0,
            mass: 50.0,
            confidence: 1.0,
        }])
        .unwrap();
        f.step();
        assert_eq!(f.nodes[0].strain, 0.0);
    }
}
