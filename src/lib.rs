//! EDICT: authoritative persistent world simulation.

pub mod diagnostics;
pub mod domain;
pub mod scenario;
pub mod module;
pub mod ops;
pub mod rules;
pub mod state;
pub mod world;

pub use rules::{Content, Expr, Rule};
pub use world::{AdvanceResult, TickResult, World, WorldConfig};
