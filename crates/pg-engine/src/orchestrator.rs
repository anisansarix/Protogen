//! Multi-account live execution orchestrator.
//!
//! Enforces three non-negotiable runtime invariants:
//! 1. **Reconcile first:** No bar evaluation or entry is permitted until live broker
//!    reconciliation succeeds cleanly with zero unprotected managed positions.
//! 2. **Change-only persistence:** Writes compliance state only when a field changed
//!    (avoiding unconditional 1 Hz DB write amplification).
//! 3. **Fail-closed entries, open exits:** Kill switch, DB error, stale ticks, or wide
//!    spread block NEW entries — never exits or favorable SL ratchets.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceDecision, ComplianceError,
    NewsCalendarStatus,
};
use pg_core::{
    magic_number, Direction, FuturesInstrumentConfig, InstrumentConfig, LiveSymbolSpec,
    OpenPosition, PropFirmProfile, SignalTicket,
};
use pg_data::UtcBar;
use pg_mt5_bridge::{validate_favorable_sltp_ratchet, BridgeError, ReconciliationReport};
use pg_nt8_bridge::Nt8BridgeError;
use pg_risk::{
    FuturesRiskGuardContext, FuturesRiskGuardOutcome, RiskError, RiskGuard, RiskGuardContext,
    RiskGuardOutcome, SiblingAccountExposure,
};
use pg_strategy::{
    FuturesStrategy, FuturesStrategyContext, PositionSyncState, Strategy, StrategyContext,
    StrategyDecision, StrategyExitReason,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::persistence::{AuditEvent, StateStore};
use crate::port::{PortBrokerFill, PortBrokerPosition, PortReconciliationReport};

/// Non-emergency strategy exit deferred until `min_exit_hold_seconds` has elapsed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredExit {
    /// Contract/instrument symbol.
    pub symbol: String,
    /// Owning strategy tag.
    pub tag: String,
    /// Exit audit reason.
    pub reason: String,
    /// Earliest UTC timestamp at which the deferred exit may execute.
    pub execute_after_utc: DateTime<Utc>,
}

/// Typed errors returned by [`AccountOrchestrator`].
#[derive(Debug, Error)]
pub enum EngineError {
    /// Entry evaluation attempted before successful broker reconciliation.
    #[error("account '{account_id}' is not reconciled with live broker state")]
    NotReconciled {
        /// Account identifier.
        account_id: String,
    },
    /// Persistence error (blocks new entries fail-closed).
    #[error("state persistence error: {0}")]
    Persistence(String),
    /// Compliance evaluation error.
    #[error(transparent)]
    Compliance(#[from] ComplianceError),
    /// Risk evaluation error.
    #[error(transparent)]
    Risk(#[from] RiskError),
    /// MT5 bridge guard error.
    #[error(transparent)]
    Bridge(#[from] BridgeError),
    /// NinjaTrader 8 bridge error.
    #[error(transparent)]
    Nt8Bridge(#[from] Nt8BridgeError),
}

/// Execution command emitted by the orchestrator toward `pg-mt5-bridge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum EngineOrderAction {
    /// No broker action required.
    None,
    /// Open a new protected market order.
    SubmitEntry {
        /// Risk-approved ticket with exact floored `actual_risk_usd`.
        ticket: SignalTicket,
    },
    /// Tighten Stop-Loss favorably via `TRADE_ACTION_SLTP`.
    ModifyStopLoss {
        /// Symbol.
        symbol: String,
        /// Scoped magic number.
        magic_number: u64,
        /// Tightened broker-side Stop-Loss.
        new_stop_loss: Decimal,
    },
    /// Close an existing managed position.
    ClosePosition {
        /// Symbol.
        symbol: String,
        /// Scoped magic number.
        magic_number: u64,
        /// Reason for closing.
        reason: String,
    },
    /// Emergency flatten triggered by daily loss or breach limit.
    EmergencyFlattenAll {
        /// Reason string.
        reason: String,
    },
}

/// Output returned after processing one closed bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarStepOutcome {
    /// Authoritative compliance decision.
    pub compliance: ComplianceDecision,
    /// Action to forward to `pg-mt5-bridge` (if any).
    pub order_action: EngineOrderAction,
    /// Whether compliance state changed and was persisted.
    pub state_persisted: bool,
    /// Explicit block reasons (empty when action succeeded or held normally).
    pub notes: Vec<String>,
}

/// Input context for [`AccountOrchestrator::on_closed_bar`].
pub struct BarStepInput<'a> {
    /// Evaluation timestamp in UTC.
    pub now_utc: DateTime<Utc>,
    /// Current broker balance.
    pub current_balance: Decimal,
    /// Current broker floating equity.
    pub current_equity: Decimal,
    /// Instrument config.
    pub instrument: &'a InstrumentConfig,
    /// Live broker spec and quote snapshot.
    pub live_spec: &'a LiveSymbolSpec,
    /// All open/pending positions across the account (for currency exposure).
    pub open_positions: &'a [OpenPosition],
    /// Open position owned specifically by this `(strategy, symbol)`, if any.
    pub managed_position: Option<&'a PositionSyncState>,
    /// Trades already executed today on this symbol.
    pub trades_today_for_symbol: u32,
    /// Closed execution-timeframe bars (oldest -> newest).
    pub ltf_bars: &'a [UtcBar],
    /// Strictly closed higher-timeframe bars (oldest -> newest).
    pub htf_bars: &'a [UtcBar],
    /// Currency-aware news calendar status.
    pub news_status: &'a NewsCalendarStatus,
    /// Max allowed live tick age in seconds.
    pub max_tick_age_seconds: i64,
    /// Max allowed live spread in price units.
    pub max_allowed_spread_price: Decimal,
    /// Per-account max lot cap.
    pub max_lot_cap: Decimal,
}

/// Input context for [`AccountOrchestrator::on_closed_futures_bar`].
pub struct FuturesBarStepInput<'a> {
    /// Evaluation timestamp in UTC.
    pub now_utc: DateTime<Utc>,
    /// Current broker cash balance in USD.
    pub current_balance: Decimal,
    /// Current broker net liquidation / equity in USD.
    pub current_equity: Decimal,
    /// Futures contract template configuration.
    pub instrument: &'a FuturesInstrumentConfig,
    /// Live broker symbol spec and quote snapshot.
    pub live_spec: &'a LiveSymbolSpec,
    /// Open/pending positions across the account (for correlation & scaling exposure).
    pub open_positions: &'a [OpenPosition],
    /// Raw broker open positions (including manual) for netting owner checks.
    pub broker_open_positions: &'a [PortBrokerPosition],
    /// Sibling account exposure snapshots for cross-account anti-hedging.
    pub sibling_accounts: &'a [SiblingAccountExposure],
    /// Open position owned specifically by this `(strategy, contract)`, if any.
    pub managed_position: Option<&'a PositionSyncState>,
    /// UTC timestamp when `managed_position` opened (enforces `min_exit_hold_seconds`).
    pub managed_opened_at_utc: Option<DateTime<Utc>>,
    /// Trades already executed today on this contract root.
    pub trades_today_for_symbol: u32,
    /// Closed execution-timeframe bars (oldest -> newest).
    pub ltf_bars: &'a [UtcBar],
    /// Strictly closed higher-timeframe bars (oldest -> newest).
    pub htf_bars: &'a [UtcBar],
    /// News calendar status (ignored when `profile.news_blackout_enabled == false`).
    pub news_status: &'a NewsCalendarStatus,
    /// Max allowed live tick age in seconds.
    pub max_tick_age_seconds: i64,
    /// Max allowed live spread in price units.
    pub max_allowed_spread_price: Decimal,
    /// Account/strategy max contract cap before scaling-tier narrowing.
    pub max_contracts_cap: u32,
    /// Minimum broker stop distance in ticks.
    pub stops_level_ticks: u32,
}

/// Coordinates compliance, strategy, risk guard, reconciliation, and persistence
/// for a single prop-firm account.
pub struct AccountOrchestrator {
    /// Account identifier.
    pub account_id: String,
    /// Immutable prop-firm rule profile.
    pub profile: PropFirmProfile,
    /// Live compliance state (persisted atomically on change).
    pub compliance_state: AccountComplianceState,
    /// Whether live broker reconciliation succeeded cleanly.
    pub reconciled: bool,
    /// Operator kill switch halting new entries immediately.
    pub kill_switch_active: bool,
    /// True when the latest in-memory compliance state failed to persist and must be retried.
    pub compliance_dirty: bool,
    /// Set when the latest broker state refresh failed or is stale (blocks NEW entries only; never exits).
    pub broker_state_error: Option<String>,
    /// Non-emergency strategy exits deferred until `min_exit_hold_seconds` elapses.
    pub deferred_exits: Vec<DeferredExit>,
    /// Active single-strategy owner per uppercase futures contract symbol (netting invariant).
    pub strategy_owners: BTreeMap<String, String>,
}

impl AccountOrchestrator {
    /// Initializes an orchestrator, hydrating persisted state if available.
    pub fn bootstrap<S: StateStore>(
        account_id: impl Into<String>,
        profile: PropFirmProfile,
        store: &mut S,
        now_utc: DateTime<Utc>,
    ) -> Result<Self, EngineError> {
        let id = account_id.into();
        let compliance_state = match store
            .load_compliance_state(&id)
            .map_err(EngineError::Persistence)?
        {
            Some(existing) => existing,
            None => {
                let fresh = AccountComplianceState::new(id.clone(), &profile, now_utc)?;
                store
                    .save_compliance_state(&fresh)
                    .map_err(EngineError::Persistence)?;
                fresh
            }
        };

        Ok(Self {
            account_id: id,
            profile,
            compliance_state,
            reconciled: false,
            kill_switch_active: false,
            compliance_dirty: false,
            broker_state_error: None,
            deferred_exits: Vec::new(),
            strategy_owners: BTreeMap::new(),
        })
    }

    /// Applies broker-agnostic [`PortReconciliationReport`], hydrating single-strategy
    /// contract ownership and persisting open positions for cross-account recovery.
    pub fn apply_port_reconciliation<S: StateStore>(
        &mut self,
        report: &PortReconciliationReport,
        store: &mut S,
        now_utc: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.reconciled = report.safe_to_resume_entries;
        self.strategy_owners.clear();
        for pos in &report.managed_positions {
            if !pos.tag.trim().is_empty() {
                self.strategy_owners
                    .insert(pos.symbol.to_ascii_uppercase(), pos.tag.clone());
            }
        }
        store
            .save_open_positions(&self.account_id, &report.all_positions())
            .map_err(EngineError::Persistence)?;

        let detail = if report.safe_to_resume_entries {
            format!(
                "reconciled ok: {} managed, {} manual position(s)",
                report.managed_positions.len(),
                report.manual_positions.len()
            )
        } else {
            format!(
                "reconciliation halted: unprotected={:?}, anti_hedge={:?}",
                report.unprotected_ids, report.anti_hedge_violations
            )
        };
        store
            .append_audit(AuditEvent {
                account_id: self.account_id.clone(),
                event_type: "reconciliation".to_owned(),
                detail,
                created_at_utc: now_utc,
            })
            .map_err(EngineError::Persistence)?;
        Ok(())
    }

    fn persist_compliance_best_effort<S: StateStore>(
        &mut self,
        prev_state: &AccountComplianceState,
        store: &mut S,
    ) -> (bool, Option<String>) {
        let needs_save = self.compliance_dirty || self.compliance_state != *prev_state;
        if !needs_save {
            return (false, None);
        }
        match store.save_compliance_state(&self.compliance_state) {
            Ok(()) => {
                self.compliance_dirty = false;
                (true, None)
            }
            Err(err) => {
                self.compliance_dirty = true;
                (false, Some(err))
            }
        }
    }

    /// Wall-clock timer step enforcing mandatory `16:40 ET` auto-flat, soft-DLL / emergency
    /// flatten, and any matured deferred non-emergency exits — even with zero bar closes.
    ///
    /// Never gated on `reconciled`, `kill_switch_active`, or DB write success so protective
    /// exits always fire (Invariant #6).
    pub fn on_timer_tick<S: StateStore>(
        &mut self,
        now_utc: DateTime<Utc>,
        current_balance: Decimal,
        current_equity: Decimal,
        open_positions: &[PortBrokerPosition],
        store: &mut S,
    ) -> Result<Vec<EngineOrderAction>, EngineError> {
        let prev_state = self.compliance_state.clone();
        let news_status = NewsCalendarStatus::Unavailable;
        let compliance = evaluate_compliance(
            &self.profile,
            &mut self.compliance_state,
            current_balance,
            current_equity,
            now_utc,
            None,
            &news_status,
        )?;
        // Never abort before evaluating protective exits on a persistence error.
        let _ = self.persist_compliance_best_effort(&prev_state, store);

        // Priority 1: Emergency flatten (16:40 ET, soft-DLL, breach) NEVER waits for min-hold.
        if compliance.should_emergency_flatten {
            self.deferred_exits.clear();
            let reason = if compliance.block_reasons.is_empty() {
                "compliance emergency flatten threshold reached".to_owned()
            } else {
                compliance.block_reasons.join("; ")
            };
            return Ok(vec![EngineOrderAction::EmergencyFlattenAll { reason }]);
        }

        // Prune deferred exits for positions already closed by SL/TP, and fire matured ones.
        let mut actions = Vec::new();
        let mut remaining = Vec::with_capacity(self.deferred_exits.len());
        let pending = std::mem::take(&mut self.deferred_exits);
        for deferred in pending {
            let sym_up = deferred.symbol.to_ascii_uppercase();
            let still_open = open_positions
                .iter()
                .any(|p| p.symbol.to_ascii_uppercase() == sym_up && p.tag == deferred.tag);
            if !still_open {
                continue;
            }
            if now_utc >= deferred.execute_after_utc {
                let magic = magic_number(&self.account_id, &deferred.tag, &deferred.symbol);
                actions.push(EngineOrderAction::ClosePosition {
                    symbol: deferred.symbol,
                    magic_number: magic,
                    reason: deferred.reason,
                });
            } else {
                remaining.push(deferred);
            }
        }
        self.deferred_exits = remaining;

        Ok(actions)
    }

    /// Records a closed execution fill into [`AccountComplianceState::record_closed_trade`]
    /// and persists atomically only when compliance state changed.
    ///
    /// Returns `true` if state changed and was persisted.
    pub fn on_fill<S: StateStore>(
        &mut self,
        fill: &PortBrokerFill,
        store: &mut S,
    ) -> Result<bool, EngineError> {
        let prev_state = self.compliance_state.clone();
        self.compliance_state.record_closed_trade(
            &self.profile,
            fill.hold_duration_secs,
            fill.net_pnl_usd(),
            fill.closed_at_utc,
        )?;
        let changed = self.compliance_state != prev_state;
        if changed {
            if let Err(err) = store.save_compliance_state(&self.compliance_state) {
                // Roll back so a retry of this fill never double-counts PnL.
                self.compliance_state = prev_state;
                self.compliance_dirty = true;
                return Err(EngineError::Persistence(err));
            }
            self.compliance_dirty = false;
        }
        Ok(changed)
    }

    /// Alias for [`Self::on_fill`].
    pub fn record_fill<S: StateStore>(
        &mut self,
        fill: &PortBrokerFill,
        store: &mut S,
    ) -> Result<bool, EngineError> {
        self.on_fill(fill, store)
    }

    /// Releases single-strategy ownership for a contract once confirmed flat.
    pub fn release_contract_owner(&mut self, symbol: &str, strategy_id: &str) {
        let sym_up = symbol.to_ascii_uppercase();
        if self.strategy_owners.get(&sym_up).map(String::as_str) == Some(strategy_id) {
            self.strategy_owners.remove(&sym_up);
        }
    }

    /// Verifies the v1 single-strategy-owner per `(account, contract)` netting constraint.
    pub fn check_futures_contract_owner(
        &self,
        symbol: &str,
        strategy_id: &str,
        broker_open_positions: &[PortBrokerPosition],
    ) -> Result<(), String> {
        let sym_up = symbol.to_ascii_uppercase();
        if let Some(owner) = self.strategy_owners.get(&sym_up) {
            if owner != strategy_id {
                return Err(format!(
                    "netting contract '{sym_up}' is already owned by strategy '{owner}'"
                ));
            }
        }
        for pos in broker_open_positions {
            if pos.symbol.to_ascii_uppercase() == sym_up {
                if pos.is_manual() {
                    return Err(format!(
                        "netting contract '{sym_up}' has an open manual position"
                    ));
                }
                if pos.tag != strategy_id {
                    return Err(format!(
                        "netting contract '{sym_up}' is already owned by strategy '{}'",
                        pos.tag
                    ));
                }
            }
        }
        Ok(())
    }

    /// Evaluates one closed futures bar through `pg-compliance` -> `FuturesStrategy` -> `pg-risk`.
    pub fn on_closed_futures_bar<S: StateStore>(
        &mut self,
        input: &FuturesBarStepInput<'_>,
        strategy: &mut dyn FuturesStrategy,
        store: &mut S,
    ) -> Result<BarStepOutcome, EngineError> {
        if !self.reconciled {
            return Err(EngineError::NotReconciled {
                account_id: self.account_id.clone(),
            });
        }

        let prev_state = self.compliance_state.clone();
        let compliance = evaluate_compliance(
            &self.profile,
            &mut self.compliance_state,
            input.current_balance,
            input.current_equity,
            input.now_utc,
            None,
            input.news_status,
        )?;
        let (state_persisted, persist_err) =
            self.persist_compliance_best_effort(&prev_state, store);

        // Priority 1: Emergency flatten (16:40 ET / soft-DLL / breach) overrides everything,
        // including persistence errors.
        if compliance.should_emergency_flatten {
            self.deferred_exits.clear();
            let reason = if compliance.block_reasons.is_empty() {
                "compliance emergency flatten threshold reached".to_owned()
            } else {
                compliance.block_reasons.join("; ")
            };
            let mut notes = compliance.block_reasons.clone();
            if let Some(err) = persist_err {
                notes.push(format!("persistence error (exit still emitted): {err}"));
            }
            return Ok(BarStepOutcome {
                order_action: EngineOrderAction::EmergencyFlattenAll { reason },
                notes,
                compliance,
                state_persisted,
            });
        }

        let strat_decision = strategy.on_closed_bar(&FuturesStrategyContext {
            now_utc: input.now_utc,
            instrument: input.instrument,
            ltf_bars: input.ltf_bars,
            htf_bars: input.htf_bars,
            open_position: input.managed_position,
        });
        let magic = magic_number(&self.account_id, strategy.id(), &input.instrument.symbol);

        let mut notes = Vec::new();
        if let Some(err) = &persist_err {
            notes.push(format!(
                "persistence error (entries blocked fail-closed): {err}"
            ));
        }
        let order_action = match strat_decision {
            StrategyDecision::Hold => EngineOrderAction::None,
            StrategyDecision::Exit(reason) => {
                let label = match reason {
                    StrategyExitReason::EndOfDayFlat => "eod_flat".to_owned(),
                    StrategyExitReason::SignalInvalidation { reason } => reason,
                };
                let effective_opened_at = input
                    .managed_opened_at_utc
                    .or_else(|| input.managed_position.map(|p| p.opened_at_utc));
                if let (Some(ms), Some(opened_at)) =
                    (&self.profile.microscalp_guard, effective_opened_at)
                {
                    let min_secs = i64::try_from(ms.min_exit_hold_seconds).unwrap_or(i64::MAX);
                    let execute_after = opened_at + Duration::seconds(min_secs);
                    if input.now_utc < execute_after {
                        let sym_up = input.instrument.symbol.to_ascii_uppercase();
                        let already_queued = self.deferred_exits.iter().any(|d| {
                            d.symbol.to_ascii_uppercase() == sym_up && d.tag == strategy.id()
                        });
                        if !already_queued {
                            self.deferred_exits.push(DeferredExit {
                                symbol: input.instrument.symbol.clone(),
                                tag: strategy.id().to_owned(),
                                reason: label,
                                execute_after_utc: execute_after,
                            });
                        }
                        notes.push(format!(
                            "non-emergency exit deferred until {execute_after} for min_exit_hold_seconds ({}s)",
                            ms.min_exit_hold_seconds
                        ));
                        return Ok(BarStepOutcome {
                            compliance,
                            order_action: EngineOrderAction::None,
                            state_persisted,
                            notes,
                        });
                    }
                }
                EngineOrderAction::ClosePosition {
                    symbol: input.instrument.symbol.clone(),
                    magic_number: magic,
                    reason: label,
                }
            }
            StrategyDecision::TrailStopLoss { new_stop_loss } => {
                let Some(pos) = input.managed_position else {
                    notes.push("trail_stop_loss ignored: no open managed position".to_owned());
                    return Ok(BarStepOutcome {
                        compliance,
                        order_action: EngineOrderAction::None,
                        state_persisted,
                        notes,
                    });
                };
                validate_favorable_sltp_ratchet(pos.direction, pos.stop_loss, new_stop_loss)?;
                EngineOrderAction::ModifyStopLoss {
                    symbol: input.instrument.symbol.clone(),
                    magic_number: magic,
                    new_stop_loss,
                }
            }
            StrategyDecision::Enter(intent) => {
                if self.kill_switch_active {
                    notes.push("kill switch active: new entry blocked".to_owned());
                    EngineOrderAction::None
                } else if let Some(err) = &self.broker_state_error {
                    notes.push(format!(
                        "broker state refresh failed/stale: new entry blocked fail-closed ({err})"
                    ));
                    EngineOrderAction::None
                } else if persist_err.is_some() {
                    notes.push("persistence error: new entry blocked fail-closed".to_owned());
                    EngineOrderAction::None
                } else if let Err(owner_err) = self.check_futures_contract_owner(
                    &input.instrument.symbol,
                    strategy.id(),
                    input.broker_open_positions,
                ) {
                    notes.push(owner_err);
                    EngineOrderAction::None
                } else {
                    let out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
                        account_id: &self.account_id,
                        strategy_id: strategy.id(),
                        profile: &self.profile,
                        compliance: &compliance,
                        instrument: input.instrument,
                        live_spec: input.live_spec,
                        open_positions: input.open_positions,
                        sibling_accounts: input.sibling_accounts,
                        trades_today_for_symbol: input.trades_today_for_symbol,
                        closed_balance: input.current_balance,
                        effective_equity: input.current_equity,
                        direction: intent.direction,
                        entry_price: intent.entry_price,
                        stop_loss: intent.stop_loss,
                        take_profit: intent.take_profit,
                        max_tick_age_seconds: input.max_tick_age_seconds,
                        max_allowed_spread_price: input.max_allowed_spread_price,
                        max_contracts_cap: input.max_contracts_cap,
                        stops_level_ticks: input.stops_level_ticks,
                        now_utc: input.now_utc,
                    })?;
                    match out {
                        FuturesRiskGuardOutcome::Approved { ticket, .. } => {
                            self.strategy_owners.insert(
                                input.instrument.symbol.to_ascii_uppercase(),
                                strategy.id().to_owned(),
                            );
                            store
                                .append_audit(AuditEvent {
                                    account_id: self.account_id.clone(),
                                    event_type: "entry_approved".to_owned(),
                                    detail: format!(
                                        "{} {} {} contract(s) (${} risk)",
                                        ticket.symbol,
                                        match ticket.direction {
                                            Direction::Long => "long",
                                            Direction::Short => "short",
                                        },
                                        ticket.final_lot_size,
                                        ticket.actual_risk_usd
                                    ),
                                    created_at_utc: input.now_utc,
                                })
                                .map_err(EngineError::Persistence)?;
                            EngineOrderAction::SubmitEntry { ticket }
                        }
                        FuturesRiskGuardOutcome::Rejected { reasons, .. } => {
                            notes.extend(reasons);
                            EngineOrderAction::None
                        }
                    }
                }
            }
        };

        Ok(BarStepOutcome {
            compliance,
            order_action,
            state_persisted,
            notes,
        })
    }

    /// Applies startup/reconnect broker reconciliation before allowing bar evaluation.
    pub fn apply_reconciliation<S: StateStore>(
        &mut self,
        report: &ReconciliationReport,
        store: &mut S,
        now_utc: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.reconciled = report.safe_to_resume_entries;
        let detail = if report.safe_to_resume_entries {
            format!(
                "reconciled ok: {} managed, {} manual position(s)",
                report.managed_positions.len(),
                report.manual_positions.len()
            )
        } else {
            format!(
                "reconciliation halted: unprotected ticket(s) {:?}",
                report.unprotected_tickets
            )
        };
        store
            .append_audit(AuditEvent {
                account_id: self.account_id.clone(),
                event_type: "reconciliation".to_owned(),
                detail,
                created_at_utc: now_utc,
            })
            .map_err(EngineError::Persistence)?;
        Ok(())
    }

    /// Engages the operator kill switch (blocks NEW entries; never exits).
    pub fn engage_kill_switch<S: StateStore>(
        &mut self,
        reason: &str,
        store: &mut S,
        now_utc: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.kill_switch_active = true;
        store
            .append_audit(AuditEvent {
                account_id: self.account_id.clone(),
                event_type: "kill_switch_engaged".to_owned(),
                detail: reason.to_owned(),
                created_at_utc: now_utc,
            })
            .map_err(EngineError::Persistence)?;
        Ok(())
    }

    /// Evaluates one closed bar through `pg-compliance` -> `Strategy` -> `pg-risk`.
    pub fn on_closed_bar<S: StateStore>(
        &mut self,
        input: &BarStepInput<'_>,
        strategy: &mut dyn Strategy,
        store: &mut S,
    ) -> Result<BarStepOutcome, EngineError> {
        if !self.reconciled {
            return Err(EngineError::NotReconciled {
                account_id: self.account_id.clone(),
            });
        }

        let prev_state = self.compliance_state.clone();
        let compliance = evaluate_compliance(
            &self.profile,
            &mut self.compliance_state,
            input.current_balance,
            input.current_equity,
            input.now_utc,
            Some((
                input.instrument.base_currency,
                input.instrument.quote_currency,
            )),
            input.news_status,
        )?;

        // Change-only atomic persistence (never blocks emergency or normal exits).
        let (state_persisted, persist_err) =
            self.persist_compliance_best_effort(&prev_state, store);

        // Priority 1: Emergency flatten overrides everything, including persistence errors.
        if compliance.should_emergency_flatten {
            let mut notes = compliance.block_reasons.clone();
            if let Some(err) = persist_err {
                notes.push(format!("persistence error (exit still emitted): {err}"));
            }
            return Ok(BarStepOutcome {
                order_action: EngineOrderAction::EmergencyFlattenAll {
                    reason: "compliance emergency flatten threshold reached".to_owned(),
                },
                notes,
                compliance,
                state_persisted,
            });
        }

        let strat_decision = strategy.on_closed_bar(&StrategyContext {
            now_utc: input.now_utc,
            instrument: input.instrument,
            ltf_bars: input.ltf_bars,
            htf_bars: input.htf_bars,
            open_position: input.managed_position,
        });
        let magic = magic_number(&self.account_id, strategy.id(), &input.instrument.symbol);

        let mut notes = Vec::new();
        if let Some(err) = &persist_err {
            notes.push(format!(
                "persistence error (entries blocked fail-closed): {err}"
            ));
        }
        let order_action = match strat_decision {
            StrategyDecision::Hold => EngineOrderAction::None,
            StrategyDecision::Exit(reason) => {
                // Exits are NEVER blocked by kill switch or compliance halts.
                let label = match reason {
                    StrategyExitReason::EndOfDayFlat => "eod_flat".to_owned(),
                    StrategyExitReason::SignalInvalidation { reason } => reason,
                };
                EngineOrderAction::ClosePosition {
                    symbol: input.instrument.symbol.clone(),
                    magic_number: magic,
                    reason: label,
                }
            }
            StrategyDecision::TrailStopLoss { new_stop_loss } => {
                let Some(pos) = input.managed_position else {
                    notes.push("trail_stop_loss ignored: no open managed position".to_owned());
                    return Ok(BarStepOutcome {
                        compliance,
                        order_action: EngineOrderAction::None,
                        state_persisted,
                        notes,
                    });
                };
                validate_favorable_sltp_ratchet(pos.direction, pos.stop_loss, new_stop_loss)?;
                EngineOrderAction::ModifyStopLoss {
                    symbol: input.instrument.symbol.clone(),
                    magic_number: magic,
                    new_stop_loss,
                }
            }
            StrategyDecision::Enter(intent) => {
                if self.kill_switch_active {
                    notes.push("kill switch active: new entry blocked".to_owned());
                    EngineOrderAction::None
                } else if let Some(err) = &self.broker_state_error {
                    notes.push(format!(
                        "broker state refresh failed/stale: new entry blocked fail-closed ({err})"
                    ));
                    EngineOrderAction::None
                } else if persist_err.is_some() {
                    notes.push("persistence error: new entry blocked fail-closed".to_owned());
                    EngineOrderAction::None
                } else {
                    let out = RiskGuard::evaluate_entry(&RiskGuardContext {
                        account_id: &self.account_id,
                        strategy_id: strategy.id(),
                        profile: &self.profile,
                        compliance: &compliance,
                        instrument: input.instrument,
                        live_spec: input.live_spec,
                        open_positions: input.open_positions,
                        trades_today_for_symbol: input.trades_today_for_symbol,
                        effective_equity: input.current_equity,
                        direction: intent.direction,
                        entry_price: intent.entry_price,
                        stop_loss: intent.stop_loss,
                        take_profit: intent.take_profit,
                        max_tick_age_seconds: input.max_tick_age_seconds,
                        max_allowed_spread_price: input.max_allowed_spread_price,
                        max_lot_cap: input.max_lot_cap,
                        now_utc: input.now_utc,
                    })?;
                    match out {
                        RiskGuardOutcome::Approved { ticket, .. } => {
                            store
                                .append_audit(AuditEvent {
                                    account_id: self.account_id.clone(),
                                    event_type: "entry_approved".to_owned(),
                                    detail: format!(
                                        "{} {} {} lots (${} risk)",
                                        ticket.symbol,
                                        match ticket.direction {
                                            Direction::Long => "long",
                                            Direction::Short => "short",
                                        },
                                        ticket.final_lot_size,
                                        ticket.actual_risk_usd
                                    ),
                                    created_at_utc: input.now_utc,
                                })
                                .map_err(EngineError::Persistence)?;
                            EngineOrderAction::SubmitEntry { ticket }
                        }
                        RiskGuardOutcome::Rejected { reasons, .. } => {
                            notes.extend(reasons);
                            EngineOrderAction::None
                        }
                    }
                }
            }
        };

        Ok(BarStepOutcome {
            compliance,
            order_action,
            state_persisted,
            notes,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use pg_data::Timeframe;
    use pg_strategy::{LondonPullbackStrategy, StrategyEntryIntent};
    use rust_decimal_macros::dec;
    use std::path::PathBuf;

    use super::*;
    use crate::persistence::InMemoryStateStore;

    struct ForceExitStrategy;
    impl Strategy for ForceExitStrategy {
        fn id(&self) -> &'static str {
            "force_exit"
        }
        fn on_closed_bar(&mut self, _ctx: &StrategyContext<'_>) -> StrategyDecision {
            StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat)
        }
        fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
    }

    struct ForceEnterStrategy;
    impl Strategy for ForceEnterStrategy {
        fn id(&self) -> &'static str {
            "force_enter"
        }
        fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
            StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: dec!(1.08500),
                stop_loss: dec!(1.08300),
                take_profit: Some(dec!(1.08800)),
                reason: "test".to_owned(),
            })
        }
        fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
    }

    fn load_fp() -> PropFirmProfile {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        PropFirmProfile::from_toml_file(&p).unwrap()
    }

    fn load_eurusd() -> InstrumentConfig {
        let p =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments/EURUSD.toml");
        InstrumentConfig::from_toml_file(&p).unwrap()
    }

    fn mk_input<'a>(
        now: DateTime<Utc>,
        inst: &'a InstrumentConfig,
        spec: &'a LiveSymbolSpec,
        bars: &'a [UtcBar],
        cal: &'a NewsCalendarStatus,
    ) -> BarStepInput<'a> {
        BarStepInput {
            now_utc: now,
            current_balance: dec!(25000),
            current_equity: dec!(25000),
            instrument: inst,
            live_spec: spec,
            open_positions: &[],
            managed_position: None,
            trades_today_for_symbol: 0,
            ltf_bars: bars,
            htf_bars: bars,
            news_status: cal,
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.00020),
            max_lot_cap: dec!(10.00),
        }
    }

    #[test]
    fn refuses_bar_evaluation_before_reconciliation() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let mut store = InMemoryStateStore::new();
        let mut orch = AccountOrchestrator::bootstrap("fp1", load_fp(), &mut store, now).unwrap();
        let inst = load_eurusd();
        let spec = LiveSymbolSpec {
            symbol: "EURUSD".to_owned(),
            tick_size: dec!(0.00001),
            tick_value: dec!(1.00),
            contract_size: dec!(100000),
            volume_min: dec!(0.01),
            volume_max: dec!(100.00),
            volume_step: dec!(0.01),
            stops_level_points: 20,
            digits: 5,
            bid: dec!(1.08500),
            ask: dec!(1.08504),
            updated_at_utc: now,
        };
        let bars = vec![UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::M15,
            now,
            dec!(1.0850),
            dec!(1.0860),
            dec!(1.0840),
            dec!(1.0850),
            100,
            4,
        )];
        let cal = NewsCalendarStatus::Fresh {
            events: vec![],
            updated_at_utc: now,
        };
        let mut strat = LondonPullbackStrategy::default();
        assert!(matches!(
            orch.on_closed_bar(
                &mk_input(now, &inst, &spec, &bars, &cal),
                &mut strat,
                &mut store
            ),
            Err(EngineError::NotReconciled { .. })
        ));
    }

    #[test]
    fn kill_switch_blocks_new_entries_but_allows_exits() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let mut store = InMemoryStateStore::new();
        let mut orch = AccountOrchestrator::bootstrap("fp1", load_fp(), &mut store, now).unwrap();
        orch.apply_reconciliation(
            &ReconciliationReport {
                managed_positions: vec![],
                manual_positions: vec![],
                unprotected_tickets: vec![],
                net_realized_deal_pnl: Decimal::ZERO,
                total_commission: Decimal::ZERO,
                total_swap: Decimal::ZERO,
                safe_to_resume_entries: true,
            },
            &mut store,
            now,
        )
        .unwrap();
        orch.engage_kill_switch("manual test halt", &mut store, now)
            .unwrap();

        let inst = load_eurusd();
        let spec = LiveSymbolSpec {
            symbol: "EURUSD".to_owned(),
            tick_size: dec!(0.00001),
            tick_value: dec!(1.00),
            contract_size: dec!(100000),
            volume_min: dec!(0.01),
            volume_max: dec!(100.00),
            volume_step: dec!(0.01),
            stops_level_points: 20,
            digits: 5,
            bid: dec!(1.08500),
            ask: dec!(1.08504),
            updated_at_utc: now,
        };
        let bars = vec![UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::M15,
            now,
            dec!(1.0850),
            dec!(1.0860),
            dec!(1.0840),
            dec!(1.0850),
            100,
            4,
        )];
        let cal = NewsCalendarStatus::Fresh {
            events: vec![],
            updated_at_utc: now,
        };

        let mut enter = ForceEnterStrategy;
        let out_enter = orch
            .on_closed_bar(
                &mk_input(now, &inst, &spec, &bars, &cal),
                &mut enter,
                &mut store,
            )
            .unwrap();
        assert_eq!(out_enter.order_action, EngineOrderAction::None);
        assert!(out_enter.notes.iter().any(|n| n.contains("kill switch")));

        let mut exit = ForceExitStrategy;
        let out_exit = orch
            .on_closed_bar(
                &mk_input(now, &inst, &spec, &bars, &cal),
                &mut exit,
                &mut store,
            )
            .unwrap();
        assert!(matches!(
            out_exit.order_action,
            EngineOrderAction::ClosePosition { .. }
        ));
    }

    struct FailingSaveStore {
        inner: InMemoryStateStore,
        fail_saves: bool,
    }
    impl StateStore for FailingSaveStore {
        fn load_compliance_state(
            &self,
            account_id: &str,
        ) -> Result<Option<AccountComplianceState>, String> {
            self.inner.load_compliance_state(account_id)
        }
        fn save_compliance_state(&mut self, state: &AccountComplianceState) -> Result<(), String> {
            if self.fail_saves {
                return Err("SQLITE_BUSY simulated".to_owned());
            }
            self.inner.save_compliance_state(state)
        }
        fn append_audit(&mut self, event: AuditEvent) -> Result<(), String> {
            self.inner.append_audit(event)
        }
    }

    #[test]
    fn db_error_blocks_entries_but_never_emergency_or_normal_exits() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let mut store = FailingSaveStore {
            inner: InMemoryStateStore::new(),
            fail_saves: false,
        };
        let mut orch = AccountOrchestrator::bootstrap("fp1", load_fp(), &mut store, now).unwrap();
        orch.apply_reconciliation(
            &ReconciliationReport {
                managed_positions: vec![],
                manual_positions: vec![],
                unprotected_tickets: vec![],
                net_realized_deal_pnl: Decimal::ZERO,
                total_commission: Decimal::ZERO,
                total_swap: Decimal::ZERO,
                safe_to_resume_entries: true,
            },
            &mut store,
            now,
        )
        .unwrap();

        // Fail saves and move equity below daily flatten threshold ($25,000 * 2.6% = $650 loss).
        store.fail_saves = true;
        let timer_actions = orch
            .on_timer_tick(now, dec!(25000), dec!(24300), &[], &mut store)
            .unwrap();
        assert!(matches!(
            timer_actions.as_slice(),
            [EngineOrderAction::EmergencyFlattenAll { .. }]
        ));
        assert!(orch.compliance_dirty);

        let inst = load_eurusd();
        let spec = LiveSymbolSpec {
            symbol: "EURUSD".to_owned(),
            tick_size: dec!(0.00001),
            tick_value: dec!(1.00),
            contract_size: dec!(100000),
            volume_min: dec!(0.01),
            volume_max: dec!(100.00),
            volume_step: dec!(0.01),
            stops_level_points: 20,
            digits: 5,
            bid: dec!(1.08500),
            ask: dec!(1.08504),
            updated_at_utc: now,
        };
        let bars = vec![UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::M15,
            now,
            dec!(1.0850),
            dec!(1.0860),
            dec!(1.0840),
            dec!(1.0850),
            100,
            4,
        )];
        let cal = NewsCalendarStatus::Fresh {
            events: vec![],
            updated_at_utc: now,
        };
        let mut inp = mk_input(now, &inst, &spec, &bars, &cal);
        inp.current_equity = dec!(25050);

        // Normal entry must be blocked fail-closed while save fails.
        let mut enter = ForceEnterStrategy;
        let out_enter = orch.on_closed_bar(&inp, &mut enter, &mut store).unwrap();
        assert_eq!(out_enter.order_action, EngineOrderAction::None);
        assert!(out_enter
            .notes
            .iter()
            .any(|n| n.contains("persistence error")));

        // Normal exit must still fire.
        let mut exit = ForceExitStrategy;
        let out_exit = orch.on_closed_bar(&inp, &mut exit, &mut store).unwrap();
        assert!(matches!(
            out_exit.order_action,
            EngineOrderAction::ClosePosition { .. }
        ));

        // Once DB recovers, dirty flag retries save and clears.
        store.fail_saves = false;
        let _ = orch.on_closed_bar(&inp, &mut exit, &mut store).unwrap();
        assert!(!orch.compliance_dirty);
    }

    #[test]
    fn on_fill_rolls_back_state_when_persistence_fails() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
        let mut store = FailingSaveStore {
            inner: InMemoryStateStore::new(),
            fail_saves: false,
        };
        let mut orch = AccountOrchestrator::bootstrap("fp1", load_fp(), &mut store, now).unwrap();
        let before = orch.compliance_state.clone();
        store.fail_saves = true;
        let fill = PortBrokerFill {
            fill_id: "d1".to_owned(),
            symbol: "EURUSD".to_owned(),
            tag: "s1".to_owned(),
            direction: Direction::Long,
            quantity: dec!(1.00),
            price: dec!(1.08500),
            gross_pnl_usd: dec!(100.00),
            commission_usd: dec!(-5.00),
            fees_usd: dec!(0.00),
            hold_duration_secs: 60,
            closed_at_utc: now,
        };
        assert!(orch.on_fill(&fill, &mut store).is_err());
        assert_eq!(orch.compliance_state, before);
        assert!(orch.compliance_dirty);
    }
}
