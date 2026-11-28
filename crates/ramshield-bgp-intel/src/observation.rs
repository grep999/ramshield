//! Bounded observation input. One observation updates one prefix node.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation {
    /// Index into the field's node table.
    pub node: usize,
    /// Observed mass in events/s or bytes/s (caller normalizes units).
    pub mass: f64,
    /// Observation confidence in [0,1]. Missing/partial telemetry lowers it.
    pub confidence: f64,
}

impl Observation {
    pub fn new(node: usize, mass: f64, confidence: f64) -> Self {
        Self {
            node,
            mass: mass.max(0.0),
            confidence: confidence.clamp(0.0, 1.0),
        }
    }
}
