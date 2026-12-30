//! Event-driven CME futures backtest engine driving every closed bar and `17:00 ET`
//! EOD rollover strictly through the production `pg-compliance` and `pg-risk` crates.
//!
//! Enforces:
//! - EOD trailing MLL (updated strictly at session close, never intraday)
//! - Soft DLL pause (flattens & pauses entries until `18:00 ET` without marking `Breached`
//!   unless overall MLL is breached)
//! - LucidScale dynamic DLL
//! - Profit-gated scaling tiers (`20 / 30 / 40` micro equivalents)
//! - Mandatory `16:40 ET` forced flat window (`SessionFlatWindow`)
//! - Roll-boundary forced flat at the pre-roll close (zero overnight roll-gap contamination)
//! - Account-lifetime `<= 5s` microscalp profit share tracking

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceStatus, NewsCalendarStatus,
};
use pg_core::decimal::round_money;
use pg_core::{
    cme_trading_date, Direction, FuturesInstrumentConfig, LiveSymbolSpec, PropFirmProfile,
};
use pg_data::{validate_futures_bars, FuturesBarSeries, UtcBar};
use pg_risk::{FuturesRiskGuardContext, FuturesRiskGuardOutcome, RiskGuard};
use pg_strategy::{FuturesStrategy, FuturesStrategyContext, PositionSyncState, StrategyDecision};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::engine::{BacktestDiagnostics, BacktestError, EntryFillMode};
use crate::futures_cost::FuturesCostModel;
use crate::metrics::{compute_metrics, BacktestMetrics, TradeRecord};

/// Execution options for [`run_futures_backtest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesBacktestOptions {
    /// Hard maximum contracts cap per entry (further narrowed by scaling tiers).
    pub max_contracts_cap: u32,
    /// Maximum allowed spread in ticks before `RiskGuard` rejects entry.
    pub max_allowed_spread_ticks: u32,
    /// Minimum broker stop distance in ticks.
    pub stops_level_ticks: u32,
    /// Optional earliest UTC timestamp at which new entries may be submitted.
    /// Earlier bars warm up strategy indicators without taking trades.
    #[serde(default)]
    pub min_entry_time_utc: Option<DateTime<Utc>>,
    /// Entry fill timing (`signal_bar_close` legacy default vs `next_bar_open`).
    #[serde(default)]
    pub entry_fill_mode: EntryFillMode,
}

impl Default for FuturesBacktestOptions {
    fn default() -> Self {
        Self {
            max_contracts_cap: 40,
            max_allowed_spread_ticks: 6,
            stops_level_ticks: 2,
            min_entry_time_utc: None,
            entry_fill_mode: EntryFillMode::SignalBarClose,
        }
    }
}

/// Complete output of a single-instrument CME futures simulation run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesBacktestResult {
    /// Closed trade ledger (includes forced flat/roll/end-of-test exits; zero dropped trades).
    pub trades: Vec<TradeRecord>,
    /// Aggregated exact `Decimal` metrics (`total_swap_usd == 0.00`).
    pub metrics: BacktestMetrics,
    /// Ending account equity after all fees and forced closes.
    pub ending_equity: Decimal,
    /// Final closed end-of-day balance high-water mark used by EOD trailing MLL.
    pub final_eod_balance_hwm: Decimal,
    /// Final trailing/locked MLL floor in USD.
    pub final_trailing_floor_usd: Decimal,
    /// Number of distinct sessions where soft DLL paused trading without breaching MLL.
    pub soft_dll_pauses: usize,
    /// Number of `17:00 ET` EOD close transitions processed.
    pub eod_closes_processed: usize,
    /// Number of positions forcibly flattened on `16:40 ET` mandatory flat window.
    pub forced_flat_window_exits: usize,
    /// Number of positions forcibly flattened on underlying contract roll boundaries.
    pub roll_forced_flattens: usize,
    /// Number of entries rejected by profit-gated scaling tier caps.
    pub scaling_tier_rejections: usize,
    /// Peak simultaneous micro-equivalents opened during the run.
    pub peak_micro_equivalents_open: u32,
    /// Active scaling tier cap in micro-equivalents at end of run (`None` if uncapped).
    pub active_scaling_cap_micros: Option<u32>,
    /// Account-lifetime profit share from winning trades held `<= max_hold_seconds`.
    pub microscalp_profit_share_pct: Decimal,
    /// Whether the sticky anti-microscalping halt latch tripped.
    pub microscalp_halt_latched: bool,
    /// Whether an Eval account reached its `profit_target_usd`.
    pub eval_passed: bool,
    /// Whether overall MLL (or hard daily loss limit) was breached at any point.
    pub breached: bool,
    /// Run diagnostics (bar span, signal funnel, exit breakdown).
    pub diagnostics: BacktestDiagnostics,
}

#[derive(Debug, Clone)]
struct ActiveFuturesPosition {
    symbol: String,
    strategy_id: String,
    direction: Direction,
    contracts: u32,
    micro_eq: u32,
    initial_risk_usd: Decimal,
    entry_price: Decimal,
    stop_loss: Decimal,
    take_profit: Option<Decimal>,
    opened_at_utc: DateTime<Utc>,
    commission_usd: Decimal,
}

/// Runs a deterministic, zero-lookahead CME futures backtest against a continuous
/// [`FuturesBarSeries`] using exact production `FuturesStrategy`, `pg-compliance`,
/// and `pg-risk` logic.
#[allow(clippy::too_many_arguments)]
pub fn run_futures_backtest(
    account_id: &str,
    profile: &PropFirmProfile,
    instrument: &FuturesInstrumentConfig,
    series: &FuturesBarSeries,
    htf_bars: &[UtcBar],
    cost_model: &FuturesCostModel,
    options: &FuturesBacktestOptions,
    strategy: &mut dyn FuturesStrategy,
) -> Result<FuturesBacktestResult, BacktestError> {
    let report = validate_futures_bars(&series.bars);
    if !report.is_valid {
        return Err(BacktestError::InvalidData {
            reason: format!(
                "{} critical issue(s) in futures LTF dataset",
                report.critical_issues.len()
            ),
        });
    }
    if series.contract_symbols.len() != series.bars.len() {
        return Err(BacktestError::InvalidData {
            reason: format!(
                "contract_symbols length {} != bars length {}",
                series.contract_symbols.len(),
                series.bars.len()
            ),
        });
    }

    let first_time = series.bars[0].open_time_utc;
    let last_bar_time = series.bars[series.bars.len() - 1].open_time_utc;
    let mut comp_state = AccountComplianceState::new(account_id, profile, first_time)?;
    let mut balance = profile.initial_balance;
    let mut max_trailing_dd_pct = Decimal::ZERO;
    let mut active: Option<ActiveFuturesPosition> = None;
    let mut pending_entry: Option<pg_strategy::StrategyEntryIntent> = None;
    let mut trades: Vec<TradeRecord> = Vec::new();
    let mut trades_today = 0u32;
    let mut last_cme_date: NaiveDate = comp_state.last_trade_date;
    let mut closed_htf_end: usize = 0;

    let mut signals_generated = 0usize;
    let mut signals_approved = 0usize;
    let mut signals_rejected = 0usize;
    let mut emergency_flattens = 0usize;
    let mut soft_dll_pauses = 0usize;
    let mut eod_closes_processed = 0usize;
    let mut forced_flat_window_exits = 0usize;
    let mut roll_forced_flattens = 0usize;
    let mut scaling_tier_rejections = 0usize;
    let mut peak_micro_equivalents_open = 0u32;
    let mut last_scaling_cap_micros = if profile.scaling_tiers.is_empty() {
        None
    } else {
        pg_risk::resolve_scaling_cap_micros(Decimal::ZERO, &profile.scaling_tiers)
    };
    let mut breached = false;
    let mut prev_soft_dll_tripped = false;
    let mut rejection_reasons: BTreeMap<String, usize> = BTreeMap::new();

    for idx in 0..series.bars.len() {
        let bar = &series.bars[idx];
        let now_utc = bar.close_time_utc();
        let bar_cme_date = cme_trading_date(now_utc);
        let observed_spread = if bar.spread_points > 0 {
            u32::try_from(bar.spread_points).ok()
        } else {
            None
        };
        let spread = cost_model.spread_price(instrument, observed_spread);
        let slippage = cost_model.slippage_price(instrument);

        // 1. Contract roll boundary: force-flat strictly at the pre-roll bar close so
        //    zero overnight roll-gap PnL contaminates the trade ledger.
        if series.is_roll_boundary(idx) {
            pending_entry = None;
            if let Some(pos) = active.take() {
                roll_forced_flattens += 1;
                let (exit_ref_price, exit_time) = if idx > 0 {
                    let prev = &series.bars[idx - 1];
                    (prev.close, prev.close_time_utc())
                } else {
                    (bar.open, bar.open_time_utc)
                };
                let fill = match pos.direction {
                    Direction::Long => exit_ref_price - slippage,
                    Direction::Short => exit_ref_price + slippage,
                };
                let trade = close_futures_position(
                    pos,
                    instrument,
                    fill,
                    exit_time,
                    "roll_boundary_flat",
                    cost_model.swap_usd(),
                );
                let hold_secs = hold_duration_secs(trade.entry_time_utc, trade.exit_time_utc);
                comp_state.record_closed_trade(
                    profile,
                    hold_secs,
                    trade.net_pnl_usd,
                    trade.exit_time_utc,
                )?;
                balance = round_money(balance + trade.net_pnl_usd);
                trades.push(trade);
                strategy.sync_from_position(None);
            }
        }

        // 2. Session rollover / 17:00 ET EOD close: persist closed balance into EOD HWM
        //    strictly on the closing session date before rolling to the new CME date.
        if bar_cme_date > last_cme_date {
            pending_entry = None;
            if let Some(pos) = active.take() {
                forced_flat_window_exits += 1;
                let (exit_ref_price, exit_time) = if idx > 0 {
                    let prev = &series.bars[idx - 1];
                    (prev.close, prev.close_time_utc())
                } else {
                    (bar.open, bar.open_time_utc)
                };
                let fill = match pos.direction {
                    Direction::Long => exit_ref_price - slippage,
                    Direction::Short => exit_ref_price + slippage,
                };
                let trade = close_futures_position(
                    pos,
                    instrument,
                    fill,
                    exit_time,
                    "session_close_flat",
                    cost_model.swap_usd(),
                );
                let hold_secs = hold_duration_secs(trade.entry_time_utc, trade.exit_time_utc);
                comp_state.record_closed_trade(
                    profile,
                    hold_secs,
                    trade.net_pnl_usd,
                    trade.exit_time_utc,
                )?;
                balance = round_money(balance + trade.net_pnl_usd);
                trades.push(trade);
                strategy.sync_from_position(None);
            }

            comp_state.sync_eod_close(profile, balance, last_cme_date)?;
            eod_closes_processed += 1;
            last_cme_date = bar_cme_date;
            trades_today = 0;
            prev_soft_dll_tripped = false;
        }

        // 2b. Execute queued NextBarOpen entry at this bar's open before intrabar SL/TP.
        if options.entry_fill_mode == EntryFillMode::NextBarOpen {
            if let Some(intent) = pending_entry.take() {
                if active.is_none() {
                    let open_utc = bar.open_time_utc;
                    let calendar = NewsCalendarStatus::Fresh {
                        events: Vec::new(),
                        updated_at_utc: open_utc,
                    };
                    let open_decision = evaluate_compliance(
                        profile,
                        &mut comp_state,
                        balance,
                        balance,
                        open_utc,
                        None,
                        &calendar,
                    )?;
                    let entry_fill = match intent.direction {
                        Direction::Long => bar.open + spread + slippage,
                        Direction::Short => bar.open - slippage,
                    };
                    let sl_valid = match intent.direction {
                        Direction::Long => intent.stop_loss < entry_fill,
                        Direction::Short => intent.stop_loss > entry_fill,
                    };
                    if sl_valid && !open_decision.should_emergency_flatten {
                        let live_spec = LiveSymbolSpec {
                            symbol: instrument.symbol.clone(),
                            tick_size: instrument.tick_size,
                            tick_value: instrument.tick_value_usd,
                            contract_size: instrument.point_value_usd,
                            volume_min: instrument.volume_min,
                            volume_max: instrument.volume_max,
                            volume_step: instrument.volume_step,
                            stops_level_points: options.stops_level_ticks,
                            digits: instrument.digits,
                            bid: bar.open,
                            ask: bar.open + spread,
                            updated_at_utc: open_utc,
                        };
                        let risk_out =
                            RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
                                account_id,
                                strategy_id: strategy.id(),
                                profile,
                                compliance: &open_decision,
                                instrument,
                                live_spec: &live_spec,
                                open_positions: &[],
                                sibling_accounts: &[],
                                trades_today_for_symbol: trades_today,
                                closed_balance: balance,
                                effective_equity: balance,
                                direction: intent.direction,
                                entry_price: entry_fill,
                                stop_loss: intent.stop_loss,
                                take_profit: intent.take_profit,
                                max_tick_age_seconds: 60,
                                max_allowed_spread_price: instrument.tick_size
                                    * Decimal::from(options.max_allowed_spread_ticks),
                                max_contracts_cap: options.max_contracts_cap,
                                stops_level_ticks: options.stops_level_ticks,
                                now_utc: open_utc,
                            })?;
                        match risk_out {
                            FuturesRiskGuardOutcome::Approved {
                                ticket,
                                active_scaling_cap_micros,
                                ..
                            } => {
                                let contracts = ticket.contracts_u32().unwrap_or(0);
                                if contracts == 0 {
                                    signals_rejected += 1;
                                    *rejection_reasons
                                        .entry("zero_contracts".to_owned())
                                        .or_insert(0) += 1;
                                } else {
                                    signals_approved += 1;
                                    last_scaling_cap_micros = active_scaling_cap_micros;
                                    let micro_eq = contracts
                                        .saturating_mul(instrument.micro_equivalent_weight.max(1));
                                    if micro_eq > peak_micro_equivalents_open {
                                        peak_micro_equivalents_open = micro_eq;
                                    }
                                    let fees_usd =
                                        cost_model.round_trip_fees_usd(instrument, contracts);
                                    active = Some(ActiveFuturesPosition {
                                        symbol: ticket.symbol,
                                        strategy_id: ticket.strategy_id,
                                        direction: ticket.direction,
                                        contracts,
                                        micro_eq,
                                        initial_risk_usd: ticket.actual_risk_usd,
                                        entry_price: entry_fill,
                                        stop_loss: ticket.stop_loss,
                                        take_profit: ticket.take_profit,
                                        opened_at_utc: open_utc,
                                        commission_usd: fees_usd,
                                    });
                                    trades_today = trades_today.saturating_add(1);
                                }
                            }
                            FuturesRiskGuardOutcome::Rejected {
                                reasons,
                                active_scaling_cap_micros,
                                ..
                            } => {
                                signals_rejected += 1;
                                last_scaling_cap_micros = active_scaling_cap_micros;
                                let mut hit_scaling = false;
                                for r in reasons {
                                    if r.contains("scaling tier") {
                                        hit_scaling = true;
                                    }
                                    *rejection_reasons.entry(r).or_insert(0) += 1;
                                }
                                if hit_scaling {
                                    scaling_tier_rejections += 1;
                                }
                            }
                        }
                    } else {
                        signals_rejected += 1;
                        *rejection_reasons
                            .entry(if sl_valid {
                                "next_bar_open_blocked".to_owned()
                            } else {
                                "gap_invalidated_sl".to_owned()
                            })
                            .or_insert(0) += 1;
                    }
                }
            }
        }

        // 3. Worst-case intra-bar SL/TP checks (SL checked BEFORE TP; Short triggers & exits on Ask = Bid + spread).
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
                let trade = close_futures_position(
                    pos,
                    instrument,
                    fill_price,
                    now_utc,
                    reason,
                    cost_model.swap_usd(),
                );
                let hold_secs = hold_duration_secs(trade.entry_time_utc, trade.exit_time_utc);
                comp_state.record_closed_trade(
                    profile,
                    hold_secs,
                    trade.net_pnl_usd,
                    trade.exit_time_utc,
                )?;
                balance = round_money(balance + trade.net_pnl_usd);
                trades.push(trade);
                strategy.sync_from_position(None);
            }
        }

        // 4. Mark floating equity & run authoritative compliance evaluation.
        let floating = active
            .as_ref()
            .map(|p| mark_to_market_futures(p, instrument, bar.close))
            .unwrap_or(Decimal::ZERO);
        let equity = round_money((balance + floating).max(Decimal::ZERO));
        let calendar = NewsCalendarStatus::Fresh {
            events: Vec::new(),
            updated_at_utc: now_utc,
        };
        let decision = evaluate_compliance(
            profile,
            &mut comp_state,
            balance,
            equity,
            now_utc,
            None,
            &calendar,
        )?;
        if decision.overall_dd_used_pct > max_trailing_dd_pct {
            max_trailing_dd_pct = decision.overall_dd_used_pct;
        }
        if decision.soft_dll_tripped && !prev_soft_dll_tripped {
            soft_dll_pauses += 1;
            prev_soft_dll_tripped = true;
        }
        if decision.status == ComplianceStatus::Breached {
            breached = true;
        }

        // Emergency flatten (MLL breach, soft DLL trip, daily flatten threshold, or 16:40 ET flat).
        if decision.should_emergency_flatten {
            if let Some(pos) = active.take() {
                emergency_flattens += 1;
                let reason = if decision.in_force_flat_window {
                    forced_flat_window_exits += 1;
                    "lucid_1640_flat"
                } else if decision.soft_dll_tripped {
                    "soft_dll_flatten"
                } else {
                    "emergency_flatten"
                };
                let fill = match pos.direction {
                    Direction::Long => bar.close - slippage,
                    Direction::Short => bar.close + spread + slippage,
                };
                let trade = close_futures_position(
                    pos,
                    instrument,
                    fill,
                    now_utc,
                    reason,
                    cost_model.swap_usd(),
                );
                let hold_secs = hold_duration_secs(trade.entry_time_utc, trade.exit_time_utc);
                comp_state.record_closed_trade(
                    profile,
                    hold_secs,
                    trade.net_pnl_usd,
                    trade.exit_time_utc,
                )?;
                balance = round_money(balance + trade.net_pnl_usd);
                trades.push(trade);
                strategy.sync_from_position(None);
            }
            continue;
        }

        // 5. Zero-lookahead HTF cursor & strategy evaluation.
        while closed_htf_end < htf_bars.len() && htf_bars[closed_htf_end].is_closed_at(now_utc) {
            closed_htf_end += 1;
        }
        let visible_htf = &htf_bars[..closed_htf_end];
        let visible_ltf = &series.bars[..=idx];

        let sync_pos = active.as_ref().map(|p| PositionSyncState {
            symbol: p.symbol.clone(),
            direction: p.direction,
            entry_price: p.entry_price,
            stop_loss: p.stop_loss,
            take_profit: p.take_profit,
            opened_at_utc: p.opened_at_utc,
        });

        let strat_decision = strategy.on_closed_bar(&FuturesStrategyContext {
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
                    let trade = close_futures_position(
                        pos,
                        instrument,
                        fill,
                        now_utc,
                        "strategy_exit",
                        cost_model.swap_usd(),
                    );
                    let hold_secs = hold_duration_secs(trade.entry_time_utc, trade.exit_time_utc);
                    comp_state.record_closed_trade(
                        profile,
                        hold_secs,
                        trade.net_pnl_usd,
                        trade.exit_time_utc,
                    )?;
                    balance = round_money(balance + trade.net_pnl_usd);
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
                if active.is_some() {
                    continue;
                }
                if let Some(min_t) = options.min_entry_time_utc {
                    if now_utc < min_t {
                        continue;
                    }
                }
                signals_generated += 1;
                if options.entry_fill_mode == EntryFillMode::NextBarOpen {
                    pending_entry = Some(intent);
                    continue;
                }

                let live_spec = LiveSymbolSpec {
                    symbol: instrument.symbol.clone(),
                    tick_size: instrument.tick_size,
                    tick_value: instrument.tick_value_usd,
                    contract_size: instrument.point_value_usd,
                    volume_min: instrument.volume_min,
                    volume_max: instrument.volume_max,
                    volume_step: instrument.volume_step,
                    stops_level_points: options.stops_level_ticks,
                    digits: instrument.digits,
                    bid: bar.close,
                    ask: bar.close + spread,
                    updated_at_utc: now_utc,
                };
                let entry_fill = match intent.direction {
                    Direction::Long => bar.close + spread + slippage,
                    Direction::Short => bar.close - slippage,
                };

                let risk_out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
                    account_id,
                    strategy_id: strategy.id(),
                    profile,
                    compliance: &decision,
                    instrument,
                    live_spec: &live_spec,
                    open_positions: &[],
                    sibling_accounts: &[],
                    trades_today_for_symbol: trades_today,
                    closed_balance: balance,
                    effective_equity: equity,
                    direction: intent.direction,
                    entry_price: entry_fill,
                    stop_loss: intent.stop_loss,
                    take_profit: intent.take_profit,
                    max_tick_age_seconds: 60,
                    max_allowed_spread_price: instrument.tick_size
                        * Decimal::from(options.max_allowed_spread_ticks),
                    max_contracts_cap: options.max_contracts_cap,
                    stops_level_ticks: options.stops_level_ticks,
                    now_utc,
                })?;

                match risk_out {
                    FuturesRiskGuardOutcome::Approved {
                        ticket,
                        active_scaling_cap_micros,
                        ..
                    } => {
                        let contracts = ticket.contracts_u32().unwrap_or(0);
                        if contracts == 0 {
                            signals_rejected += 1;
                            *rejection_reasons
                                .entry("zero_contracts".to_owned())
                                .or_insert(0) += 1;
                            continue;
                        }
                        signals_approved += 1;
                        last_scaling_cap_micros = active_scaling_cap_micros;
                        let micro_eq =
                            contracts.saturating_mul(instrument.micro_equivalent_weight.max(1));
                        if micro_eq > peak_micro_equivalents_open {
                            peak_micro_equivalents_open = micro_eq;
                        }
                        let fees_usd = cost_model.round_trip_fees_usd(instrument, contracts);
                        active = Some(ActiveFuturesPosition {
                            symbol: ticket.symbol,
                            strategy_id: ticket.strategy_id,
                            direction: ticket.direction,
                            contracts,
                            micro_eq,
                            initial_risk_usd: ticket.actual_risk_usd,
                            entry_price: entry_fill,
                            stop_loss: ticket.stop_loss,
                            take_profit: ticket.take_profit,
                            opened_at_utc: now_utc,
                            commission_usd: fees_usd,
                        });
                        trades_today = trades_today.saturating_add(1);
                    }
                    FuturesRiskGuardOutcome::Rejected {
                        reasons,
                        active_scaling_cap_micros,
                        ..
                    } => {
                        signals_rejected += 1;
                        last_scaling_cap_micros = active_scaling_cap_micros;
                        let mut hit_scaling = false;
                        for r in reasons {
                            if r.contains("scaling tier") {
                                hit_scaling = true;
                            }
                            *rejection_reasons.entry(r).or_insert(0) += 1;
                        }
                        if hit_scaling {
                            scaling_tier_rejections += 1;
                        }
                    }
                }
            }
        }
    }

    // 6. Mandatory end-of-backtest force-close so open trades are never dropped.
    if let (Some(pos), Some(last_bar)) = (active.take(), series.bars.last()) {
        let spread = cost_model.spread_price(
            instrument,
            u32::try_from(last_bar.spread_points)
                .ok()
                .filter(|&s| s > 0),
        );
        let slippage = cost_model.slippage_price(instrument);
        let fill = match pos.direction {
            Direction::Long => last_bar.close - slippage,
            Direction::Short => last_bar.close + spread + slippage,
        };
        let exit_time = last_bar.close_time_utc();
        let trade = close_futures_position(
            pos,
            instrument,
            fill,
            exit_time,
            "forced_eod_backtest",
            cost_model.swap_usd(),
        );
        let hold_secs = hold_duration_secs(trade.entry_time_utc, trade.exit_time_utc);
        comp_state.record_closed_trade(profile, hold_secs, trade.net_pnl_usd, exit_time)?;
        balance = round_money(balance + trade.net_pnl_usd);
        trades.push(trade);
    }

    // Final EOD close sync for the last trading date.
    comp_state.sync_eod_close(profile, balance.max(Decimal::ZERO), last_cme_date)?;
    eod_closes_processed += 1;

    let final_trailing_floor_usd = round_money(comp_state.trailing_floor(profile)?);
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
        ltf_bars: series.bars.len(),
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
        news_unfiltered: profile.news_blackout_enabled,
    };

    Ok(FuturesBacktestResult {
        trades,
        metrics,
        ending_equity: round_money(balance),
        final_eod_balance_hwm: round_money(comp_state.eod_balance_hwm),
        final_trailing_floor_usd,
        soft_dll_pauses,
        eod_closes_processed,
        forced_flat_window_exits,
        roll_forced_flattens,
        scaling_tier_rejections,
        peak_micro_equivalents_open,
        active_scaling_cap_micros: last_scaling_cap_micros,
        microscalp_profit_share_pct: comp_state.microscalp_profit_share_pct().round_dp(4),
        microscalp_halt_latched: comp_state.microscalp_halt_latched,
        eval_passed: comp_state.eval_passed,
        breached,
        diagnostics,
    })
}

fn mark_to_market_futures(
    pos: &ActiveFuturesPosition,
    inst: &FuturesInstrumentConfig,
    price: Decimal,
) -> Decimal {
    let diff = match pos.direction {
        Direction::Long => price - pos.entry_price,
        Direction::Short => pos.entry_price - price,
    };
    let _ = pos.micro_eq;
    diff * inst.point_value_usd * Decimal::from(pos.contracts)
}

fn hold_duration_secs(entry_utc: DateTime<Utc>, exit_utc: DateTime<Utc>) -> u64 {
    let secs = (exit_utc - entry_utc).num_seconds().max(0);
    u64::try_from(secs).unwrap_or(u64::MAX)
}

fn close_futures_position(
    pos: ActiveFuturesPosition,
    inst: &FuturesInstrumentConfig,
    exit_price: Decimal,
    exit_time_utc: DateTime<Utc>,
    reason: &'static str,
    swap_usd: Decimal,
) -> TradeRecord {
    let gross_pnl_usd = round_money(mark_to_market_futures(&pos, inst, exit_price));
    let commission_usd = round_money(pos.commission_usd);
    let swap_usd = round_money(swap_usd);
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
        lot_size: Decimal::from(pos.contracts),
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::{Duration, TimeZone};
    use pg_data::Timeframe;
    use pg_strategy::StrategyEntryIntent;
    use rust_decimal_macros::dec;
    use std::path::PathBuf;

    use super::*;

    fn load_profile(name: &str) -> PropFirmProfile {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/prop_firms/{name}.toml"));
        PropFirmProfile::from_toml_file(&p).unwrap()
    }

    fn load_mes() -> FuturesInstrumentConfig {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures/MES.toml");
        FuturesInstrumentConfig::from_toml_file(&p).unwrap()
    }

    struct EnterOnceStrategy {
        entered: bool,
        dir: Direction,
        sl_offset: Decimal,
        tp_offset: Option<Decimal>,
    }

    impl FuturesStrategy for EnterOnceStrategy {
        fn id(&self) -> &'static str {
            "test_enter_once"
        }

        fn on_closed_bar(&mut self, ctx: &FuturesStrategyContext<'_>) -> StrategyDecision {
            if self.entered || ctx.open_position.is_some() {
                return StrategyDecision::Hold;
            }
            let curr = &ctx.ltf_bars[ctx.ltf_bars.len() - 1];
            self.entered = true;
            let (sl, tp) = match self.dir {
                Direction::Long => (
                    curr.close - self.sl_offset,
                    self.tp_offset.map(|o| curr.close + o),
                ),
                Direction::Short => (
                    curr.close + self.sl_offset,
                    self.tp_offset.map(|o| curr.close - o),
                ),
            };
            StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: self.dir,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "test_entry".to_owned(),
            })
        }

        fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
    }

    #[test]
    fn enforces_1640_et_forced_flat_and_zero_swap() {
        // Mon 2026-06-15 (EDT, UTC-4): 16:30 EDT = 20:30 UTC; 16:25 EDT = 20:25 UTC.
        let profile = load_profile("lucid_flex_50k_funded");
        let mes = load_mes();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 20, 20, 0).unwrap(); // 16:20..16:25 EDT (open)
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0,
                dec!(5500.00),
                dec!(5501.00),
                dec!(5499.00),
                dec!(5500.00),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(5),
                dec!(5500.00),
                dec!(5501.00),
                dec!(5499.00),
                dec!(5500.50),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(10),
                dec!(5500.50),
                dec!(5501.50),
                dec!(5499.50),
                dec!(5501.00),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(15), // 16:35..16:40 EDT -> closes at 16:40 EDT (force flat!)
                dec!(5501.00),
                dec!(5502.00),
                dec!(5500.00),
                dec!(5501.50),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(20),
                dec!(5501.50),
                dec!(5502.00),
                dec!(5501.00),
                dec!(5501.50),
                100,
                0,
            ),
        ];
        let series = FuturesBarSeries {
            root_symbol: "MES".to_owned(),
            bars,
            roll_indices: vec![],
            contract_symbols: vec!["MESM26".to_owned(); 5],
        };
        let mut strat = EnterOnceStrategy {
            entered: false,
            dir: Direction::Long,
            sl_offset: dec!(10.00),
            tp_offset: Some(dec!(30.00)),
        };

        let res = run_futures_backtest(
            "lucid1",
            &profile,
            &mes,
            &series,
            &[],
            &FuturesCostModel::default(),
            &FuturesBacktestOptions::default(),
            &mut strat,
        )
        .unwrap();

        assert_eq!(res.trades.len(), 1);
        assert_eq!(res.trades[0].exit_reason, "lucid_1640_flat");
        assert_eq!(res.forced_flat_window_exits, 1);
        assert_eq!(res.metrics.total_swap_usd, Decimal::ZERO);
        assert_eq!(res.trades[0].swap_usd, Decimal::ZERO);
        assert!(res.trades[0].commission_usd < Decimal::ZERO);
        assert_eq!(res.microscalp_profit_share_pct, Decimal::ZERO);
        assert!(!res.breached);
    }

    #[test]
    fn enforces_roll_boundary_forced_flat_without_gap_contamination() {
        let profile = load_profile("lucid_flex_50k_funded");
        let mes = load_mes();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap(); // 10:00 EDT (RTH)
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0,
                dec!(5500.00),
                dec!(5501.00),
                dec!(5499.00),
                dec!(5500.00),
                100,
                0,
            ),
            // Roll bar jumps +100 points: MUST NOT leak into closed trade PnL!
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(5),
                dec!(5600.00),
                dec!(5602.00),
                dec!(5599.00),
                dec!(5601.00),
                150,
                0,
            ),
        ];
        let series = FuturesBarSeries {
            root_symbol: "MES".to_owned(),
            bars,
            roll_indices: vec![1],
            contract_symbols: vec!["MESM26".to_owned(), "MESU26".to_owned()],
        };
        let mut strat = EnterOnceStrategy {
            entered: false,
            dir: Direction::Long,
            sl_offset: dec!(10.00),
            tp_offset: Some(dec!(30.00)),
        };

        let res = run_futures_backtest(
            "lucid_roll",
            &profile,
            &mes,
            &series,
            &[],
            &FuturesCostModel::default(),
            &FuturesBacktestOptions::default(),
            &mut strat,
        )
        .unwrap();

        assert_eq!(res.roll_forced_flattens, 1);
        assert_eq!(res.trades.len(), 1);
        assert_eq!(res.trades[0].exit_reason, "roll_boundary_flat");
        // Trade only pays spread + 2x slippage + fees (zero +100pt roll jump profit!).
        assert!(res.trades[0].net_pnl_usd < Decimal::ZERO);
    }

    #[test]
    fn eod_trailing_mll_ignores_intraday_peak_and_updates_at_eod_close() {
        let profile = load_profile("lucid_flex_50k_funded");
        let mes = load_mes();
        let day1 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap(); // 10:00 EDT
        let day2 = Utc.with_ymd_and_hms(2026, 6, 16, 14, 0, 0).unwrap(); // next CME day

        // Enter long at 5500.50 on bar 0, rallies +100 pts intraday on bar 1 (would trail intraday!),
        // then closes back near 5502.00 on bar 2 (before 16:40 flat / next day).
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                day1,
                dec!(5500.00),
                dec!(5501.00),
                dec!(5499.00),
                dec!(5500.00),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                day1 + Duration::minutes(5),
                dec!(5500.00),
                dec!(5600.00),
                dec!(5499.50),
                dec!(5502.00),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                day2,
                dec!(5502.00),
                dec!(5503.00),
                dec!(5501.00),
                dec!(5502.00),
                100,
                0,
            ),
        ];
        let series = FuturesBarSeries {
            root_symbol: "MES".to_owned(),
            bars,
            roll_indices: vec![],
            contract_symbols: vec!["MESM26".to_owned(); 3],
        };
        let mut strat = EnterOnceStrategy {
            entered: false,
            dir: Direction::Long,
            sl_offset: dec!(10.00),
            tp_offset: Some(dec!(200.00)),
        };

        let res = run_futures_backtest(
            "lucid_eod",
            &profile,
            &mes,
            &series,
            &[],
            &FuturesCostModel::default(),
            &FuturesBacktestOptions::default(),
            &mut strat,
        )
        .unwrap();

        assert!(res.eod_closes_processed >= 2);
        // EOD HWM must track closed ending equity, NOT the +100pt intraday wick!
        assert_eq!(
            res.final_eod_balance_hwm,
            res.ending_equity.max(profile.initial_balance)
        );
        assert_eq!(
            res.final_trailing_floor_usd,
            res.final_eod_balance_hwm - dec!(2000.00)
        );
    }

    #[test]
    fn soft_dll_pauses_and_flattens_without_marking_breached() {
        let mut profile = load_profile("lucid_flex_50k_eval");
        // Tighten soft DLL so a single gap-slipped loss pauses trading without breaching MLL.
        profile.daily_loss_limit_usd = Some(dec!(60.00));
        profile.daily_loss_limit_pct = dec!(0.0012);
        profile.daily_loss_half_risk_pct = dec!(0.0002);
        profile.daily_loss_entry_halt_pct = dec!(0.0005);
        profile.daily_loss_flatten_pct = dec!(0.0010);
        let mes = load_mes();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0,
                dec!(5500.00),
                dec!(5501.00),
                dec!(5499.00),
                dec!(5500.00),
                100,
                0,
            ),
            // Gap down open fills SL with slippage past -$60 soft DLL while staying far above $48,000 MLL!
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(5),
                dec!(5485.00),
                dec!(5486.00),
                dec!(5484.00),
                dec!(5485.00),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(10),
                dec!(5485.00),
                dec!(5486.00),
                dec!(5484.00),
                dec!(5485.00),
                100,
                0,
            ),
        ];
        let series = FuturesBarSeries {
            root_symbol: "MES".to_owned(),
            bars,
            roll_indices: vec![],
            contract_symbols: vec!["MESM26".to_owned(); 3],
        };
        let mut strat = EnterOnceStrategy {
            entered: false,
            dir: Direction::Long,
            sl_offset: dec!(8.00), // 1 contract: 32 ticks * $1.25 + $1.24 = $41.24 risk (fits $60 DLL room)
            tp_offset: Some(dec!(30.00)),
        };

        let res = run_futures_backtest(
            "lucid_dll",
            &profile,
            &mes,
            &series,
            &[],
            &FuturesCostModel::default(),
            &FuturesBacktestOptions::default(),
            &mut strat,
        )
        .unwrap();

        assert!(!res.breached);
        assert!(res.ending_equity > dec!(48000.00));
        assert!(res.soft_dll_pauses >= 1);
        assert_eq!(res.trades.len(), 1);
    }

    #[test]
    fn enforces_scaling_tier_caps_and_tracks_microscalp_share() {
        let mut profile = load_profile("lucid_flex_50k_eval");
        // Set very tight initial scaling tier (cap 0 micros? No, cap 1 micro with 2-contract risk budget)
        // and verify peak_micro_equivalents_open <= 20 on default LucidFlex tiers.
        let mes = load_mes();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0,
                dec!(5500.00),
                dec!(5501.00),
                dec!(5499.00),
                dec!(5500.00),
                100,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(5),
                dec!(5500.00),
                dec!(5505.00),
                dec!(5499.50),
                dec!(5504.00),
                100,
                0,
            ),
        ];
        let series = FuturesBarSeries {
            root_symbol: "MES".to_owned(),
            bars,
            roll_indices: vec![],
            contract_symbols: vec!["MESM26".to_owned(); 2],
        };
        let mut strat = EnterOnceStrategy {
            entered: false,
            dir: Direction::Long,
            sl_offset: dec!(1.00), // Tight stop so risk budget wants >20 contracts -> capped by scaling tier!
            tp_offset: Some(dec!(10.00)),
        };

        profile.default_risk_per_trade_pct = dec!(0.0040);
        profile.max_risk_per_trade_pct = dec!(0.0040);
        let res = run_futures_backtest(
            "lucid_scale",
            &profile,
            &mes,
            &series,
            &[],
            &FuturesCostModel::default(),
            &FuturesBacktestOptions {
                max_contracts_cap: 40,
                ..FuturesBacktestOptions::default()
            },
            &mut strat,
        )
        .unwrap();

        assert_eq!(res.active_scaling_cap_micros, Some(20));
        assert!(res.peak_micro_equivalents_open <= 20);
        assert!(res.peak_micro_equivalents_open >= 1);
        assert_eq!(res.microscalp_profit_share_pct, Decimal::ZERO);
        assert!(!res.microscalp_halt_latched);
    }
}
