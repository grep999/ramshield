//! Bounded Beta posterior for intervention efficacy.
//!
//! Shadow-mode learning only. This module has no clock, I/O or authority; a
//! caller must clamp updates and audit outcomes before production use.

#[derive(Debug, Clone, Copy)]
pub struct Beta {
    pub a: f64,
    pub b: f64,
}

impl Beta {
    pub fn new(a: f64, b: f64) -> Self {
        Self {
            // F-48: the posterior saturates at 1e6 pseudo-counts by design
            // (shadow-mode only) — documented bound, not a defect.
            a: a.clamp(1.0, 1_000_000.0),
            b: b.clamp(1.0, 1_000_000.0),
        }
    }

    pub fn mean(&self) -> f64 {
        self.a / (self.a + self.b)
    }

    pub fn variance(&self) -> f64 {
        let sum = self.a + self.b;
        self.a * self.b / (sum * sum * (sum + 1.0))
    }

    pub fn update(&mut self, success: bool) {
        if success {
            self.a = (self.a + 1.0).min(1_000_000.0);
        } else {
            self.b = (self.b + 1.0).min(1_000_000.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beta_is_bounded_and_updates() {
        let mut b = Beta::new(2.0, 3.0);
        assert!((b.mean() - 0.4).abs() < 1e-9);
        b.update(true);
        assert!((b.mean() - 0.5).abs() < 1e-9);
        b.update(false);
        assert!((b.mean() - 3.0 / 7.0).abs() < 1e-9);
        // Pin the exact closed form, not just >0: Beta(3,4) variance is
        // a*b/(sum^2*(sum+1)) = 12/392 — a garbage variance impl (e.g. mean
        // squared, or swapped a/b) still clears a bare positivity check.
        let v = b.variance();
        assert!(
            (v - 12.0 / 392.0).abs() < 1e-9,
            "Beta(3,4) variance expected 12/392, got {v}"
        );
        let mut c = Beta::new(1_000_000.0, 1.0);
        c.update(true);
        assert_eq!(c.a, 1_000_000.0);
    }
}
