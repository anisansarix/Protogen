//! Localhost API contract, DTOs, and persistent SQLite (WAL) state store backing
//! the browser-first React Operating Center (`ui/`).
//!
//! Optional Tauri v2 desktop wrapper remains deferred and decoupled from this crate.

pub mod api;
pub mod auth;
pub mod bridge_task;
pub mod compliance_view;
pub mod nt8_bridge_task;
pub mod routes;
pub mod sqlite_store;
pub mod state;
pub mod store_v2;

pub use api::{
    validate_loopback_bind, ApiEnvelope, HealthDto, KillSwitchRequest, ServerError, API_ROUTES,
    DEFAULT_BIND_HOST, DEFAULT_PORT, INITIAL_MIGRATION_SQL, MIGRATION_V2_SQL, MIGRATION_V3_SQL,
    MIGRATION_V3_VERSION,
};
pub use auth::{
    check_mt5_allowlist, constant_time_eq, generate_install_secret, load_or_create_secret,
    parse_mt5_allowlist,
};
pub use bridge_task::{run_mt5_session, spawn_demo_bridge_loop, BridgeRunnerConfig};
pub use compliance_view::{build_compliance_summary, AccountComplianceSummaryDto};
pub use nt8_bridge_task::{
    run_nt8_port_session, spawn_nt8_bridge_loop, spawn_sim_replay_loop, Nt8RunnerConfig,
};
pub use routes::build_router;
pub use sqlite_store::{SqliteStateStore, StoredAccountRecord};
pub use state::{AppState, ServerEvent};
pub use store_v2::{
    AttributionBucketDto, BridgeSnapshotRecord, DeploymentRecord, KillSwitchState,
    StoredAuditEvent, StoredBacktestRun, StoredTicketRecord, StoredTradeRecord,
};
