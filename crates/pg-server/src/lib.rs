//! Localhost API contract, DTOs, and persistent SQLite (WAL) state store backing
//! the browser-first React Operating Center (`ui/`).
//!
//! Optional Tauri v2 desktop wrapper remains deferred and decoupled from this crate.

pub mod api;
pub mod sqlite_store;

pub use api::{
    validate_loopback_bind, ApiEnvelope, HealthDto, KillSwitchRequest, ServerError, API_ROUTES,
    DEFAULT_BIND_HOST, DEFAULT_PORT, INITIAL_MIGRATION_SQL,
};
pub use sqlite_store::{SqliteStateStore, StoredAccountRecord};
