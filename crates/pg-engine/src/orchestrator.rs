//! Multi-account live execution orchestrator.
//!
//! Enforces three non-negotiable runtime invariants:
//! 1. **Reconcile first:** No bar evaluation or entry is permitted until live broker
//!    reconciliation succeeds cleanly with zero unprotected managed positions.
//! 2. **Change-only persistence:** Writes compliance state only when a field changed
//!    (avoiding unconditional 1 Hz DB write amplification).
//! 3. **Fail-closed entries, open exits:** Kill switch, DB error, stale ticks, or wide
//!    spread block NEW entries — never exits or favorable SL ratchets.

use chrono::{DateTime, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceDecision, ComplianceError,
    NewsCalendarStatus,
};
use pg_core::{
    magic_number, Direction, InstrumentConfig, LiveSymbolSpec, OpenPosition, PropFirmProfile,
    SignalTicket,
};
use pg_data::UtcBar;
use pg_mt5_bridge::{validate_favorable_sltp_ratchet, BridgeError, ReconciliationReport};
use pg_risk::{RiskError, RiskGuard, RiskGuardContext, RiskGuardOutcome};
use pg_strategy::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyExitReason,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::persistence::{AuditEvent, StateStore};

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

        // Change-only atomic persistence.
        let state_persisted = self.compliance_state != prev_state;
        if state_persisted {
            store
                .save_compliance_state(&self.compliance_state)
                .map_err(EngineError::Persistence)?;
        }

        // Priority 1: Emergency flatten overrides everything.
        if compliance.should_emergency_flatten {
            return Ok(BarStepOutcome {
                order_action: EngineOrderAction::EmergencyFlattenAll {
                    reason: "compliance emergency flatten threshold reached".to_owned(),
                },
                notes: compliance.block_reasons.clone(),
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
                let (direction, current_sl) = match input.managed_position {
                    Some(pos) => (pos.direction, pos.stop_loss),
                    None => (Direction::Long, Decimal::ZERO),
                };
                validate_favorable_sltp_ratchet(direction, current_sl, new_stop_loss)?;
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
}
