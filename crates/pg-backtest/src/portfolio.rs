//! Chronological multi-symbol portfolio backtester.
//!
//! Shares a single account's balance, floating equity, `AccountComplianceState`,
//! Daily Profit Lock, and 10-currency net exposure caps across all legs simultaneously.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use pg_compliance::{evaluate_compliance, AccountComplianceState, NewsCalendarStatus};
use pg_core::{
    decimal::round_money, Direction, InstrumentConfig, LiveSymbolSpec, OpenPosition,
    PropFirmProfile,
};
use pg_data::{validate_bars, UtcBar};
use pg_risk::{RiskGuard, RiskGuardContext, RiskGuardOutcome};
use pg_strategy::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::cost::CostModel;
use crate::engine::{
    BacktestDiagnostics, BacktestError, BacktestOptions, BacktestResult, EntryFillMode,
};
use crate::fx_rate::QuoteToUsdProvider;
use crate::metrics::{compute_metrics, TradeRecord};

/// One `(instrument, LTF bars, HTF bars, strategy)` leg participating in a portfolio backtest.
pub struct PortfolioLeg<'a> {
    /// Instrument config.
    pub instrument: &'a InstrumentConfig,
    /// Execution-timeframe bars sorted ascending.
    pub ltf_bars: &'a [UtcBar],
    /// Higher-timeframe bars sorted ascending.
    pub htf_bars: &'a [UtcBar],
    /// Strategy instance owning this leg.
    pub strategy: &'a mut dyn Strategy,
}

#[derive(Debug, Clone)]
struct LegPosition {
    leg_index: usize,
    symbol: String,
    strategy_id: String,
    direction: Direction,
    lot_size: Decimal,
    contract_size: Decimal,
    base_currency: pg_core::Currency,
    quote_currency: pg_core::Currency,
    initial_risk_usd: Decimal,
    entry_price: Decimal,
    stop_loss: Decimal,
    take_profit: Option<Decimal>,
    opened_at_utc: DateTime<Utc>,
    commission_usd: Decimal,
    accrued_swap_usd: Decimal,
    last_rollover_date: NaiveDate,
    entry_quote_to_usd: Decimal,
}

/// Runs a deterministic chronological multi-symbol backtest across `legs`,
/// enforcing shared compliance, Daily Profit Lock, open-position limits, and
/// net currency-exposure caps using exact quote->USD conversion.
pub fn run_portfolio_backtest(
    account_id: &str,
    profile: &PropFirmProfile,
    mut legs: Vec<PortfolioLeg<'_>>,
    cost_model: &CostModel,
    fx_rates: &dyn QuoteToUsdProvider,
    options: &BacktestOptions,
) -> Result<BacktestResult, BacktestError> {
    if legs.is_empty() {
        return Err(BacktestError::InvalidData {
            reason: "portfolio backtest requires at least one leg".to_owned(),
        });
    }

    // Validate all legs upfront and build chronological event index.
    let mut events: Vec<(DateTime<Utc>, usize, usize)> = Vec::new();
    let mut total_ltf = 0usize;
    let mut total_htf = 0usize;
    for (leg_idx, leg) in legs.iter().enumerate() {
        let report = validate_bars(leg.ltf_bars);
        if !report.is_valid {
            return Err(BacktestError::InvalidData {
                reason: format!(
                    "{} critical issue(s) in LTF dataset for '{}'",
                    report.critical_issues.len(),
                    leg.instrument.symbol
                ),
            });
        }
        total_ltf += leg.ltf_bars.len();
        total_htf += leg.htf_bars.len();
        for (bar_idx, bar) in leg.ltf_bars.iter().enumerate() {
            events.push((bar.close_time_utc(), leg_idx, bar_idx));
        }
    }
    events.sort_by_key(|(ts, leg_idx, bar_idx)| (*ts, *leg_idx, *bar_idx));

    let first_time = events[0].0;
    let last_time = events[events.len() - 1].0;
    let mut comp_state = AccountComplianceState::new(account_id, profile, first_time)?;
    let mut balance = profile.initial_balance;
    let mut max_trailing_dd_pct = Decimal::ZERO;
    let mut active_by_leg: Vec<Option<LegPosition>> = vec![None; legs.len()];
    let mut pending_by_leg: Vec<Option<StrategyEntryIntent>> = vec![None; legs.len()];
    let mut last_close_by_leg: Vec<Option<Decimal>> = vec![None; legs.len()];
    let mut htf_cursor: Vec<usize> = vec![0; legs.len()];
    let mut trades_today_by_leg: Vec<u32> = vec![0; legs.len()];
    let mut last_trade_date = comp_state.last_trade_date;
    let mut trades: Vec<TradeRecord> = Vec::new();
    let mut signals_generated = 0usize;
    let mut signals_approved = 0usize;
    let mut signals_rejected = 0usize;
    let mut emergency_flattens = 0usize;
    let mut rejection_reasons: BTreeMap<String, usize> = BTreeMap::new();

    for (now_utc, leg_idx, bar_idx) in events {
        let rollover_date = CostModel::fx_rollover_date_ny(now_utc);
        let (bar, spread, slippage, inst_clone) = {
            let leg = &legs[leg_idx];
            let b = &leg.ltf_bars[bar_idx];
            (
                b.clone(),
                cost_model.spread_price(leg.instrument, b.spread_points, b.session),
                cost_model.slippage_price(leg.instrument),
                leg.instrument.clone(),
            )
        };
        last_close_by_leg[leg_idx] = Some(bar.close);
        let quote_to_usd = fx_rates.quote_to_usd(inst_clone.quote_currency, now_utc)?;

        // 0. Fill any queued NextBarOpen entry for this leg at `bar.open` (before SL/TP wick check).
        if let Some(intent) = pending_by_leg[leg_idx].take() {
            if active_by_leg[leg_idx].is_none() {
                let mut open_floating = Decimal::ZERO;
                for pos in active_by_leg.iter().flatten() {
                    let mark = last_close_by_leg[pos.leg_index].unwrap_or(pos.entry_price);
                    let q_rate = fx_rates
                        .quote_to_usd(pos.quote_currency, bar.open_time_utc)
                        .unwrap_or(pos.entry_quote_to_usd);
                    open_floating += mark_to_market_usd(pos, mark, q_rate);
                }
                let open_equity = balance + open_floating;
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
                let mut open_dec = evaluate_compliance(
                    profile,
                    &mut comp_state,
                    balance,
                    open_equity,
                    bar.open_time_utc,
                    Some((inst_clone.base_currency, inst_clone.quote_currency)),
                    &open_cal,
                )?;
                if comp_state.last_trade_date != last_trade_date {
                    trades_today_by_leg.fill(0);
                    last_trade_date = comp_state.last_trade_date;
                }
                if !options.enforce_compliance_halt {
                    open_dec.can_open_new_entry = true;
                    open_dec.risk_multiplier = Decimal::ONE;
                    open_dec.should_emergency_flatten = false;
                    open_dec.block_reasons.clear();
                }
                let entry_fill = match intent.direction {
                    Direction::Long => bar.open + spread + slippage,
                    Direction::Short => bar.open - slippage,
                };
                let sl_valid = match intent.direction {
                    Direction::Long => intent.stop_loss < entry_fill,
                    Direction::Short => intent.stop_loss > entry_fill,
                };
                if sl_valid {
                    let q_open = fx_rates
                        .quote_to_usd(inst_clone.quote_currency, bar.open_time_utc)
                        .unwrap_or(quote_to_usd);
                    let tick_value = (inst_clone.contract_size * inst_clone.tick_size * q_open)
                        .max(dec!(0.0001));
                    let live_spec = LiveSymbolSpec {
                        symbol: inst_clone.symbol.clone(),
                        tick_size: inst_clone.tick_size,
                        tick_value,
                        contract_size: inst_clone.contract_size,
                        volume_min: inst_clone.volume_min,
                        volume_max: inst_clone.volume_max,
                        volume_step: inst_clone.volume_step,
                        stops_level_points: 10,
                        digits: inst_clone.digits,
                        bid: bar.open,
                        ask: bar.open + spread,
                        updated_at_utc: bar.open_time_utc,
                    };
                    let open_positions: Vec<OpenPosition> = active_by_leg
                        .iter()
                        .flatten()
                        .map(|p| {
                            let risk_pct = if open_equity > Decimal::ZERO {
                                (p.initial_risk_usd / open_equity).round_dp(6)
                            } else {
                                Decimal::ZERO
                            };
                            OpenPosition {
                                symbol: p.symbol.clone(),
                                base_currency: p.base_currency,
                                quote_currency: p.quote_currency,
                                direction: p.direction,
                                risk_pct,
                                correlation_group: None,
                                micro_equivalent_count: 0,
                            }
                        })
                        .collect();
                    let risk_out = RiskGuard::evaluate_entry(&RiskGuardContext {
                        account_id,
                        strategy_id: legs[leg_idx].strategy.id(),
                        profile,
                        compliance: &open_dec,
                        instrument: &inst_clone,
                        live_spec: &live_spec,
                        open_positions: &open_positions,
                        trades_today_for_symbol: trades_today_by_leg[leg_idx],
                        effective_equity: open_equity.max(profile.initial_balance * dec!(0.10)),
                        direction: intent.direction,
                        entry_price: entry_fill,
                        stop_loss: intent.stop_loss,
                        take_profit: intent.take_profit,
                        max_tick_age_seconds: 60,
                        max_allowed_spread_price: inst_clone.pip_size
                            * options.max_allowed_spread_pips,
                        max_lot_cap: options.max_lot_cap,
                        now_utc: bar.open_time_utc,
                    })?;
                    match risk_out {
                        RiskGuardOutcome::Approved { ticket, .. } => {
                            signals_approved += 1;
                            let comm = cost_model
                                .commission_round_trip_usd(&inst_clone, ticket.final_lot_size);
                            active_by_leg[leg_idx] = Some(LegPosition {
                                leg_index: leg_idx,
                                symbol: ticket.symbol,
                                strategy_id: ticket.strategy_id,
                                direction: ticket.direction,
                                lot_size: ticket.final_lot_size,
                                contract_size: inst_clone.contract_size,
                                base_currency: inst_clone.base_currency,
                                quote_currency: inst_clone.quote_currency,
                                initial_risk_usd: ticket.actual_risk_usd,
                                entry_price: entry_fill,
                                stop_loss: ticket.stop_loss,
                                take_profit: ticket.take_profit,
                                opened_at_utc: bar.open_time_utc,
                                commission_usd: comm,
                                accrued_swap_usd: Decimal::ZERO,
                                last_rollover_date: rollover_date,
                                entry_quote_to_usd: q_open,
                            });
                            trades_today_by_leg[leg_idx] += 1;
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
        if let Some(pos) = active_by_leg[leg_idx].as_mut() {
            if rollover_date > pos.last_rollover_date {
                let swap = cost_model.overnight_swap_for_session_usd(
                    &inst_clone,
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
        if let Some(pos) = active_by_leg[leg_idx].as_ref() {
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
            if let Some(pos) = active_by_leg[leg_idx].take() {
                let trade = close_leg_position(pos, fill_price, quote_to_usd, now_utc, reason);
                balance += trade.net_pnl_usd;
                trades.push(trade);
                legs[leg_idx].strategy.sync_from_position(None);
            }
        }

        // 3. Portfolio worst-case intrabar floating equity & authoritative compliance check.
        let mut floating = Decimal::ZERO;
        for pos in active_by_leg.iter().flatten() {
            let mark = if pos.leg_index == leg_idx {
                match pos.direction {
                    Direction::Long => bar.low,
                    Direction::Short => bar.high + spread,
                }
            } else {
                last_close_by_leg[pos.leg_index].unwrap_or(pos.entry_price)
            };
            let q_rate = fx_rates
                .quote_to_usd(pos.quote_currency, now_utc)
                .unwrap_or(pos.entry_quote_to_usd);
            floating += mark_to_market_usd(pos, mark, q_rate);
        }
        let equity = balance + floating;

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
            equity,
            now_utc,
            Some((inst_clone.base_currency, inst_clone.quote_currency)),
            &calendar,
        )?;
        if comp_state.last_trade_date != last_trade_date {
            trades_today_by_leg.fill(0);
            last_trade_date = comp_state.last_trade_date;
        }
        if decision.overall_dd_used_pct > max_trailing_dd_pct {
            max_trailing_dd_pct = decision.overall_dd_used_pct;
        }

        if options.enforce_compliance_halt && decision.should_emergency_flatten {
            pending_by_leg.fill(None);
            for slot in &mut active_by_leg {
                if let Some(pos) = slot.take() {
                    emergency_flattens += 1;
                    let li = pos.leg_index;
                    let mark = last_close_by_leg[li].unwrap_or(pos.entry_price);
                    let slp = cost_model.slippage_price(legs[li].instrument);
                    let spr = if li == leg_idx { spread } else { Decimal::ZERO };
                    let fill = match pos.direction {
                        Direction::Long => mark - slp,
                        Direction::Short => mark + spr + slp,
                    };
                    let q_rate = fx_rates
                        .quote_to_usd(pos.quote_currency, now_utc)
                        .unwrap_or(pos.entry_quote_to_usd);
                    let trade = close_leg_position(pos, fill, q_rate, now_utc, "emergency_flatten");
                    balance += trade.net_pnl_usd;
                    trades.push(trade);
                    legs[li].strategy.sync_from_position(None);
                }
            }
            continue;
        }

        // 4. Advance closed-HTF cursor strictly (zero lookahead).
        let leg = &mut legs[leg_idx];
        while htf_cursor[leg_idx] < leg.htf_bars.len()
            && leg.htf_bars[htf_cursor[leg_idx]].is_closed_at(now_utc)
        {
            htf_cursor[leg_idx] += 1;
        }
        let visible_htf = &leg.htf_bars[..htf_cursor[leg_idx]];
        let visible_ltf = &leg.ltf_bars[..=bar_idx];
        let sync_pos = active_by_leg[leg_idx].as_ref().map(|p| PositionSyncState {
            symbol: p.symbol.clone(),
            direction: p.direction,
            entry_price: p.entry_price,
            stop_loss: p.stop_loss,
            take_profit: p.take_profit,
            opened_at_utc: p.opened_at_utc,
        });

        let strat_decision = leg.strategy.on_closed_bar(&StrategyContext {
            now_utc,
            instrument: leg.instrument,
            ltf_bars: visible_ltf,
            htf_bars: visible_htf,
            open_position: sync_pos.as_ref(),
        });

        match strat_decision {
            StrategyDecision::Hold => {}
            StrategyDecision::Exit(_reason) => {
                if let Some(pos) = active_by_leg[leg_idx].take() {
                    let fill = match pos.direction {
                        Direction::Long => bar.close - slippage,
                        Direction::Short => bar.close + spread + slippage,
                    };
                    let trade = close_leg_position(pos, fill, quote_to_usd, now_utc, "eod_flat");
                    balance += trade.net_pnl_usd;
                    trades.push(trade);
                    leg.strategy.sync_from_position(None);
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
                if active_by_leg[leg_idx].is_some() || pending_by_leg[leg_idx].is_some() {
                    continue;
                }
                if let Some(min_t) = options.min_entry_time_utc {
                    if now_utc < min_t {
                        continue;
                    }
                }
                signals_generated += 1;
                if options.entry_fill_mode == EntryFillMode::NextBarOpen {
                    pending_by_leg[leg_idx] = Some(intent);
                    continue;
                }
                let tick_value =
                    (leg.instrument.contract_size * leg.instrument.tick_size * quote_to_usd)
                        .max(dec!(0.0001));
                let live_spec = LiveSymbolSpec {
                    symbol: leg.instrument.symbol.clone(),
                    tick_size: leg.instrument.tick_size,
                    tick_value,
                    contract_size: leg.instrument.contract_size,
                    volume_min: leg.instrument.volume_min,
                    volume_max: leg.instrument.volume_max,
                    volume_step: leg.instrument.volume_step,
                    stops_level_points: 10,
                    digits: leg.instrument.digits,
                    bid: bar.close,
                    ask: bar.close + spread,
                    updated_at_utc: now_utc,
                };
                let entry_fill = match intent.direction {
                    Direction::Long => bar.close + spread + slippage,
                    Direction::Short => bar.close - slippage,
                };

                // Build current portfolio open positions for exact currency-exposure check.
                let open_positions: Vec<OpenPosition> = active_by_leg
                    .iter()
                    .flatten()
                    .map(|p| {
                        let risk_pct = if equity > Decimal::ZERO {
                            (p.initial_risk_usd / equity).round_dp(6)
                        } else {
                            Decimal::ZERO
                        };
                        OpenPosition {
                            symbol: p.symbol.clone(),
                            base_currency: p.base_currency,
                            quote_currency: p.quote_currency,
                            direction: p.direction,
                            risk_pct,
                            correlation_group: None,
                            micro_equivalent_count: 0,
                        }
                    })
                    .collect();

                // In research-only raw-expectancy mode, pass a cleared entry halt decision
                // while keeping all sizing/spread/exposure guards intact.
                let mut guard_compliance = decision.clone();
                if !options.enforce_compliance_halt {
                    guard_compliance.can_open_new_entry = true;
                    guard_compliance.risk_multiplier = Decimal::ONE;
                    guard_compliance.should_emergency_flatten = false;
                    guard_compliance.block_reasons.clear();
                }

                let risk_out = RiskGuard::evaluate_entry(&RiskGuardContext {
                    account_id,
                    strategy_id: leg.strategy.id(),
                    profile,
                    compliance: &guard_compliance,
                    instrument: leg.instrument,
                    live_spec: &live_spec,
                    open_positions: &open_positions,
                    trades_today_for_symbol: trades_today_by_leg[leg_idx],
                    effective_equity: equity.max(profile.initial_balance * dec!(0.10)),
                    direction: intent.direction,
                    entry_price: entry_fill,
                    stop_loss: intent.stop_loss,
                    take_profit: intent.take_profit,
                    max_tick_age_seconds: 60,
                    max_allowed_spread_price: leg.instrument.pip_size
                        * options.max_allowed_spread_pips,
                    max_lot_cap: options.max_lot_cap,
                    now_utc,
                })?;

                match risk_out {
                    RiskGuardOutcome::Approved { ticket, .. } => {
                        signals_approved += 1;
                        let comm = cost_model
                            .commission_round_trip_usd(leg.instrument, ticket.final_lot_size);
                        active_by_leg[leg_idx] = Some(LegPosition {
                            leg_index: leg_idx,
                            symbol: ticket.symbol,
                            strategy_id: ticket.strategy_id,
                            direction: ticket.direction,
                            lot_size: ticket.final_lot_size,
                            contract_size: leg.instrument.contract_size,
                            base_currency: leg.instrument.base_currency,
                            quote_currency: leg.instrument.quote_currency,
                            initial_risk_usd: ticket.actual_risk_usd,
                            entry_price: entry_fill,
                            stop_loss: ticket.stop_loss,
                            take_profit: ticket.take_profit,
                            opened_at_utc: now_utc,
                            commission_usd: comm,
                            accrued_swap_usd: Decimal::ZERO,
                            last_rollover_date: rollover_date,
                            entry_quote_to_usd: quote_to_usd,
                        });
                        trades_today_by_leg[leg_idx] += 1;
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

    // Mandatory end-of-backtest force-close so open positions are NEVER dropped.
    for slot in &mut active_by_leg {
        if let Some(pos) = slot.take() {
            let li = pos.leg_index;
            if let Some(last_bar) = legs[li].ltf_bars.last() {
                let spr = cost_model.spread_price(
                    legs[li].instrument,
                    last_bar.spread_points,
                    last_bar.session,
                );
                let slp = cost_model.slippage_price(legs[li].instrument);
                let fill = match pos.direction {
                    Direction::Long => last_bar.close - slp,
                    Direction::Short => last_bar.close + spr + slp,
                };
                let q_rate = fx_rates
                    .quote_to_usd(pos.quote_currency, last_bar.close_time_utc())
                    .unwrap_or(pos.entry_quote_to_usd);
                let trade = close_leg_position(
                    pos,
                    fill,
                    q_rate,
                    last_bar.close_time_utc(),
                    "forced_eod_backtest",
                );
                balance += trade.net_pnl_usd;
                trades.push(trade);
            }
        }
    }

    trades.sort_by_key(|t| (t.exit_time_utc, t.symbol.clone()));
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

    Ok(BacktestResult {
        diagnostics: BacktestDiagnostics {
            ltf_bars: total_ltf,
            htf_bars: total_htf,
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
            news_unfiltered: profile.news_blackout_enabled && options.historical_news.is_none(),
        },
        trades,
        metrics,
        ending_equity: round_money(balance),
        research_only: !options.enforce_compliance_halt,
    })
}

fn mark_to_market_usd(pos: &LegPosition, price: Decimal, quote_to_usd: Decimal) -> Decimal {
    let diff = match pos.direction {
        Direction::Long => price - pos.entry_price,
        Direction::Short => pos.entry_price - price,
    };
    diff * pos.lot_size * pos.contract_size * quote_to_usd
}

fn close_leg_position(
    pos: LegPosition,
    exit_price: Decimal,
    quote_to_usd: Decimal,
    exit_time_utc: DateTime<Utc>,
    reason: &'static str,
) -> TradeRecord {
    let gross_pnl_usd = round_money(mark_to_market_usd(&pos, exit_price, quote_to_usd));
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use pg_data::Timeframe;
    use pg_strategy::StrategyEntryIntent;
    use std::path::PathBuf;

    use super::*;
    use crate::fx_rate::StaticQuoteRates;

    struct OneShotLongStrategy {
        fired: bool,
        entry: Decimal,
        sl: Decimal,
        tp: Decimal,
    }
    impl Strategy for OneShotLongStrategy {
        fn id(&self) -> &'static str {
            "oneshot_long"
        }
        fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
            if self.fired {
                return StrategyDecision::Hold;
            }
            self.fired = true;
            StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: self.entry,
                stop_loss: self.sl,
                take_profit: Some(self.tp),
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

    fn load_inst(sym: &str) -> InstrumentConfig {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/instruments/{sym}.toml"));
        InstrumentConfig::from_toml_file(&p).unwrap()
    }

    #[test]
    fn jpy_pair_applies_quote_to_usd_in_sizing_and_pnl() {
        let inst = load_inst("USDJPY");
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2026, 6, 15, 9, 15, 0).unwrap();
        let bars = vec![
            UtcBar::new(
                "USDJPY".to_owned(),
                Timeframe::M15,
                t0,
                dec!(150.000),
                dec!(150.050),
                dec!(149.950),
                dec!(150.000),
                100,
                5,
            ),
            UtcBar::new(
                "USDJPY".to_owned(),
                Timeframe::M15,
                t1,
                dec!(150.000),
                dec!(150.600),
                dec!(149.990),
                dec!(150.500),
                100,
                5,
            ),
        ];
        let mut rates = StaticQuoteRates::new();
        rates.insert(pg_core::Currency::JPY, dec!(1) / dec!(150));

        let mut strat = OneShotLongStrategy {
            fired: false,
            entry: dec!(150.000),
            sl: dec!(149.700),
            tp: dec!(150.500),
        };
        let res = run_portfolio_backtest(
            "test_jpy",
            &load_fp(),
            vec![PortfolioLeg {
                instrument: &inst,
                ltf_bars: &bars,
                htf_bars: &bars,
                strategy: &mut strat,
            }],
            &CostModel::default(),
            &rates,
            &BacktestOptions::default(),
        )
        .unwrap();

        assert_eq!(res.trades.len(), 1);
        // With $62.50 risk (0.25% of $25K) and ~0.300 SL at 150 USDJPY (~$200/lot),
        // lot size must be ~0.30 lots, NOT 0.00 (which happens if JPY is treated as USD!).
        assert!(res.trades[0].lot_size >= dec!(0.20));
        assert!(res.trades[0].net_pnl_usd > Decimal::ZERO);
    }

    #[test]
    fn missing_fx_rate_fails_closed() {
        let inst = load_inst("EURGBP");
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let bars = vec![UtcBar::new(
            "EURGBP".to_owned(),
            Timeframe::M15,
            t0,
            dec!(0.85000),
            dec!(0.85100),
            dec!(0.84900),
            dec!(0.85050),
            100,
            5,
        )];
        let mut strat = OneShotLongStrategy {
            fired: false,
            entry: dec!(0.85050),
            sl: dec!(0.84850),
            tp: dec!(0.85450),
        };
        let err = run_portfolio_backtest(
            "test_eurgbp",
            &load_fp(),
            vec![PortfolioLeg {
                instrument: &inst,
                ltf_bars: &bars,
                htf_bars: &bars,
                strategy: &mut strat,
            }],
            &CostModel::default(),
            &StaticQuoteRates::usd_only(),
            &BacktestOptions::default(),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            BacktestError::MissingFxRate {
                currency: pg_core::Currency::GBP,
                ..
            }
        ));
    }
}
