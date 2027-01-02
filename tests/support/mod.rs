//! Deterministic test doubles for the first-turn integration tests.

mod gate;
mod model;
pub mod store;

pub use gate::{Gate, GateOpener, gate};
pub use model::{ExpectedAttempt, ScriptedModel, call};
