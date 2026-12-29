//! Live multi-account orchestrator enforcing startup reconciliation, magic-number
//! isolation, atomic change-only compliance state persistence, favorable-only SLTP
//! ratchets, kill switches, and fail-closed entry safety.

pub mod orchestrator;
pub mod persistence;
pub mod runtime;

pub use orchestrator::{
    AccountOrchestrator, BarStepInput, BarStepOutcome, EngineError, EngineOrderAction,
};
pub use persistence::{AuditEvent, InMemoryStateStore, StateStore};
pub use runtime::{LiveRuntime, LiveTelemetry, RuntimeConfig};
