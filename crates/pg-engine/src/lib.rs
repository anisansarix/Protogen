//! Live multi-account orchestrator enforcing startup reconciliation, magic-number
//! and signal-tag isolation, atomic change-only compliance state persistence,
//! favorable-only SLTP ratchets, wall-clock `16:40 ET` auto-flat, cross-account
//! anti-hedging coordination, kill switches, and fail-closed entry safety.

pub mod coordinator;
pub mod mt5_adapter;
pub mod nt8_adapter;
pub mod orchestrator;
pub mod persistence;
pub mod port;
pub mod runtime;
pub mod sim_port;

pub use coordinator::{AccountExposureRecord, CrossAccountCoordinator};
pub use mt5_adapter::{
    mt5_position_to_port_position, mt5_report_to_port_report, Mt5ExecutionAdapter,
};
pub use nt8_adapter::{
    nt8_bar_to_utc_bar, nt8_fill_to_port_fill, nt8_position_to_port_position,
    nt8_report_to_port_report, nt8_spec_to_live_spec, Nt8ExecutionAdapter, Nt8ExecutionPort,
};
pub use orchestrator::{
    AccountOrchestrator, BarStepInput, BarStepOutcome, DeferredExit, EngineError,
    EngineOrderAction, FuturesBarStepInput,
};
pub use persistence::{AuditEvent, InMemoryStateStore, StateStore};
pub use port::{
    execute_order_cmd, BrokerOrderCmd, ExecutionEvent, ExecutionPort, HandshakeInfo, InFlightOrder,
    PortBrokerFill, PortBrokerPosition, PortReconciliationReport,
};
pub use runtime::{LiveRuntime, LiveTelemetry, RuntimeConfig};
pub use sim_port::{SimExecutionPort, SimPortConfig};
