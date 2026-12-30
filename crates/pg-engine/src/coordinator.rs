//! In-process multi-account exposure coordinator backing fail-closed cross-account
//! anti-hedging enforcement via `pg_risk::SiblingAccountExposure`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_core::{CorrelationGroup, Direction};
use pg_risk::SiblingAccountExposure;
use serde::{Deserialize, Serialize};

use crate::port::PortBrokerPosition;

/// Persisted/live exposure record tracked per managed account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountExposureRecord {
    /// Account identifier.
    pub account_id: String,
    /// `true` only after a clean reconciliation and while connected.
    pub healthy: bool,
    /// Last received heartbeat or reconciliation UTC timestamp.
    pub last_heartbeat_utc: Option<DateTime<Utc>>,
    /// Open positions (including manual/external positions) on this account.
    pub open_positions: Vec<PortBrokerPosition>,
    /// Correlation groups whose live state is unknown (fail-closed when unhealthy).
    pub unknown_exposure_groups: Vec<CorrelationGroup>,
    /// Optional reason why the account is unhealthy/disconnected.
    pub status_reason: Option<String>,
}

/// Coordinates cross-account exposure snapshots for all managed ProtoGen accounts.
///
/// Any account that has never reconciled, explicitly disconnected, or missed heartbeats
/// beyond `max_heartbeat_age_secs` is reported as `healthy = false` with unknown groups
/// so `pg_risk::check_anti_hedging` blocks conflicting new entries fail-closed.
#[derive(Debug, Clone)]
pub struct CrossAccountCoordinator {
    max_heartbeat_age_secs: i64,
    accounts: BTreeMap<String, AccountExposureRecord>,
}

impl CrossAccountCoordinator {
    /// Creates a new coordinator flagging accounts stale after `max_heartbeat_age_secs`.
    #[must_use]
    pub fn new(max_heartbeat_age_secs: i64) -> Self {
        Self {
            max_heartbeat_age_secs: max_heartbeat_age_secs.max(1),
            accounts: BTreeMap::new(),
        }
    }

    /// Registers a managed account in fail-closed unhealthy state until first reconciliation.
    pub fn register_account(&mut self, account_id: impl Into<String>) {
        let id = account_id.into();
        self.accounts
            .entry(id.clone())
            .or_insert_with(|| AccountExposureRecord {
                account_id: id,
                healthy: false,
                last_heartbeat_utc: None,
                open_positions: Vec::new(),
                unknown_exposure_groups: CorrelationGroup::ALL.to_vec(),
                status_reason: Some("awaiting initial reconciliation".to_owned()),
            });
    }

    /// Hydrates last-persisted positions from SQLite on restart while keeping the account
    /// marked unhealthy (fail-closed) until live broker reconciliation succeeds.
    pub fn hydrate_persisted_positions(
        &mut self,
        account_id: impl Into<String>,
        positions: Vec<PortBrokerPosition>,
    ) {
        let id = account_id.into();
        self.accounts.insert(
            id.clone(),
            AccountExposureRecord {
                account_id: id,
                healthy: false,
                last_heartbeat_utc: None,
                open_positions: positions,
                unknown_exposure_groups: CorrelationGroup::ALL.to_vec(),
                status_reason: Some(
                    "hydrated from persistence; awaiting live reconciliation".to_owned(),
                ),
            },
        );
    }

    /// Replaces an account's live open-position snapshot (including manual positions)
    /// and marks the account healthy with a fresh heartbeat timestamp.
    pub fn update_account(
        &mut self,
        account_id: &str,
        positions: Vec<PortBrokerPosition>,
        now_utc: DateTime<Utc>,
    ) {
        self.accounts.insert(
            account_id.to_owned(),
            AccountExposureRecord {
                account_id: account_id.to_owned(),
                healthy: true,
                last_heartbeat_utc: Some(now_utc),
                open_positions: positions,
                unknown_exposure_groups: Vec::new(),
                status_reason: None,
            },
        );
    }

    /// Updates an account's heartbeat timestamp without modifying its open positions.
    pub fn record_heartbeat(&mut self, account_id: &str, now_utc: DateTime<Utc>) {
        if let Some(rec) = self.accounts.get_mut(account_id) {
            rec.last_heartbeat_utc = Some(now_utc);
        }
    }

    /// Marks an account disconnected/unhealthy and fails closed across all correlation groups.
    pub fn mark_disconnected(&mut self, account_id: &str, reason: &str) {
        self.mark_disconnected_with_unknown_groups(
            account_id,
            reason,
            CorrelationGroup::ALL.to_vec(),
        );
    }

    /// Marks an account disconnected/unhealthy with an explicit list of unknown groups
    /// (last-known open groups remain preserved in `open_groups`).
    pub fn mark_disconnected_with_unknown_groups(
        &mut self,
        account_id: &str,
        reason: &str,
        unknown_groups: Vec<CorrelationGroup>,
    ) {
        let entry = self
            .accounts
            .entry(account_id.to_owned())
            .or_insert_with(|| AccountExposureRecord {
                account_id: account_id.to_owned(),
                healthy: false,
                last_heartbeat_utc: None,
                open_positions: Vec::new(),
                unknown_exposure_groups: CorrelationGroup::ALL.to_vec(),
                status_reason: None,
            });
        entry.healthy = false;
        entry.unknown_exposure_groups = unknown_groups;
        entry.status_reason = Some(reason.to_owned());
    }

    /// Builds [`SiblingAccountExposure`] snapshots for every managed account except
    /// `target_account_id`, promoting stale heartbeats to `healthy = false` fail-closed.
    #[must_use]
    pub fn sibling_exposures_for(
        &self,
        target_account_id: &str,
        now_utc: DateTime<Utc>,
    ) -> Vec<SiblingAccountExposure> {
        self.accounts
            .values()
            .filter(|rec| rec.account_id != target_account_id)
            .map(|rec| {
                let is_stale = match rec.last_heartbeat_utc {
                    None => true,
                    Some(ts) => {
                        let age = (now_utc - ts).num_seconds();
                        age > self.max_heartbeat_age_secs || age < -5
                    }
                };
                let healthy = rec.healthy && !is_stale;

                let mut open_groups: BTreeMap<CorrelationGroup, Vec<Direction>> = BTreeMap::new();
                for pos in &rec.open_positions {
                    let group = position_group(pos);
                    let dirs = open_groups.entry(group).or_default();
                    if !dirs.contains(&pos.direction) {
                        dirs.push(pos.direction);
                    }
                }

                let unknown_exposure_groups = if healthy {
                    Vec::new()
                } else if rec.unknown_exposure_groups.is_empty() {
                    CorrelationGroup::ALL.to_vec()
                } else {
                    rec.unknown_exposure_groups.clone()
                };

                SiblingAccountExposure {
                    account_id: rec.account_id.clone(),
                    healthy,
                    open_groups,
                    unknown_exposure_groups,
                }
            })
            .collect()
    }

    /// Returns a snapshot of all tracked account exposure records (for UI/API/persistence).
    #[must_use]
    pub fn accounts(&self) -> &BTreeMap<String, AccountExposureRecord> {
        &self.accounts
    }
}

fn position_group(pos: &PortBrokerPosition) -> CorrelationGroup {
    pos.correlation_group.unwrap_or_else(|| {
        let sym_up = pos.symbol.to_ascii_uppercase();
        if sym_up.starts_with("XAU")
            || sym_up.starts_with("XAG")
            || sym_up.starts_with("MGC")
            || sym_up.starts_with("GC")
            || sym_up.starts_with("SI")
        {
            CorrelationGroup::Metals
        } else if sym_up.starts_with("MES")
            || sym_up.starts_with("MNQ")
            || sym_up.starts_with("ES")
            || sym_up.starts_with("NQ")
        {
            CorrelationGroup::UsEquityIndex
        } else {
            CorrelationGroup::FxG10
        }
    })
}
