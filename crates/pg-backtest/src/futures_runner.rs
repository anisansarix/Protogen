//! High-level CME futures backtest, purged walk-forward, Lucid Monte Carlo,
//! and promotion-gate runner shared by the `pg-backtest` CLI and callers.

use std::collections::BTreeMap;

use chrono::Datelike;
use pg_core::{Direction, FuturesInstrumentConfig, ProgramType, PropFirmProfile};
use pg_data::{FuturesBarSeries, Timeframe, UtcBar};
use pg_strategy::{
    FuturesStrategy, GoldNyPullbackStrategy, NyOrbTrendStrategy, VwapPrevDayFadeStrategy,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::engine::BacktestError;
use crate::futures_cost::FuturesCostModel;
use crate::futures_engine::{run_futures_backtest, FuturesBacktestOptions, FuturesBacktestResult};
use crate::gate::{
    evaluate_promotion_gate, PromotionGateInput, PromotionGateOutcome, LUCID_FUTURES_MAX_DD_CAP_PCT,
};
use crate::metrics::{compute_metrics, BacktestMetrics, TradeRecord};
use crate::monte_carlo::{simulate_lucid_survival, MonteCarloConfig, MonteCarloResult};
use crate::walk_forward::{build_walk_forward_folds, WalkForwardConfig};

/// Built-in CME futures strategies supported by the runner and CLI.
pub const BUILTIN_FUTURES_STRATEGIES: &[(&str, &str)] = &[
    (
        "ny_orb_trend",
        "NY Opening Range Breakout + HTF trend filter (MES/MNQ)",
    ),
    (
        "vwap_prevday_fade",
        "Session VWAP / Prior-Day High-Low fade with rejection wick",
    ),
    (
        "gold_ny_pullback",
        "COMEX Gold NY-session momentum pullback reclaim (MGC)",
    ),
];

/// Loaded continuous futures dataset for a single root symbol.
pub struct LoadedFuturesData {
    /// Futures instrument contract specification.
    pub instrument: FuturesInstrumentConfig,
    /// Execution-timeframe continuous series (`M5` or `M15`, UTC ascending).
    pub ltf_series: FuturesBarSeries,
    /// Higher-timeframe bars (`H1`, UTC ascending).
    pub htf_bars: Vec<UtcBar>,
}

/// Complete structured report produced by [`run_futures_evaluation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesEvaluationReport {
    /// Runner mode identifier (`"futures"`).
    pub mode: String,
    /// Prop-firm profile identifier used for evaluation.
    pub profile_id: String,
    /// Program type (`"futures_eval"` or `"futures_funded"`).
    pub program_type: String,
    /// Strategy identifier.
    pub strategy_id: String,
    /// Root symbols included in this evaluation.
    pub symbols: Vec<String>,
    /// Primary execution timeframe label (`"M5"` or `"M15"`).
    pub timeframe: String,
    /// Data source description (honestly distinguishes file vs synthetic sources).
    pub data_source: String,
    /// Always `false` when compliance halts are enforced.
    pub research_only: bool,
    /// Baseline cost (`1.0x`) aggregated metrics across symbols.
    pub baseline_metrics: BacktestMetrics,
    /// Stressed cost (`1.5x`) aggregated metrics across symbols.
    pub stress_15x_metrics: BacktestMetrics,
    /// Summed ending equity delta applied to initial balance (single-symbol exact equity).
    pub ending_equity_usd: Decimal,
    /// Total signals generated in baseline runs.
    pub signals_generated: usize,
    /// Total signals approved in baseline runs.
    pub signals_approved: usize,
    /// Total signals rejected in baseline runs.
    pub signals_rejected: usize,
    /// Peak account-lifetime `<= 5s` microscalp profit share across symbols.
    pub microscalp_profit_share_pct: Decimal,
    /// Whether any symbol tripped the sticky anti-microscalping halt latch.
    pub microscalp_halt_latched: bool,
    /// Total simulated firm-rule breaches across baseline, stress, and OOS runs.
    pub simulated_breaches: usize,
    /// Total sessions paused by soft DLL without breaching overall MLL.
    pub soft_dll_pauses: usize,
    /// Total forced flattens executed on underlying contract roll boundaries.
    pub roll_flattens: usize,
    /// Total forced flattens executed on `16:40 ET` / session close windows.
    pub eod_flat_count: usize,
    /// Total `17:00 ET` EOD close transitions processed across symbols.
    pub eod_closes_processed: usize,
    /// Total entry rejections caused by profit-gated scaling tier caps.
    pub scaling_tier_rejections: usize,
    /// Peak simultaneous micro-equivalents opened during baseline runs.
    pub peak_micro_equivalents_open: u32,
    /// Whether every baseline symbol run reached Eval profit target.
    pub eval_passed: bool,
    /// Eval pass rate fraction (`[0, 1]`) for `FuturesEval` profiles (`None` for funded).
    pub eval_pass_rate: Option<Decimal>,
    /// Monte Carlo payout/pass survival fraction (`[0, 1]`) when MC is requested.
    pub payout_survival_pct: Option<Decimal>,
    /// Walk-forward out-of-sample aggregated metrics (when requested).
    pub walk_forward_oos_metrics: Option<BacktestMetrics>,
    /// Number of walk-forward folds executed across symbols.
    pub walk_forward_folds: usize,
    /// Lucid Monte Carlo survival result (when requested).
    pub monte_carlo: Option<MonteCarloResult>,
    /// Hard `DEMO_APPROVED` promotion gate outcome.
    pub promotion_gate: PromotionGateOutcome,
    /// Honest description of how `walk_forward_oos_metrics` was produced.
    /// Currently `"fixed_param_rolling_slices"` (no parameter fitting) or `"none"`.
    #[serde(default)]
    pub validation_mode: String,
    /// Whether account state resets per slice (`"reset_per_slice"`) or carries over.
    #[serde(default)]
    pub slice_account_state: String,
    /// Number of pre-slice indicator warm-up bars prepended to each rolling slice.
    #[serde(default)]
    pub warmup_bars: usize,
    /// `true` when multi-symbol futures legs shared ONE account balance, scaling cap,
    /// anti-hedging book, and EOD MLL / soft-DLL state.
    #[serde(default)]
    pub shared_account_portfolio: bool,
    /// Per-symbol baseline metrics breakdown.
    #[serde(default)]
    pub by_symbol: BTreeMap<String, BacktestMetrics>,
    /// Long-only vs Short-only baseline metrics breakdown.
    #[serde(default)]
    pub by_direction: BTreeMap<String, BacktestMetrics>,
}

/// Built-in futures strategy factory shared by CLI and future callers.
#[must_use]
pub fn build_builtin_futures_strategy(strategy_id: &str) -> Option<Box<dyn FuturesStrategy>> {
    match strategy_id {
        "ny_orb_trend" => Some(Box::new(NyOrbTrendStrategy::default())),
        "vwap_prevday_fade" => Some(Box::new(VwapPrevDayFadeStrategy::default())),
        "gold_ny_pullback" => Some(Box::new(GoldNyPullbackStrategy::default())),
        _ => None,
    }
}

/// Filters a continuous [`FuturesBarSeries`] by inclusive UTC calendar year bounds,
/// keeping `contract_symbols` aligned and recomputing `roll_indices`.
#[must_use]
pub fn filter_futures_series_by_year(
    series: &FuturesBarSeries,
    start_year: Option<i32>,
    end_year: Option<i32>,
) -> FuturesBarSeries {
    if start_year.is_none() && end_year.is_none() {
        return series.clone();
    }
    let mut bars = Vec::new();
    let mut contract_symbols = Vec::new();
    let mut roll_indices = Vec::new();

    for (bar, contract) in series.bars.iter().zip(series.contract_symbols.iter()) {
        let y = bar.open_time_utc.year();
        let after_start = start_year.map_or(true, |sy| y >= sy);
        let before_end = end_year.map_or(true, |ey| y <= ey);
        if after_start && before_end {
            if let Some(prev) = contract_symbols.last() {
                if prev != contract {
                    roll_indices.push(bars.len());
                }
            }
            bars.push(bar.clone());
            contract_symbols.push(contract.clone());
        }
    }

    FuturesBarSeries {
        root_symbol: series.root_symbol.clone(),
        bars,
        roll_indices,
        contract_symbols,
    }
}

/// Slices a continuous [`FuturesBarSeries`] to `[start, end)` while keeping
/// `contract_symbols` aligned and recomputing `roll_indices`.
fn slice_futures_series(series: &FuturesBarSeries, start: usize, end: usize) -> FuturesBarSeries {
    let clamped_end = end.min(series.bars.len());
    let clamped_start = start.min(clamped_end);
    let bars = series.bars[clamped_start..clamped_end].to_vec();
    let contract_symbols = series.contract_symbols[clamped_start..clamped_end].to_vec();
    let mut roll_indices = Vec::new();
    for idx in 1..contract_symbols.len() {
        if contract_symbols[idx] != contract_symbols[idx - 1] {
            roll_indices.push(idx);
        }
    }
    FuturesBarSeries {
        root_symbol: series.root_symbol.clone(),
        bars,
        roll_indices,
        contract_symbols,
    }
}

/// Runs a complete CME futures evaluation across one or more continuous datasets:
/// `1.0x` baseline, `1.5x` cost stress, optional purged walk-forward OOS,
/// optional Lucid Monte Carlo survival, and the hard `DEMO_APPROVED` gate.
#[allow(clippy::too_many_arguments)]
pub fn run_futures_evaluation(
    strategy_id: &str,
    profile: &PropFirmProfile,
    datasets: &[LoadedFuturesData],
    timeframe: Timeframe,
    options: &FuturesBacktestOptions,
    wf_cfg: Option<WalkForwardConfig>,
    mc_cfg: Option<MonteCarloConfig>,
    data_source: &str,
) -> Result<FuturesEvaluationReport, BacktestError> {
    if !matches!(
        profile.program_type,
        ProgramType::FuturesEval | ProgramType::FuturesFunded
    ) {
        return Err(BacktestError::InvalidData {
            reason: format!(
                "profile '{}' has program_type {:?}; expected futures_eval or futures_funded",
                profile.id, profile.program_type
            ),
        });
    }
    if datasets.is_empty() {
        return Err(BacktestError::InvalidData {
            reason: "at least one futures symbol dataset is required".to_owned(),
        });
    }
    if build_builtin_futures_strategy(strategy_id).is_none() {
        return Err(BacktestError::InvalidData {
            reason: format!("unknown futures strategy '{strategy_id}'"),
        });
    }

    let base_cost = FuturesCostModel::default();
    let stress_cost = base_cost.stressed_15x();

    let mut base_trades: Vec<TradeRecord> = Vec::new();
    let mut stress_trades: Vec<TradeRecord> = Vec::new();
    let mut base_max_dd = Decimal::ZERO;
    let mut stress_max_dd = Decimal::ZERO;
    let mut net_pnl_sum = Decimal::ZERO;

    let mut signals_generated = 0usize;
    let mut signals_approved = 0usize;
    let mut signals_rejected = 0usize;
    let mut microscalp_profit_share_pct = Decimal::ZERO;
    let mut microscalp_halt_latched = false;
    let mut simulated_breaches = 0usize;
    let mut soft_dll_pauses = 0usize;
    let mut roll_flattens = 0usize;
    let mut eod_flat_count = 0usize;
    let mut eod_closes_processed = 0usize;
    let mut scaling_tier_rejections = 0usize;
    let mut peak_micro_equivalents_open = 0u32;
    let mut all_eval_passed = true;

    let mut by_symbol: BTreeMap<String, BacktestMetrics> = BTreeMap::new();
    let mut dir_groups: BTreeMap<String, Vec<TradeRecord>> = BTreeMap::new();
    let shared_account_portfolio = datasets.len() > 1;

    if shared_account_portfolio {
        let base_res = run_shared_portfolio(
            strategy_id,
            profile,
            datasets,
            &base_cost,
            options,
            "portfolio_base",
        )?;
        let stress_res = run_shared_portfolio(
            strategy_id,
            profile,
            datasets,
            &stress_cost,
            options,
            "portfolio_stress",
        )?;
        base_max_dd = base_res.metrics.max_trailing_dd_pct;
        stress_max_dd = stress_res.metrics.max_trailing_dd_pct;
        net_pnl_sum = base_res.ending_equity - profile.initial_balance;
        signals_generated = base_res.diagnostics.signals_generated;
        signals_approved = base_res.diagnostics.signals_approved;
        signals_rejected = base_res.diagnostics.signals_rejected;
        microscalp_profit_share_pct = base_res.microscalp_profit_share_pct;
        microscalp_halt_latched = base_res.microscalp_halt_latched;
        simulated_breaches = usize::from(base_res.breached) + usize::from(stress_res.breached);
        soft_dll_pauses = base_res.soft_dll_pauses;
        roll_flattens = base_res.roll_forced_flattens;
        eod_flat_count = base_res.forced_flat_window_exits;
        eod_closes_processed = base_res.eod_closes_processed;
        scaling_tier_rejections = base_res.scaling_tier_rejections;
        peak_micro_equivalents_open = base_res.peak_micro_equivalents_open;
        all_eval_passed = base_res.eval_passed;

        let mut sym_groups: BTreeMap<String, Vec<TradeRecord>> = BTreeMap::new();
        for tr in &base_res.trades {
            sym_groups
                .entry(tr.symbol.clone())
                .or_default()
                .push(tr.clone());
            let d_key = match tr.direction {
                Direction::Long => "long",
                Direction::Short => "short",
            };
            dir_groups
                .entry(d_key.to_owned())
                .or_default()
                .push(tr.clone());
        }
        for (k, ts) in sym_groups {
            by_symbol.insert(k, compute_metrics(&ts, Decimal::ZERO));
        }
        base_trades = base_res.trades;
        stress_trades = stress_res.trades;
    } else {
        for ds in datasets {
            let base_res = run_one_symbol(strategy_id, profile, ds, &base_cost, options, "base")?;
            let stress_res =
                run_one_symbol(strategy_id, profile, ds, &stress_cost, options, "stress")?;

            if base_res.metrics.max_trailing_dd_pct > base_max_dd {
                base_max_dd = base_res.metrics.max_trailing_dd_pct;
            }
            if stress_res.metrics.max_trailing_dd_pct > stress_max_dd {
                stress_max_dd = stress_res.metrics.max_trailing_dd_pct;
            }
            net_pnl_sum += base_res.ending_equity - profile.initial_balance;
            signals_generated += base_res.diagnostics.signals_generated;
            signals_approved += base_res.diagnostics.signals_approved;
            signals_rejected += base_res.diagnostics.signals_rejected;
            if base_res.microscalp_profit_share_pct > microscalp_profit_share_pct {
                microscalp_profit_share_pct = base_res.microscalp_profit_share_pct;
            }
            microscalp_halt_latched |= base_res.microscalp_halt_latched;
            simulated_breaches += usize::from(base_res.breached) + usize::from(stress_res.breached);
            soft_dll_pauses += base_res.soft_dll_pauses;
            roll_flattens += base_res.roll_forced_flattens;
            eod_flat_count += base_res.forced_flat_window_exits;
            eod_closes_processed += base_res.eod_closes_processed;
            scaling_tier_rejections += base_res.scaling_tier_rejections;
            if base_res.peak_micro_equivalents_open > peak_micro_equivalents_open {
                peak_micro_equivalents_open = base_res.peak_micro_equivalents_open;
            }
            all_eval_passed &= base_res.eval_passed;

            by_symbol.insert(ds.instrument.symbol.clone(), base_res.metrics.clone());
            for tr in &base_res.trades {
                let d_key = match tr.direction {
                    Direction::Long => "long",
                    Direction::Short => "short",
                };
                dir_groups
                    .entry(d_key.to_owned())
                    .or_default()
                    .push(tr.clone());
            }
            base_trades.extend(base_res.trades);
            stress_trades.extend(stress_res.trades);
        }
    }

    let baseline_metrics = compute_metrics(&base_trades, base_max_dd);
    let stress_15x_metrics = compute_metrics(&stress_trades, stress_max_dd);
    let by_direction = dir_groups
        .into_iter()
        .map(|(k, ts)| (k, compute_metrics(&ts, Decimal::ZERO)))
        .collect();

    // Optional fixed-parameter rolling-slice evaluation with leak-free indicator warm-up.
    // NOTE: No strategy parameters are fitted on `train_start..train_end`.
    const SLICE_WARMUP_BARS: usize = 250;
    let mut used_warmup_bars = 0usize;
    let mut wf_trades: Vec<TradeRecord> = Vec::new();
    let mut wf_max_dd = Decimal::ZERO;
    let mut wf_folds_count = 0usize;
    if let Some(cfg) = wf_cfg {
        for ds in datasets {
            let folds = build_walk_forward_folds(ds.ltf_series.bars.len(), cfg);
            for fold in folds {
                wf_folds_count += 1;
                let warmup_start = fold.test_start.saturating_sub(SLICE_WARMUP_BARS);
                used_warmup_bars = used_warmup_bars.max(fold.test_start - warmup_start);
                let test_start_utc = ds
                    .ltf_series
                    .bars
                    .get(fold.test_start)
                    .map(|b| b.close_time_utc());
                let oos_series = slice_futures_series(&ds.ltf_series, warmup_start, fold.test_end);
                if oos_series.bars.is_empty() {
                    continue;
                }
                let oos_end_utc = oos_series.bars[oos_series.bars.len() - 1].close_time_utc();
                let oos_htf: Vec<UtcBar> = ds
                    .htf_bars
                    .iter()
                    .filter(|b| b.close_time_utc() <= oos_end_utc)
                    .cloned()
                    .collect();
                let oos_ds = LoadedFuturesData {
                    instrument: ds.instrument.clone(),
                    ltf_series: oos_series,
                    htf_bars: oos_htf,
                };
                let mut slice_opts = options.clone();
                slice_opts.min_entry_time_utc = test_start_utc;
                let wf_res = run_one_symbol(
                    strategy_id,
                    profile,
                    &oos_ds,
                    &base_cost,
                    &slice_opts,
                    &format!("wf_{}", fold.fold_index),
                )?;
                if wf_res.metrics.max_trailing_dd_pct > wf_max_dd {
                    wf_max_dd = wf_res.metrics.max_trailing_dd_pct;
                }
                simulated_breaches += usize::from(wf_res.breached);
                wf_trades.extend(wf_res.trades);
            }
        }
    }
    let walk_forward_oos_metrics = if wf_folds_count > 0 {
        Some(compute_metrics(&wf_trades, wf_max_dd))
    } else {
        None
    };

    // Optional Lucid Monte Carlo survival simulation.
    let monte_carlo = mc_cfg.map(|cfg| {
        let r_multiples: Vec<Decimal> = if let Some(wf) = walk_forward_oos_metrics.as_ref() {
            if wf.total_trades > 0 {
                wf_trades.iter().map(|t| t.r_multiple).collect()
            } else {
                base_trades.iter().map(|t| t.r_multiple).collect()
            }
        } else {
            base_trades.iter().map(|t| t.r_multiple).collect()
        };
        simulate_lucid_survival(&r_multiples, profile, &cfg)
    });

    let gate_metrics = walk_forward_oos_metrics
        .as_ref()
        .unwrap_or(&baseline_metrics);
    let single_instrument_only = datasets.len() == 1;
    let promotion_gate = evaluate_promotion_gate(&PromotionGateInput {
        strategy_id: strategy_id.to_owned(),
        distinct_pairs_tested: datasets.len(),
        in_sample_pf: baseline_metrics.profit_factor,
        oos_trades: walk_forward_oos_metrics
            .as_ref()
            .map_or(0, |m| m.total_trades),
        oos_pf: walk_forward_oos_metrics
            .as_ref()
            .map_or(Decimal::ZERO, |m| m.profit_factor),
        cost_stress_15x_pf: stress_15x_metrics.profit_factor,
        swap_modeled: false,
        max_trailing_dd_pct: gate_metrics.max_trailing_dd_pct,
        max_portfolio_correlation: crate::runner::compute_max_pairwise_daily_corr(&base_trades),
        swap_required: false,
        max_dd_cap_pct: LUCID_FUTURES_MAX_DD_CAP_PCT,
        min_instruments: if single_instrument_only { 1 } else { 3 },
        single_instrument_only,
        microscalp_profit_share_pct,
        simulated_breaches,
    });

    let is_eval = profile.program_type == ProgramType::FuturesEval;
    let payout_survival_pct = monte_carlo.as_ref().map(|m| m.payout_survival_pct);
    let eval_pass_rate = if is_eval {
        payout_survival_pct.or(Some(if all_eval_passed {
            Decimal::ONE
        } else {
            Decimal::ZERO
        }))
    } else {
        None
    };

    let program_type = match profile.program_type {
        ProgramType::FuturesEval => "futures_eval",
        ProgramType::FuturesFunded => "futures_funded",
        ProgramType::Instant => "instant",
        ProgramType::OneStep => "one_step",
        ProgramType::TwoStep => "two_step",
    }
    .to_owned();

    Ok(FuturesEvaluationReport {
        mode: "futures".to_owned(),
        profile_id: profile.id.clone(),
        program_type,
        strategy_id: strategy_id.to_owned(),
        symbols: datasets
            .iter()
            .map(|d| d.instrument.symbol.clone())
            .collect(),
        timeframe: timeframe.as_str().to_owned(),
        data_source: data_source.to_owned(),
        research_only: false,
        baseline_metrics,
        stress_15x_metrics,
        ending_equity_usd: profile.initial_balance + net_pnl_sum,
        signals_generated,
        signals_approved,
        signals_rejected,
        microscalp_profit_share_pct,
        microscalp_halt_latched,
        simulated_breaches,
        soft_dll_pauses,
        roll_flattens,
        eod_flat_count,
        eod_closes_processed,
        scaling_tier_rejections,
        peak_micro_equivalents_open,
        eval_passed: all_eval_passed,
        eval_pass_rate,
        payout_survival_pct,
        walk_forward_oos_metrics,
        walk_forward_folds: wf_folds_count,
        monte_carlo,
        promotion_gate,
        validation_mode: if wf_folds_count > 0 {
            "fixed_param_rolling_slices".to_owned()
        } else {
            "none".to_owned()
        },
        slice_account_state: if wf_folds_count > 0 {
            "reset_per_slice".to_owned()
        } else {
            "single_run".to_owned()
        },
        warmup_bars: used_warmup_bars,
        shared_account_portfolio,
        by_symbol,
        by_direction,
    })
}

fn run_shared_portfolio(
    strategy_id: &str,
    profile: &PropFirmProfile,
    datasets: &[LoadedFuturesData],
    cost_model: &FuturesCostModel,
    options: &FuturesBacktestOptions,
    tag: &str,
) -> Result<crate::futures_portfolio::FuturesPortfolioResult, BacktestError> {
    let mut strats: Vec<Box<dyn FuturesStrategy>> = Vec::with_capacity(datasets.len());
    for _ in datasets {
        let Some(strat) = build_builtin_futures_strategy(strategy_id) else {
            return Err(BacktestError::InvalidData {
                reason: format!("unknown futures strategy '{strategy_id}'"),
            });
        };
        strats.push(strat);
    }
    let mut legs: Vec<crate::futures_portfolio::FuturesPortfolioLeg<'_>> = datasets
        .iter()
        .zip(strats.iter_mut())
        .map(
            |(ds, strat)| crate::futures_portfolio::FuturesPortfolioLeg {
                instrument: &ds.instrument,
                series: &ds.ltf_series,
                htf_bars: &ds.htf_bars,
                strategy: strat.as_mut(),
            },
        )
        .collect();
    let account_id = format!("{}_{tag}", profile.id);
    crate::futures_portfolio::run_futures_portfolio_backtest(
        &account_id,
        profile,
        &mut legs,
        cost_model,
        options,
    )
}

fn run_one_symbol(
    strategy_id: &str,
    profile: &PropFirmProfile,
    ds: &LoadedFuturesData,
    cost_model: &FuturesCostModel,
    options: &FuturesBacktestOptions,
    tag: &str,
) -> Result<FuturesBacktestResult, BacktestError> {
    let Some(mut strat) = build_builtin_futures_strategy(strategy_id) else {
        return Err(BacktestError::InvalidData {
            reason: format!("unknown futures strategy '{strategy_id}'"),
        });
    };
    let account_id = format!("{}_{}_{}", profile.id, ds.instrument.symbol, tag);
    run_futures_backtest(
        &account_id,
        profile,
        &ds.instrument,
        &ds.ltf_series,
        &ds.htf_bars,
        cost_model,
        options,
        strat.as_mut(),
    )
}
