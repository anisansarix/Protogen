//! Atomic state persistence abstraction backing crash recovery.
//!
//! SQLite (WAL) implementations in `pg-server` implement [`StateStore`];
//! tests and dry-runs use [`InMemoryStateStore`].

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_compliance::AccountComplianceState;
use serde::{Deserialize, Serialize};

use crate::port::PortBrokerPosition;

/// Immutable audit trail entry recorded on every safety/execution transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Target account identifier.
    pub account_id: String,
    /// Event category (e.g., `"reconciliation"`, `"kill_switch"`, `"entry_approved"`).
    pub event_type: String,
    /// Human-readable summary.
    pub detail: String,
    /// UTC timestamp.
    pub created_at_utc: DateTime<Utc>,
}

/// Persistent storage contract for compliance state and audit logs.
pub trait StateStore {
    /// Atomically persists an account's compliance state (`sod_equity`, `HWM`, locks, date).
    fn save_compliance_state(&mut self, state: &AccountComplianceState) -> Result<(), String>;

    /// Loads previously persisted compliance state on restart.
    fn load_compliance_state(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountComplianceState>, String>;

    /// Appends an immutable audit trail event.
    fn append_audit(&mut self, event: AuditEvent) -> Result<(), String>;

    /// Persists an account's latest open positions (including manual positions) for
    /// cross-account anti-hedging recovery on restart. Default no-op for legacy stores.
    fn save_open_positions(
        &mut self,
        _account_id: &str,
        _positions: &[PortBrokerPosition],
    ) -> Result<(), String> {
        Ok(())
    }

    /// Loads last-persisted open positions for a single account. Default empty.
    fn load_open_positions(&self, _account_id: &str) -> Result<Vec<PortBrokerPosition>, String> {
        Ok(Vec::new())
    }

    /// Loads last-persisted open positions across all managed accounts. Default empty.
    fn load_all_open_positions(&self) -> Result<BTreeMap<String, Vec<PortBrokerPosition>>, String> {
        Ok(BTreeMap::new())
    }
}

/// Reference in-memory [`StateStore`] for deterministic unit tests and simulations.
#[derive(Debug, Default, Clone)]
pub struct InMemoryStateStore {
    compliance: BTreeMap<String, AccountComplianceState>,
    open_positions: BTreeMap<String, Vec<PortBrokerPosition>>,
    audit: Vec<AuditEvent>,
}

impl InMemoryStateStore {
    /// Creates an empty in-memory state store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all recorded audit events.
    #[must_use]
    pub fn audit_log(&self) -> &[AuditEvent] {
        &self.audit
    }
}

impl StateStore for InMemoryStateStore {
    fn save_compliance_state(&mut self, state: &AccountComplianceState) -> Result<(), String> {
        self.compliance
            .insert(state.account_id.clone(), state.clone());
        Ok(())
    }

    fn load_compliance_state(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountComplianceState>, String> {
        Ok(self.compliance.get(account_id).cloned())
    }

    fn append_audit(&mut self, event: AuditEvent) -> Result<(), String> {
        self.audit.push(event);
        Ok(())
    }

    fn save_open_positions(
        &mut self,
        account_id: &str,
        positions: &[PortBrokerPosition],
    ) -> Result<(), String> {
        self.open_positions
            .insert(account_id.to_owned(), positions.to_vec());
        Ok(())
    }

    fn load_open_positions(&self, account_id: &str) -> Result<Vec<PortBrokerPosition>, String> {
        Ok(self
            .open_positions
            .get(account_id)
            .cloned()
            .unwrap_or_default())
    }

    fn load_all_open_positions(&self) -> Result<BTreeMap<String, Vec<PortBrokerPosition>>, String> {
        Ok(self.open_positions.clone())
    }
}
