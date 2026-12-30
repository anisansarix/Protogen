//! Chronological shared-account CME futures portfolio backtest engine.
//!
//! Unlike independent single-symbol runs, all legs share ONE cash balance,
//! ONE `AccountComplianceState` (EOD trailing MLL, soft DLL, scaling tier caps
//! across combined micro-equivalents), and ONE open-position book enforcing
//! cross-contract anti-hedging, correlation-group caps, and combined open risk.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceStatus, NewsCalendarStatus,
};
use pg_core::decimal::round_money;
use pg_core::{
    cme_trading_date, Currency, Direction, FuturesInstrumentConfig, LiveSymbolSpec, OpenPosition,
    PropFirmProfile,
};
use pg_data::{FuturesBarSeries, UtcBar};
use pg_risk::{FuturesRiskGuardContext, FuturesRiskGuardOutcome, RiskGuard};
use pg_strategy::{FuturesStrategy, FuturesStrategyContext, PositionSyncState, StrategyDecision};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::engine::{BacktestDiagnostics, BacktestError, EntryFillMode};
use crate::futures_cost::FuturesCostModel;
use crate::futures_engine::FuturesBacktestOptions;
use crate::metrics::{compute_metrics, BacktestMetrics, TradeRecord};

/// One contract leg participating in a shared-account futures portfolio backtest.
pub struct FuturesPortfolioLeg<'a> {
    /// Futures contract template config.
    pub instrument: &'a FuturesInstrumentConfig,
    /// Continuous execution-timeframe bar series.
    pub series: &'a FuturesBarSeries,
    /// Strictly closed higher-timeframe bars.
    pub htf_bars: &'a [UtcBar],
    /// Strategy instance bound to this contract leg.
    pub strategy: &'a mut dyn FuturesStrategy,
}

/// Complete output of a shared-account CME futures portfolio simulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesPortfolioResult {
    /// Closed trade ledger across all legs (chronological).
    pub trades: Vec<TradeRecord>,
    /// Aggregated exact `Decimal` metrics across the single shared account.
    pub metrics: BacktestMetrics,
    /// Final shared cash balance in USD after all fees & forced closes.
    pub ending_equity: Decimal,
    /// Peak simultaneous micro-equivalents open across all legs combined.
    pub peak_micro_equivalents_open: u32,
    /// Number of distinct sessions where soft DLL paused trading.
    pub soft_dll_pauses: usize,
    /// Number of contract roll boundary forced flattens.
    pub roll_forced_flattens: usize,
    /// Number of `16:40 ET` / session-close forced flattens.
    pub forced_flat_window_exits: usize,
    /// Number of `17:00 ET` EOD close transitions processed.
    pub eod_closes_processed: usize,
    /// Number of entries rejected by scaling tier caps.
    pub scaling_tier_rejections: usize,
    /// Account-lifetime `<= 5s` microscalp profit share.
    pub microscalp_profit_share_pct: Decimal,
    /// Whether the sticky microscalp halt latch tripped.
    pub microscalp_halt_latched: bool,
    /// Whether an Eval account hit its profit target.
    pub eval_passed: bool,
    /// Whether MLL / hard daily limit was breached.
    pub breached: bool,
    /// Combined diagnostics across all legs.
    pub diagnostics: BacktestDiagnostics,
}

#[derive(Debug, Clone)]
struct OpenLegPos {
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
    last_mark_price: Decimal,
}

/// Runs a chronological, shared-account CME futures portfolio simulation.
pub fn run_futures_portfolio_backtest(
    account_id: &str,
    profile: &PropFirmProfile,
    legs: &mut [FuturesPortfolioLeg<'_>],
    cost_model: &FuturesCostModel,
    options: &FuturesBacktestOptions,
) -> Result<FuturesPortfolioResult, BacktestError> {
    if legs.is_empty() {
        return Err(BacktestError::InvalidData {
            reason: "at least one futures portfolio leg is required".to_owned(),
        });
    }

    // Build chronological merged event timeline `(close_time_utc, symbol, leg_idx, bar_idx)`.
    let mut timeline: Vec<(DateTime<Utc>, String, usize, usize)> = Vec::new();
    for (leg_idx, leg) in legs.iter().enumerate() {
        for (bar_idx, bar) in leg.series.bars.iter().enumerate() {
            timeline.push((
                bar.close_time_utc(),
                leg.instrument.symbol.clone(),
                leg_idx,
                bar_idx,
            ));
        }
    }
    if timeline.is_empty() {
        return Err(BacktestError::InvalidData {
            reason: "futures portfolio timeline is empty".to_owned(),
        });
    }
    timeline.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let first_time = timeline[0].0;
    let last_time = timeline[timeline.len() - 1].0;
    let mut comp_state = AccountComplianceState::new(account_id, profile, first_time)?;
    let mut balance = profile.initial_balance;
    let mut max_trailing_dd_pct = Decimal::ZERO;
    let mut active_by_leg: Vec<Option<OpenLegPos>> = vec![None; legs.len()];
    let mut pending_by_leg: Vec<Option<pg_strategy::StrategyEntryIntent>> = vec![None; legs.len()];
    let mut closed_htf_end: Vec<usize> = vec![0; legs.len()];
    let mut trades_today_by_leg: Vec<u32> = vec![0; legs.len()];
    let mut last_cme_date: NaiveDate = comp_state.last_trade_date;
    let mut trades: Vec<TradeRecord> = Vec::new();

    let mut signals_generated = 0usize;
    let mut signals_approved = 0usize;
    let mut signals_rejected = 0usize;
    let mut emergency_flattens = 0usize;
    let mut soft_dll_pauses = 0usize;
    let mut roll_forced_flattens = 0usize;
    let mut forced_flat_window_exits = 0usize;
    let mut eod_closes_processed = 0usize;
    let mut scaling_tier_rejections = 0usize;
    let mut peak_micro_equivalents_open = 0u32;
    let mut breached = false;
    let mut prev_soft_dll = false;
    let mut rejection_reasons: BTreeMap<String, usize> = BTreeMap::new();

    for &(now_utc, _, leg_idx, bar_idx) in &timeline {
        let bar_cme_date = cme_trading_date(now_utc);
        let inst = legs[leg_idx].instrument;
        let bar = &legs[leg_idx].series.bars[bar_idx];
        let observed_spread = if bar.spread_points > 0 {
            u32::try_from(bar.spread_points).ok()
        } else {
            None
        };
        let spread = cost_model.spread_price(inst, observed_spread);
        let slippage = cost_model.slippage_price(inst);

        // 1. Contract roll boundary forced flat on this leg.
        if legs[leg_idx].series.is_roll_boundary(bar_idx) {
            pending_by_leg[leg_idx] = None;
            if let Some(pos) = active_by_leg[leg_idx].take() {
                roll_forced_flattens += 1;
                let (exit_ref, exit_time) = if bar_idx > 0 {
                    let prev = &legs[leg_idx].series.bars[bar_idx - 1];
                    (prev.close, prev.close_time_utc())
                } else {
                    (bar.open, bar.open_time_utc)
                };
                let fill = match pos.direction {
                    Direction::Long => exit_ref - slippage,
                    Direction::Short => exit_ref + slippage,
                };
                let tr = close_leg(pos, inst, fill, exit_time, "roll_boundary_flat");
                let hold = (tr.exit_time_utc - tr.entry_time_utc).num_seconds().max(0) as u64;
                comp_state.record_closed_trade(profile, hold, tr.net_pnl_usd, tr.exit_time_utc)?;
                balance = round_money(balance + tr.net_pnl_usd);
                trades.push(tr);
                legs[leg_idx].strategy.sync_from_position(None);
            }
        }

        // 2. CME day rollover: flatten any carryover legs, update EOD HWM, reset daily counts.
        if bar_cme_date > last_cme_date {
            pending_by_leg.fill(None);
            for (li, slot) in active_by_leg.iter_mut().enumerate() {
                if let Some(pos) = slot.take() {
                    forced_flat_window_exits += 1;
                    let li_inst = legs[li].instrument;
                    let li_slip = cost_model.slippage_price(li_inst);
                    let fill = match pos.direction {
                        Direction::Long => pos.last_mark_price - li_slip,
                        Direction::Short => pos.last_mark_price + li_slip,
                    };
                    let tr = close_leg(pos, li_inst, fill, now_utc, "eod_flat");
                    let hold = (tr.exit_time_utc - tr.entry_time_utc).num_seconds().max(0) as u64;
                    comp_state.record_closed_trade(
                        profile,
                        hold,
                        tr.net_pnl_usd,
                        tr.exit_time_utc,
                    )?;
                    balance = round_money(balance + tr.net_pnl_usd);
                    trades.push(tr);
                    legs[li].strategy.sync_from_position(None);
                }
            }
            trades_today_by_leg.fill(0);
            last_cme_date = bar_cme_date;
            eod_closes_processed += 1;
        }

        // 2b. Execute queued NextBarOpen entry at this bar's open before intrabar SL/TP.
        if options.entry_fill_mode == EntryFillMode::NextBarOpen {
            if let Some(intent) = pending_by_leg[leg_idx].take() {
                if active_by_leg[leg_idx].is_none() {
                    let open_utc = bar.open_time_utc;
                    let calendar = NewsCalendarStatus::Fresh {
                        events: Vec::new(),
                        updated_at_utc: open_utc,
                    };
                    let floating_open: Decimal = active_by_leg
                        .iter()
                        .enumerate()
                        .filter_map(|(i, slot)| {
                            let p = slot.as_ref()?;
                            let li_inst = legs[i].instrument;
                            let diff = match p.direction {
                                Direction::Long => p.last_mark_price - p.entry_price,
                                Direction::Short => p.entry_price - p.last_mark_price,
                            };
                            Some(diff * li_inst.point_value_usd * Decimal::from(p.contracts))
                        })
                        .sum();
                    let eq_open = round_money((balance + floating_open).max(Decimal::ZERO));
                    let open_decision = evaluate_compliance(
                        profile,
                        &mut comp_state,
                        balance,
                        eq_open,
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
                        let open_positions: Vec<OpenPosition> = active_by_leg
                            .iter()
                            .enumerate()
                            .filter_map(|(i, slot)| {
                                let p = slot.as_ref()?;
                                let risk_pct = if eq_open > Decimal::ZERO {
                                    p.initial_risk_usd / eq_open
                                } else {
                                    Decimal::ONE
                                };
                                Some(OpenPosition {
                                    symbol: p.symbol.clone(),
                                    base_currency: Currency::USD,
                                    quote_currency: Currency::USD,
                                    direction: p.direction,
                                    risk_pct,
                                    correlation_group: Some(legs[i].instrument.correlation_group),
                                    micro_equivalent_count: p.micro_eq,
                                })
                            })
                            .collect();
                        let live_spec = LiveSymbolSpec {
                            symbol: inst.symbol.clone(),
                            tick_size: inst.tick_size,
                            tick_value: inst.tick_value_usd,
                            contract_size: inst.point_value_usd,
                            volume_min: inst.volume_min,
                            volume_max: inst.volume_max,
                            volume_step: inst.volume_step,
                            stops_level_points: options.stops_level_ticks,
                            digits: inst.digits,
                            bid: bar.open,
                            ask: bar.open + spread,
                            updated_at_utc: open_utc,
                        };
                        let risk_out =
                            RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
                                account_id,
                                strategy_id: legs[leg_idx].strategy.id(),
                                profile,
                                compliance: &open_decision,
                                instrument: inst,
                                live_spec: &live_spec,
                                open_positions: &open_positions,
                                sibling_accounts: &[],
                                trades_today_for_symbol: trades_today_by_leg[leg_idx],
                                closed_balance: balance,
                                effective_equity: eq_open,
                                direction: intent.direction,
                                entry_price: entry_fill,
                                stop_loss: intent.stop_loss,
                                take_profit: intent.take_profit,
                                max_tick_age_seconds: 60,
                                max_allowed_spread_price: inst.tick_size
                                    * Decimal::from(options.max_allowed_spread_ticks),
                                max_contracts_cap: options.max_contracts_cap,
                                stops_level_ticks: options.stops_level_ticks,
                                now_utc: open_utc,
                            })?;
                        match risk_out {
                            FuturesRiskGuardOutcome::Approved { ticket, .. } => {
                                let contracts = ticket.contracts_u32().unwrap_or(0);
                                if contracts == 0 {
                                    signals_rejected += 1;
                                } else {
                                    signals_approved += 1;
                                    let micro_eq =
                                        contracts.saturating_mul(inst.micro_equivalent_weight);
                                    let comm = -round_money(
                                        inst.round_trip_fees_per_contract_usd()
                                            * Decimal::from(contracts),
                                    );
                                    active_by_leg[leg_idx] = Some(OpenLegPos {
                                        symbol: inst.symbol.clone(),
                                        strategy_id: ticket.strategy_id,
                                        direction: ticket.direction,
                                        contracts,
                                        micro_eq,
                                        initial_risk_usd: ticket.actual_risk_usd,
                                        entry_price: entry_fill,
                                        stop_loss: ticket.stop_loss,
                                        take_profit: ticket.take_profit,
                                        opened_at_utc: open_utc,
                                        commission_usd: comm,
                                        last_mark_price: bar.open,
                                    });
                                    trades_today_by_leg[leg_idx] += 1;
                                    let total_micros: u32 = active_by_leg
                                        .iter()
                                        .filter_map(|s| s.as_ref().map(|p| p.micro_eq))
                                        .sum();
                                    if total_micros > peak_micro_equivalents_open {
                                        peak_micro_equivalents_open = total_micros;
                                    }
                                }
                            }
                            FuturesRiskGuardOutcome::Rejected { reasons, .. } => {
                                signals_rejected += 1;
                                for r in reasons {
                                    if r.to_ascii_lowercase().contains("scaling") {
                                        scaling_tier_rejections += 1;
                                    }
                                    *rejection_reasons.entry(r).or_insert(0) += 1;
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

        // 3. Intrabar SL/TP check on current leg (SL checked first).
        if let Some(pos) = active_by_leg[leg_idx].as_mut() {
            pos.last_mark_price = bar.close;
            let trigger = match pos.direction {
                Direction::Long => {
                    if bar.low <= pos.stop_loss {
                        Some((bar.open.min(pos.stop_loss) - slippage, "stop_loss"))
                    } else if let Some(tp) = pos.take_profit {
                        if bar.high >= tp {
                            Some((tp, "take_profit"))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                Direction::Short => {
                    let ask_open = bar.open + spread;
                    let ask_high = bar.high + spread;
                    let ask_low = bar.low + spread;
                    if ask_high >= pos.stop_loss {
                        Some((ask_open.max(pos.stop_loss) + slippage, "stop_loss"))
                    } else if let Some(tp) = pos.take_profit {
                        if ask_low <= tp {
                            Some((tp, "take_profit"))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };
            if let Some((fill, reason)) = trigger {
                if let Some(closed) = active_by_leg[leg_idx].take() {
                    let tr = close_leg(closed, inst, fill, now_utc, reason);
                    let hold = (tr.exit_time_utc - tr.entry_time_utc).num_seconds().max(0) as u64;
                    comp_state.record_closed_trade(
                        profile,
                        hold,
                        tr.net_pnl_usd,
                        tr.exit_time_utc,
                    )?;
                    balance = round_money(balance + tr.net_pnl_usd);
                    trades.push(tr);
                    legs[leg_idx].strategy.sync_from_position(None);
                }
            }
        }

        // 4. Shared portfolio worst-case equity & compliance evaluation.
        let mut worst_floating = Decimal::ZERO;
        for (li, pos) in active_by_leg
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|p| (i, p)))
        {
            let mark = if li == leg_idx {
                match pos.direction {
                    Direction::Long => bar.low,
                    Direction::Short => bar.high + spread,
                }
            } else {
                pos.last_mark_price
            };
            let diff = match pos.direction {
                Direction::Long => mark - pos.entry_price,
                Direction::Short => pos.entry_price - mark,
            };
            let li_inst = legs[li].instrument;
            let ticks = diff / li_inst.tick_size;
            worst_floating += ticks * li_inst.tick_value_usd * Decimal::from(pos.contracts);
        }
        let equity = balance + worst_floating;
        let decision = evaluate_compliance(
            profile,
            &mut comp_state,
            balance,
            equity,
            now_utc,
            None,
            &NewsCalendarStatus::Unavailable,
        )?;
        if decision.overall_dd_used_pct > max_trailing_dd_pct {
            max_trailing_dd_pct = decision.overall_dd_used_pct;
        }
        if decision.status == ComplianceStatus::Breached {
            breached = true;
        }
        if decision.soft_dll_tripped && !prev_soft_dll {
            soft_dll_pauses += 1;
        }
        prev_soft_dll = decision.soft_dll_tripped;

        if decision.should_emergency_flatten {
            for (li, slot) in active_by_leg.iter_mut().enumerate() {
                if let Some(pos) = slot.take() {
                    emergency_flattens += 1;
                    if decision.in_force_flat_window {
                        forced_flat_window_exits += 1;
                    }
                    let li_inst = legs[li].instrument;
                    let li_slip = cost_model.slippage_price(li_inst);
                    let ref_px = if li == leg_idx {
                        bar.close
                    } else {
                        pos.last_mark_price
                    };
                    let fill = match pos.direction {
                        Direction::Long => ref_px - li_slip,
                        Direction::Short => ref_px + spread + li_slip,
                    };
                    let tr = close_leg(pos, li_inst, fill, now_utc, "emergency_flatten");
                    let hold = (tr.exit_time_utc - tr.entry_time_utc).num_seconds().max(0) as u64;
                    comp_state.record_closed_trade(
                        profile,
                        hold,
                        tr.net_pnl_usd,
                        tr.exit_time_utc,
                    )?;
                    balance = round_money(balance + tr.net_pnl_usd);
                    trades.push(tr);
                    legs[li].strategy.sync_from_position(None);
                }
            }
            continue;
        }

        // 5. Advance closed-HTF cursor and call strategy for this leg.
        while closed_htf_end[leg_idx] < legs[leg_idx].htf_bars.len()
            && legs[leg_idx].htf_bars[closed_htf_end[leg_idx]].is_closed_at(now_utc)
        {
            closed_htf_end[leg_idx] += 1;
        }
        let visible_htf = &legs[leg_idx].htf_bars[..closed_htf_end[leg_idx]];
        let visible_ltf = &legs[leg_idx].series.bars[..=bar_idx];
        let sync_pos = active_by_leg[leg_idx].as_ref().map(|p| PositionSyncState {
            symbol: p.symbol.clone(),
            direction: p.direction,
            entry_price: p.entry_price,
            stop_loss: p.stop_loss,
            take_profit: p.take_profit,
            opened_at_utc: p.opened_at_utc,
        });

        let strat_decision = legs[leg_idx]
            .strategy
            .on_closed_bar(&FuturesStrategyContext {
                now_utc,
                instrument: inst,
                ltf_bars: visible_ltf,
                htf_bars: visible_htf,
                open_position: sync_pos.as_ref(),
            });

        match strat_decision {
            StrategyDecision::Hold => {}
            StrategyDecision::Exit(_) => {
                if let Some(pos) = active_by_leg[leg_idx].take() {
                    let fill = match pos.direction {
                        Direction::Long => bar.close - slippage,
                        Direction::Short => bar.close + spread + slippage,
                    };
                    let tr = close_leg(pos, inst, fill, now_utc, "strategy_exit");
                    let hold = (tr.exit_time_utc - tr.entry_time_utc).num_seconds().max(0) as u64;
                    comp_state.record_closed_trade(
                        profile,
                        hold,
                        tr.net_pnl_usd,
                        tr.exit_time_utc,
                    )?;
                    balance = round_money(balance + tr.net_pnl_usd);
                    trades.push(tr);
                    legs[leg_idx].strategy.sync_from_position(None);
                }
            }
            StrategyDecision::TrailStopLoss { new_stop_loss } => {
                if let Some(pos) = active_by_leg[leg_idx].as_mut() {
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
                if active_by_leg[leg_idx].is_some() {
                    continue;
                }
                signals_generated += 1;
                if options.entry_fill_mode == EntryFillMode::NextBarOpen {
                    pending_by_leg[leg_idx] = Some(intent);
                    continue;
                }
                let entry_fill = match intent.direction {
                    Direction::Long => bar.close + spread + slippage,
                    Direction::Short => bar.close - slippage,
                };
                let open_positions: Vec<OpenPosition> = active_by_leg
                    .iter()
                    .enumerate()
                    .filter_map(|(i, slot)| {
                        let p = slot.as_ref()?;
                        let risk_pct = if equity > Decimal::ZERO {
                            p.initial_risk_usd / equity
                        } else {
                            Decimal::ONE
                        };
                        Some(OpenPosition {
                            symbol: p.symbol.clone(),
                            base_currency: Currency::USD,
                            quote_currency: Currency::USD,
                            direction: p.direction,
                            risk_pct,
                            correlation_group: Some(legs[i].instrument.correlation_group),
                            micro_equivalent_count: p.micro_eq,
                        })
                    })
                    .collect();

                let live_spec = LiveSymbolSpec {
                    symbol: inst.symbol.clone(),
                    tick_size: inst.tick_size,
                    tick_value: inst.tick_value_usd,
                    contract_size: inst.point_value_usd,
                    volume_min: inst.volume_min,
                    volume_max: inst.volume_max,
                    volume_step: inst.volume_step,
                    stops_level_points: options.stops_level_ticks,
                    digits: inst.digits,
                    bid: bar.close,
                    ask: bar.close + spread,
                    updated_at_utc: now_utc,
                };

                let risk_out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
                    account_id,
                    strategy_id: legs[leg_idx].strategy.id(),
                    profile,
                    compliance: &decision,
                    instrument: inst,
                    live_spec: &live_spec,
                    open_positions: &open_positions,
                    sibling_accounts: &[],
                    trades_today_for_symbol: trades_today_by_leg[leg_idx],
                    closed_balance: balance,
                    effective_equity: equity,
                    direction: intent.direction,
                    entry_price: entry_fill,
                    stop_loss: intent.stop_loss,
                    take_profit: intent.take_profit,
                    max_tick_age_seconds: 60,
                    max_allowed_spread_price: inst.tick_size
                        * Decimal::from(options.max_allowed_spread_ticks),
                    max_contracts_cap: options.max_contracts_cap,
                    stops_level_ticks: options.stops_level_ticks,
                    now_utc,
                })?;

                match risk_out {
                    FuturesRiskGuardOutcome::Approved { ticket, .. } => {
                        let contracts = ticket.contracts_u32().unwrap_or(0);
                        if contracts == 0 {
                            signals_rejected += 1;
                            continue;
                        }
                        signals_approved += 1;
                        let micro_eq = contracts.saturating_mul(inst.micro_equivalent_weight);
                        let comm = -round_money(
                            inst.round_trip_fees_per_contract_usd() * Decimal::from(contracts),
                        );
                        active_by_leg[leg_idx] = Some(OpenLegPos {
                            symbol: inst.symbol.clone(),
                            strategy_id: ticket.strategy_id,
                            direction: ticket.direction,
                            contracts,
                            micro_eq,
                            initial_risk_usd: ticket.actual_risk_usd,
                            entry_price: entry_fill,
                            stop_loss: ticket.stop_loss,
                            take_profit: ticket.take_profit,
                            opened_at_utc: now_utc,
                            commission_usd: comm,
                            last_mark_price: bar.close,
                        });
                        trades_today_by_leg[leg_idx] += 1;
                        let total_micros: u32 = active_by_leg
                            .iter()
                            .filter_map(|s| s.as_ref().map(|p| p.micro_eq))
                            .sum();
                        if total_micros > peak_micro_equivalents_open {
                            peak_micro_equivalents_open = total_micros;
                        }
                    }
                    FuturesRiskGuardOutcome::Rejected { reasons, .. } => {
                        signals_rejected += 1;
                        for r in reasons {
                            if r.to_ascii_lowercase().contains("scaling") {
                                scaling_tier_rejections += 1;
                            }
                            *rejection_reasons.entry(r).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }

    // End-of-backtest forced close across all remaining open legs.
    for (li, slot) in active_by_leg.iter_mut().enumerate() {
        if let Some(pos) = slot.take() {
            let li_inst = legs[li].instrument;
            let li_slip = cost_model.slippage_price(li_inst);
            let fill = match pos.direction {
                Direction::Long => pos.last_mark_price - li_slip,
                Direction::Short => pos.last_mark_price + li_slip,
            };
            let tr = close_leg(pos, li_inst, fill, last_time, "forced_eod_backtest");
            let hold = (tr.exit_time_utc - tr.entry_time_utc).num_seconds().max(0) as u64;
            comp_state.record_closed_trade(profile, hold, tr.net_pnl_usd, tr.exit_time_utc)?;
            balance = round_money(balance + tr.net_pnl_usd);
            trades.push(tr);
        }
    }

    let metrics = compute_metrics(&trades, max_trailing_dd_pct);
    let mut exit_reasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut win_r_sum = Decimal::ZERO;
    let mut win_r_cnt = 0u64;
    let mut loss_r_sum = Decimal::ZERO;
    let mut loss_r_cnt = 0u64;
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

    let ltf_bars: usize = legs.iter().map(|l| l.series.bars.len()).sum();
    let htf_bars: usize = legs.iter().map(|l| l.htf_bars.len()).sum();
    let diagnostics = BacktestDiagnostics {
        ltf_bars,
        htf_bars,
        first_bar_utc: first_time,
        last_bar_utc: last_time,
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

    Ok(FuturesPortfolioResult {
        trades,
        metrics,
        ending_equity: round_money(balance),
        peak_micro_equivalents_open,
        soft_dll_pauses,
        roll_forced_flattens,
        forced_flat_window_exits,
        eod_closes_processed,
        scaling_tier_rejections,
        microscalp_profit_share_pct: comp_state.microscalp_profit_share_pct().round_dp(4),
        microscalp_halt_latched: comp_state.microscalp_halt_latched,
        eval_passed: comp_state.eval_passed,
        breached,
        diagnostics,
    })
}

fn close_leg(
    pos: OpenLegPos,
    inst: &FuturesInstrumentConfig,
    exit_price: Decimal,
    exit_time_utc: DateTime<Utc>,
    reason: &'static str,
) -> TradeRecord {
    let diff = match pos.direction {
        Direction::Long => exit_price - pos.entry_price,
        Direction::Short => pos.entry_price - exit_price,
    };
    let ticks = diff / inst.tick_size;
    let gross_pnl_usd = round_money(ticks * inst.tick_value_usd * Decimal::from(pos.contracts));
    let commission_usd = round_money(pos.commission_usd);
    let net_pnl_usd = round_money(gross_pnl_usd + commission_usd);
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
        swap_usd: Decimal::ZERO,
        net_pnl_usd,
        initial_risk_usd: pos.initial_risk_usd,
        r_multiple,
        exit_reason: reason.to_owned(),
    }
}
