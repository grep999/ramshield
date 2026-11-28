//! Prefix Strain Field (PSF) core.
//!
//! Consumes bounded per-prefix observations and produces a `Decision` plus an
//! evidence-bound, expiring `Intent`. No protocol encoding, no XDP, no WAL,
//! no I/O.

pub mod decision;
pub mod efficacy;
pub mod field;
pub mod intent;
pub mod observation;

pub use decision::{Action, ActionKind, Decision, DecisionConfig, choose};
pub use efficacy::Beta;
pub use field::{Field, FieldConfig, Node};
pub use intent::Intent;
pub use observation::Observation;

/// Result alias for the intelligence crate.
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    NodeOutOfBounds(usize),
    InvalidField(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NodeOutOfBounds(i) => write!(f, "observation node {i} out of bounds"),
            Self::InvalidField(s) => write!(f, "invalid field: {s}"),
        }
    }
}

impl std::error::Error for Error {}
