//! Core event-driven backtest engine executing the exact same `pg-strategy`,
//! `pg-compliance`, and `pg-risk` crates used in live execution.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceError, NewsCalendarStatus, NewsEvent,
};
use pg_core::{decimal::round_money, Direction, InstrumentConfig, LiveSymbolSpec, PropFirmProfile};
use pg_data::{validate_bars, UtcBar};
use pg_risk::{RiskError, RiskGuard, RiskGuardContext, RiskGuardOutcome};
use pg_strategy::{PositionSyncState, Strategy, StrategyContext, StrategyDecision};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cost::CostModel;
use crate::metrics::{compute_metrics, BacktestMetrics, TradeRecord};

/// Errors returned by [`run_single_symbol_backtest`].
#[derive(Debug, Error)]
pub enum BacktestError {
    /// Bar dataset failed structural integrity validation.
    #[error("invalid bar dataset for backtest: {reason}")]
    InvalidData {
        /// Explanation.
        reason: String,
    },
    /// Compliance evaluation error.
    #[error(transparent)]
    Compliance(#[from] ComplianceError),
    /// Risk/sizing evaluation error.
    #[error(transparent)]
    Risk(#[from] RiskError),
    /// Missing quote->USD conversion rate for non-USD-quoted pair.
    #[error("missing quote-to-USD FX rate for {currency:?} at {at_utc}")]
    MissingFxRate {
        /// Quote currency missing conversion rate.
        currency: pg_core::Currency,
        /// Evaluation timestamp in UTC.
        at_utc: DateTime<Utc>,
    },
}

/// Entry fill timing mode for FX/metals simulations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryFillMode {
    /// Fill market entries at the signal bar's close (legacy default).
    #[default]
    SignalBarClose,
    /// Fill market entries at the next bar's open (eliminates same-bar close fill bias).
    NextBarOpen,
}

/// Execution options shared by single-symbol and multi-symbol backtests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacktestOptions {
    /// Enforce compliance entry halts and emergency flattens (`true` for real/gate runs).
    /// Setting `false` enables research-only raw-expectancy inspection across all years.
    pub enforce_compliance_halt: bool,
    /// Hard lot cap per trade.
    pub max_lot_cap: Decimal,
    /// Maximum allowed spread in pips before `RiskGuard` rejects entry.
    pub max_allowed_spread_pips: Decimal,
    /// Entry fill timing (`signal_bar_close` vs `next_bar_open`).
    #[serde(default)]
    pub entry_fill_mode: EntryFillMode,
    /// Optional historical news events; when `None` on a news-gated profile, results
    /// are explicitly labeled `news_unfiltered = true`.
    #[serde(default)]
    pub historical_news: Option<Vec<NewsEvent>>,
    /// Optional earliest UTC timestamp at which new entries may be submitted.
    /// Earlier bars warm up strategy indicators without taking trades.
    #[serde(default)]
    pub min_entry_time_utc: Option<DateTime<Utc>>,
}

impl Default for BacktestOptions {
    fn default() -> Self {
        Self {
            enforce_compliance_halt: true,
            max_lot_cap: dec!(10.00),
            max_allowed_spread_pips: dec!(10),
            entry_fill_mode: EntryFillMode::SignalBarClose,
            historical_news: None,
            min_entry_time_utc: None,
        }
    }
}

/// Diagnostic counters explaining why a backtest produced its trade count and equity curve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacktestDiagnostics {
    /// Total LTF bars processed.
    pub ltf_bars: usize,
    /// Total HTF bars supplied.
    pub htf_bars: usize,
    /// First LTF bar UTC timestamp.
    pub first_bar_utc: DateTime<Utc>,
    /// Last LTF bar UTC timestamp.
    pub last_bar_utc: DateTime<Utc>,
    /// Total entry signals emitted by the strategy while flat.
    pub signals_generated: usize,
    /// Entry signals approved by `RiskGuard`.
    pub signals_approved: usize,
    /// Entry signals rejected by `RiskGuard` (compliance, spread, sizing, etc.).
    pub signals_rejected: usize,
    /// Emergency flattens triggered by compliance.
    pub emergency_flattens: usize,
    /// Timestamp of first closed trade, if any.
    pub first_trade_utc: Option<DateTime<Utc>>,
    /// Timestamp of last closed trade, if any.
    pub last_trade_utc: Option<DateTime<Utc>>,
    /// Average R-multiple across winning trades.
    pub avg_win_r: Decimal,
    /// Average R-multiple across losing trades.
    pub avg_loss_r: Decimal,
    /// Count of closed trades by exit reason.
    pub exit_reasons: BTreeMap<String, usize>,
    /// Count of rejected entries by reason.
    pub rejection_reasons: BTreeMap<String, usize>,
    /// `true` when the firm profile enables news blackouts but no historical news calendar
    /// was provided (results are explicitly news-unfiltered).
    #[serde(default)]
    pub news_unfiltered: bool,
}

/// Complete output of a single-symbol simulation run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacktestResult {
    /// Closed trade ledger (includes forced end-of-test close if a position remained open).
    pub trades: Vec<TradeRecord>,
    /// Aggregated exact `Decimal` metrics.
    pub metrics: BacktestMetrics,
    /// Ending account equity after all costs & forced closes.
    pub ending_equity: Decimal,
    /// Run diagnostics (bar span, signal funnel, exit breakdown).
    pub diagnostics: BacktestDiagnostics,
    /// `true` when compliance halts were bypassed for research-only raw expectancy inspection.
    #[serde(default)]
    pub research_only: bool,
}

#[derive(Debug, Clone)]
struct ActiveSimPosition {
    symbol: String,
    strategy_id: String,
    direction: Direction,
    lot_size: Decimal,
    loss_per_lot_usd_unit: Decimal,
    initial_risk_usd: Decimal,
    entry_price: Decimal,
    stop_loss: Decimal,
    take_profit: Option<Decimal>,
    opened_at_utc: DateTime<Utc>,
    commission_usd: Decimal,
    accrued_swap_usd: Decimal,
    last_rollover_date: chrono::NaiveDate,
}

/// Runs a deterministic, zero-lookahead single-symbol backtest using the exact
/// production `Strategy`, `pg-compliance`, and `pg-risk` logic.
///
/// Note: Currently assumes USD-quoted tick value (`contract_size * tick_size`);
/// pass live/historical quote->USD rates when extending to crosses and JPY pairs.
/// Runs a deterministic, zero-lookahead single-symbol backtest using default options.
pub fn run_single_symbol_backtest(
    account_id: &str,
    profile: &PropFirmProfile,
    instrument: &InstrumentConfig,
    ltf_bars: &[UtcBar],
    htf_bars: &[UtcBar],
    cost_model: &CostModel,
    strategy: &mut dyn Strategy,
) -> Result<BacktestResult, BacktestError> {
    run_single_symbol_backtest_with_options(
        account_id,
        profile,
        instrument,
        ltf_bars,
        htf_bars,
        cost_model,
        &BacktestOptions::default(),
        strategy,
    )
}

/// Runs a deterministic, zero-lookahead single-symbol backtest with explicit [`BacktestOptions`].
#[allow(clippy::too_many_arguments)]
pub fn run_single_symbol_backtest_with_options(
    account_id: &str,
    profile: &PropFirmProfile,
    instrument: &InstrumentConfig,
    ltf_bars: &[UtcBar],
    htf_bars: &[UtcBar],
    cost_model: &CostModel,
    options: &BacktestOptions,
    strategy: &mut dyn Strategy,
) -> Result<BacktestResult, BacktestError> {
    let report = validate_bars(ltf_bars);
    if !report.is_valid {
        return Err(BacktestError::InvalidData {
            reason: format!(
                "{} critical issue(s) in LTF dataset",
                report.critical_issues.len()
            ),
        });
    }

    let first_time = ltf_bars[0].open_time_utc;
    let last_bar_time = ltf_bars[ltf_bars.len() - 1].open_time_utc;
    let mut comp_state = AccountComplianceState::new(account_id, profile, first_time)?;
    let mut balance = profile.initial_balance;
    let mut max_trailing_dd_pct = Decimal::ZERO;
    let mut active: Option<ActiveSimPosition> = None;
    let mut pending_entry: Option<(pg_strategy::StrategyEntryIntent, DateTime<Utc>)> = None;
    let news_unfiltered = profile.news_blackout_enabled && options.historical_news.is_none();
    let mut trades: Vec<TradeRecord> = Vec::new();
    let mut trades_today = 0u32;
    let mut last_trade_date = comp_state.last_trade_date;
    let mut closed_htf_end: usize = 0;
    let mut signals_generated = 0usize;
    let mut signals_approved = 0usize;
    let mut signals_rejected = 0usize;
    let mut emergency_flattens = 0usize;
    let mut rejection_reasons: BTreeMap<String, usize> = BTreeMap::new();

    if instrument.quote_currency != pg_core::Currency::USD {
        return Err(BacktestError::MissingFxRate {
            currency: instrument.quote_currency,
            at_utc: ltf_bars
                .first()
                .map(|b| b.close_time_utc())
                .unwrap_or_else(Utc::now),
        });
    }

    for idx in 0..ltf_bars.len() {
        let bar = &ltf_bars[idx];
        let now_utc = bar.close_time_utc();
        let rollover_date = CostModel::fx_rollover_date_ny(now_utc);
        let spread = cost_model.spread_price(instrument, bar.spread_points, bar.session);
        let slippage = cost_model.slippage_price(instrument);

        // 0. Execute any queued next-bar-open entry before intrabar SL/TP checks on this bar.
        if let Some((intent, _queued_at)) = pending_entry.take() {
            if active.is_none() {
                let entry_fill = match intent.direction {
                    Direction::Long => bar.open + spread + slippage,
                    Direction::Short => bar.open - slippage,
                };
                let sl_valid = match intent.direction {
                    Direction::Long => {
                        intent.stop_loss > Decimal::ZERO && intent.stop_loss < entry_fill
                    }
                    Direction::Short => intent.stop_loss > entry_fill,
                };
                if sl_valid {
                    let tick_value =
                        (instrument.contract_size * instrument.tick_size).max(dec!(0.01));
                    let live_spec = LiveSymbolSpec {
                        symbol: instrument.symbol.clone(),
                        tick_size: instrument.tick_size,
                        tick_value,
                        contract_size: instrument.contract_size,
                        volume_min: instrument.volume_min,
                        volume_max: instrument.volume_max,
                        volume_step: instrument.volume_step,
                        stops_level_points: 10,
                        digits: instrument.digits,
                        bid: bar.open,
                        ask: bar.open + spread,
                        updated_at_utc: bar.open_time_utc,
                    };
                    let open_cal = match &options.historical_news {
                        Some(ev) => NewsCalendarStatus::Fresh {
                            events: ev.clone(),
                            updated_at_utc: bar.open_time_utc,
                        },
                        None => NewsCalendarStatus::Fresh {
                            events: Vec::new(),
                            updated_at_utc: bar.open_time_utc,
                        },
                    };
                    let open_dec = evaluate_compliance(
                        profile,
                        &mut comp_state,
                        balance,
                        balance,
                        bar.open_time_utc,
                        Some((instrument.base_currency, instrument.quote_currency)),
                        &open_cal,
                    )?;
                    let risk_out = RiskGuard::evaluate_entry(&RiskGuardContext {
                        account_id,
                        strategy_id: strategy.id(),
                        profile,
                        compliance: &open_dec,
                        instrument,
                        live_spec: &live_spec,
                        open_positions: &[],
                        trades_today_for_symbol: trades_today,
                        effective_equity: balance,
                        direction: intent.direction,
                        entry_price: entry_fill,
                        stop_loss: intent.stop_loss,
                        take_profit: intent.take_profit,
                        max_tick_age_seconds: 60,
                        max_allowed_spread_price: instrument.pip_size
                            * options.max_allowed_spread_pips,
                        max_lot_cap: options.max_lot_cap,
                        now_utc: bar.open_time_utc,
                    })?;
                    match risk_out {
                        RiskGuardOutcome::Approved { ticket, .. } => {
                            signals_approved += 1;
                            let comm = cost_model
                                .commission_round_trip_usd(instrument, ticket.final_lot_size);
                            trades_today += 1;
                            active = Some(ActiveSimPosition {
                                symbol: ticket.symbol,
                                strategy_id: ticket.strategy_id,
                                direction: ticket.direction,
                                lot_size: ticket.final_lot_size,
                                loss_per_lot_usd_unit: instrument.contract_size,
                                initial_risk_usd: ticket.actual_risk_usd,
                                entry_price: entry_fill,
                                stop_loss: ticket.stop_loss,
                                take_profit: ticket.take_profit,
                                opened_at_utc: bar.open_time_utc,
                                commission_usd: comm,
                                accrued_swap_usd: Decimal::ZERO,
                                last_rollover_date: rollover_date,
                            });
                        }
                        RiskGuardOutcome::Rejected { reasons, .. } => {
                            signals_rejected += 1;
                            for r in reasons {
                                *rejection_reasons.entry(format!("{r:?}")).or_insert(0) += 1;
                            }
                        }
                    }
                } else {
                    signals_rejected += 1;
                    *rejection_reasons
                        .entry("next_bar_open_invalid_sl_side".to_owned())
                        .or_insert(0) += 1;
                }
            }
        }

        // 1. Accrue overnight swap (incl. 3x Wednesday) on 17:00 America/New_York rollover boundary.
        if let Some(pos) = active.as_mut() {
            if rollover_date > pos.last_rollover_date {
                let swap = cost_model.overnight_swap_for_session_usd(
                    instrument,
                    pos.direction,
                    pos.lot_size,
                    rollover_date,
                );
                pos.accrued_swap_usd += swap;
                pos.last_rollover_date = rollover_date;
            }
        }

        // 2. Worst-case intra-bar SL/TP checks (SL checked BEFORE TP; Short triggers & exits on Ask = Bid + spread).
        let mut exit_fill: Option<(Decimal, &'static str)> = None;
        if let Some(pos) = active.as_ref() {
            match pos.direction {
                Direction::Long => {
                    if bar.low <= pos.stop_loss {
                        let base_fill = bar.open.min(pos.stop_loss);
                        exit_fill = Some((base_fill - slippage, "stop_loss"));
                    } else if let Some(tp) = pos.take_profit {
                        if bar.high >= tp {
                            exit_fill = Some((tp - slippage, "take_profit"));
                        }
                    }
                }
                Direction::Short => {
                    let ask_open = bar.open + spread;
                    let ask_high = bar.high + spread;
                    let ask_low = bar.low + spread;
                    if ask_high >= pos.stop_loss {
                        let base_fill = ask_open.max(pos.stop_loss);
                        exit_fill = Some((base_fill + slippage, "stop_loss"));
                    } else if let Some(tp) = pos.take_profit {
                        if ask_low <= tp {
                            exit_fill = Some((tp + slippage, "take_profit"));
                        }
                    }
                }
            }
        }

        if let Some((fill_price, reason)) = exit_fill {
            if let Some(pos) = active.take() {
                let trade = close_position_record(pos, fill_price, now_utc, reason);
                balance += trade.net_pnl_usd;
                trades.push(trade);
                strategy.sync_from_position(None);
            }
        }

        // 3. Mark worst-case intrabar floating equity for conservative limit/DD evaluation.
        let worst_floating = active
            .as_ref()
            .map(|p| {
                let worst_mark = match p.direction {
                    Direction::Long => bar.low,
                    Direction::Short => bar.high + spread,
                };
                mark_to_market(p, worst_mark)
            })
            .unwrap_or(Decimal::ZERO);
        let worst_equity = balance + worst_floating;
        let close_floating = active
            .as_ref()
            .map(|p| {
                let close_mark = match p.direction {
                    Direction::Long => bar.close,
                    Direction::Short => bar.close + spread,
                };
                mark_to_market(p, close_mark)
            })
            .unwrap_or(Decimal::ZERO);
        let equity = balance + close_floating;
        let calendar = match &options.historical_news {
            Some(ev) => NewsCalendarStatus::Fresh {
                events: ev.clone(),
                updated_at_utc: now_utc,
            },
            None => NewsCalendarStatus::Fresh {
                events: Vec::new(),
                updated_at_utc: now_utc,
            },
        };
        let decision = evaluate_compliance(
            profile,
            &mut comp_state,
            balance,
            worst_equity,
            now_utc,
            Some((instrument.base_currency, instrument.quote_currency)),
            &calendar,
        )?;
        if comp_state.last_trade_date != last_trade_date {
            trades_today = 0;
            last_trade_date = comp_state.last_trade_date;
        }
        if decision.overall_dd_used_pct > max_trailing_dd_pct {
            max_trailing_dd_pct = decision.overall_dd_used_pct;
        }

        // Emergency flatten on compliance breach / flatten threshold.
        if options.enforce_compliance_halt && decision.should_emergency_flatten {
            if let Some(pos) = active.take() {
                emergency_flattens += 1;
                let fill = match pos.direction {
                    Direction::Long => bar.close - slippage,
                    Direction::Short => bar.close + spread + slippage,
                };
                let trade = close_position_record(pos, fill, now_utc, "emergency_flatten");
                balance += trade.net_pnl_usd;
                trades.push(trade);
                strategy.sync_from_position(None);
            }
            continue;
        }

        // 4. Advance closed-HTF cursor strictly to fully closed bars (zero lookahead, O(1) amortized).
        while closed_htf_end < htf_bars.len() && htf_bars[closed_htf_end].is_closed_at(now_utc) {
            closed_htf_end += 1;
        }
        let visible_htf = &htf_bars[..closed_htf_end];
        let visible_ltf = &ltf_bars[..=idx];

        let sync_pos = active.as_ref().map(|p| PositionSyncState {
            symbol: p.symbol.clone(),
            direction: p.direction,
            entry_price: p.entry_price,
            stop_loss: p.stop_loss,
            take_profit: p.take_profit,
            opened_at_utc: p.opened_at_utc,
        });

        let strat_decision = strategy.on_closed_bar(&StrategyContext {
            now_utc,
            instrument,
            ltf_bars: visible_ltf,
            htf_bars: visible_htf,
            open_position: sync_pos.as_ref(),
        });

        match strat_decision {
            StrategyDecision::Hold => {}
            StrategyDecision::Exit(_reason) => {
                if let Some(pos) = active.take() {
                    let fill = match pos.direction {
                        Direction::Long => bar.close - slippage,
                        Direction::Short => bar.close + spread + slippage,
                    };
                    let trade = close_position_record(pos, fill, now_utc, "eod_flat");
                    balance += trade.net_pnl_usd;
                    trades.push(trade);
                    strategy.sync_from_position(None);
                }
            }
            StrategyDecision::TrailStopLoss { new_stop_loss } => {
                if let Some(pos) = active.as_mut() {
                    let favorable = match pos.direction {
                        Direction::Long => new_stop_loss > pos.stop_loss,
                        Direction::Short => new_stop_loss < pos.stop_loss,
                    };
                    if favorable {
                        pos.stop_loss = new_stop_loss;
                    }
                }
            }
            StrategyDecision::Enter(intent) => {
                if active.is_some() || pending_entry.is_some() {
                    continue;
                }
                if let Some(min_t) = options.min_entry_time_utc {
                    if now_utc < min_t {
                        continue;
                    }
                }
                signals_generated += 1;
                if options.entry_fill_mode == EntryFillMode::NextBarOpen {
                    pending_entry = Some((intent, now_utc));
                    continue;
                }
                // USD-quoted pairs (EURUSD/GBPUSD/AUDUSD/XAUUSD): exact tick value.
                // Crosses & JPY/CAD/CHF/NZD-quoted pairs will supply quote->USD conversion in multi-pair mode.
                let tick_value = (instrument.contract_size * instrument.tick_size).max(dec!(0.01));
                let live_spec = LiveSymbolSpec {
                    symbol: instrument.symbol.clone(),
                    tick_size: instrument.tick_size,
                    tick_value,
                    contract_size: instrument.contract_size,
                    volume_min: instrument.volume_min,
                    volume_max: instrument.volume_max,
                    volume_step: instrument.volume_step,
                    stops_level_points: 10,
                    digits: instrument.digits,
                    bid: bar.close,
                    ask: bar.close + spread,
                    updated_at_utc: now_utc,
                };
                let entry_fill = match intent.direction {
                    Direction::Long => bar.close + spread + slippage,
                    Direction::Short => bar.close - slippage,
                };

                let risk_out = RiskGuard::evaluate_entry(&RiskGuardContext {
                    account_id,
                    strategy_id: strategy.id(),
                    profile,
                    compliance: &decision,
                    instrument,
                    live_spec: &live_spec,
                    open_positions: &[],
                    trades_today_for_symbol: trades_today,
                    effective_equity: equity,
                    direction: intent.direction,
                    entry_price: entry_fill,
                    stop_loss: intent.stop_loss,
                    take_profit: intent.take_profit,
                    max_tick_age_seconds: 60,
                    max_allowed_spread_price: instrument.pip_size * options.max_allowed_spread_pips,
                    max_lot_cap: options.max_lot_cap,
                    now_utc,
                })?;

                match risk_out {
                    RiskGuardOutcome::Approved { ticket, .. } => {
                        signals_approved += 1;
                        let comm =
                            cost_model.commission_round_trip_usd(instrument, ticket.final_lot_size);
                        let pos = ActiveSimPosition {
                            symbol: ticket.symbol,
                            strategy_id: ticket.strategy_id,
                            direction: ticket.direction,
                            lot_size: ticket.final_lot_size,
                            loss_per_lot_usd_unit: instrument.contract_size,
                            initial_risk_usd: ticket.actual_risk_usd,
                            entry_price: entry_fill,
                            stop_loss: ticket.stop_loss,
                            take_profit: ticket.take_profit,
                            opened_at_utc: now_utc,
                            commission_usd: comm,
                            accrued_swap_usd: Decimal::ZERO,
                            last_rollover_date: rollover_date,
                        };
                        trades_today += 1;
                        active = Some(pos);
                    }
                    RiskGuardOutcome::Rejected { reasons, .. } => {
                        signals_rejected += 1;
                        for r in reasons {
                            *rejection_reasons.entry(format!("{r:?}")).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }

    // Mandatory end-of-backtest force-close so open trades are NEVER dropped.
    if let (Some(pos), Some(last_bar)) = (active.take(), ltf_bars.last()) {
        let spread = cost_model.spread_price(instrument, last_bar.spread_points, last_bar.session);
        let slippage = cost_model.slippage_price(instrument);
        let fill = match pos.direction {
            Direction::Long => last_bar.close - slippage,
            Direction::Short => last_bar.close + spread + slippage,
        };
        let trade =
            close_position_record(pos, fill, last_bar.close_time_utc(), "forced_eod_backtest");
        balance += trade.net_pnl_usd;
        trades.push(trade);
    }

    let metrics = compute_metrics(&trades, max_trailing_dd_pct);
    let mut exit_reasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut win_r_sum = Decimal::ZERO;
    let mut win_r_cnt = 0usize;
    let mut loss_r_sum = Decimal::ZERO;
    let mut loss_r_cnt = 0usize;
    for t in &trades {
        *exit_reasons.entry(t.exit_reason.clone()).or_insert(0) += 1;
        if t.net_pnl_usd > Decimal::ZERO {
            win_r_sum += t.r_multiple;
            win_r_cnt += 1;
        } else {
            loss_r_sum += t.r_multiple;
            loss_r_cnt += 1;
        }
    }
    let avg_win_r = if win_r_cnt > 0 {
        (win_r_sum / Decimal::from(win_r_cnt)).round_dp(4)
    } else {
        Decimal::ZERO
    };
    let avg_loss_r = if loss_r_cnt > 0 {
        (loss_r_sum / Decimal::from(loss_r_cnt)).round_dp(4)
    } else {
        Decimal::ZERO
    };

    let diagnostics = BacktestDiagnostics {
        ltf_bars: ltf_bars.len(),
        htf_bars: htf_bars.len(),
        first_bar_utc: first_time,
        last_bar_utc: last_bar_time,
        signals_generated,
        signals_approved,
        signals_rejected,
        emergency_flattens,
        first_trade_utc: trades.first().map(|t| t.entry_time_utc),
        last_trade_utc: trades.last().map(|t| t.exit_time_utc),
        avg_win_r,
        avg_loss_r,
        exit_reasons,
        rejection_reasons,
        news_unfiltered,
    };

    Ok(BacktestResult {
        trades,
        metrics,
        ending_equity: round_money(balance),
        diagnostics,
        research_only: !options.enforce_compliance_halt,
    })
}

fn mark_to_market(pos: &ActiveSimPosition, price: Decimal) -> Decimal {
    let diff = match pos.direction {
        Direction::Long => price - pos.entry_price,
        Direction::Short => pos.entry_price - price,
    };
    diff * pos.lot_size * pos.loss_per_lot_usd_unit
}

fn close_position_record(
    pos: ActiveSimPosition,
    exit_price: Decimal,
    exit_time_utc: DateTime<Utc>,
    reason: &'static str,
) -> TradeRecord {
    let gross_pnl_usd = round_money(mark_to_market(&pos, exit_price));
    let commission_usd = round_money(pos.commission_usd);
    let swap_usd = round_money(pos.accrued_swap_usd);
    let net_pnl_usd = round_money(gross_pnl_usd + commission_usd + swap_usd);
    let r_multiple = if pos.initial_risk_usd > Decimal::ZERO {
        (net_pnl_usd / pos.initial_risk_usd).round_dp(4)
    } else {
        Decimal::ZERO
    };

    TradeRecord {
        symbol: pos.symbol,
        strategy_id: pos.strategy_id,
        direction: pos.direction,
        lot_size: pos.lot_size,
        entry_time_utc: pos.opened_at_utc,
        exit_time_utc,
        entry_price: pos.entry_price,
        exit_price,
        gross_pnl_usd,
        commission_usd,
        swap_usd,
        net_pnl_usd,
        initial_risk_usd: pos.initial_risk_usd,
        r_multiple,
        exit_reason: reason.to_owned(),
    }
}
