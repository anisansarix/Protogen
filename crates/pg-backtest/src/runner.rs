//! High-level reusable backtest, walk-forward, Monte Carlo, and promotion-gate runner
//! shared by the `pg-backtest` CLI, `pg-server` Quant Lab API, and `pg-mcp`.

use std::collections::BTreeMap;

use pg_core::{Direction, InstrumentConfig, PropFirmProfile};
use pg_data::UtcBar;
use pg_strategy::{
    AsianSweepStrategy, DonchianTrendStrategy, LondonOrbTrendStrategy, LondonPullbackStrategy,
    MeanReversionBbStrategy, NyMomentumStrategy, OpeningFadeReversionStrategy,
    PrevDayBreakoutStrategy, Strategy, SwingEmaPullbackStrategy, TsmomStrategy,
    VolSqueezeBreakoutStrategy,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

use crate::cost::CostModel;
use crate::engine::{BacktestError, BacktestOptions, BacktestResult};
use crate::fx_rate::BarSeriesQuoteRates;
use crate::gate::{evaluate_promotion_gate, PromotionGateInput, PromotionGateOutcome};
use crate::metrics::{compute_metrics, BacktestMetrics, TradeRecord};
use crate::monte_carlo::{simulate_prop_survival, MonteCarloConfig, MonteCarloResult};
use crate::portfolio::{run_portfolio_backtest, PortfolioLeg};
use crate::walk_forward::{build_walk_forward_folds, WalkForwardConfig};

/// Loaded market dataset for a single symbol participating in a runner job.
pub struct LoadedSymbolData {
    /// Instrument config.
    pub instrument: InstrumentConfig,
    /// Execution-timeframe bars (M15, UTC ascending).
    pub ltf_bars: Vec<UtcBar>,
    /// Higher-timeframe bars (H1, UTC ascending).
    pub htf_bars: Vec<UtcBar>,
}

/// Complete structured report produced by [`run_strategy_evaluation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyEvaluationReport {
    /// Strategy identifier.
    pub strategy_id: String,
    /// Symbols included in this run.
    pub symbols: Vec<String>,
    /// Whether compliance halts were bypassed (`true` = research-only raw expectancy).
    pub research_only: bool,
    /// Baseline cost (`1.0x`) backtest summary.
    pub baseline_metrics: BacktestMetrics,
    /// Stressed cost (`1.5x`) backtest summary.
    pub stress_15x_metrics: BacktestMetrics,
    /// Ending account equity in baseline run.
    pub ending_equity_usd: Decimal,
    /// Diagnostics string summary.
    pub signals_generated: usize,
    /// Approved signals count.
    pub signals_approved: usize,
    /// Rejected signals count.
    pub signals_rejected: usize,
    /// Walk-forward out-of-sample aggregated metrics (when requested).
    pub walk_forward_oos_metrics: Option<BacktestMetrics>,
    /// Number of walk-forward folds executed.
    pub walk_forward_folds: usize,
    /// Monte Carlo Instant-Funding survival result (when requested).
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
    /// `true` when the firm profile enables news blackouts but no historical news calendar
    /// was supplied (results are explicitly news-unfiltered).
    #[serde(default)]
    pub news_unfiltered: bool,
    /// Per-symbol baseline metrics breakdown.
    #[serde(default)]
    pub by_symbol: BTreeMap<String, BacktestMetrics>,
    /// Long-only vs Short-only baseline metrics breakdown.
    #[serde(default)]
    pub by_direction: BTreeMap<String, BacktestMetrics>,
}

/// Supported built-in strategy factory shared across CLI, server, and MCP.
#[must_use]
pub fn build_builtin_strategy(strategy_id: &str) -> Option<Box<dyn Strategy>> {
    match strategy_id {
        "london_pullback" => Some(Box::new(LondonPullbackStrategy::default())),
        "asian_sweep" => Some(Box::new(AsianSweepStrategy::default())),
        "donchian_trend" => Some(Box::new(DonchianTrendStrategy::default())),
        "donchian_uncapped" => Some(Box::new(DonchianTrendStrategy::uncapped())),
        "donchian_quality" => Some(Box::new(DonchianTrendStrategy::quality_breakout())),
        "london_orb_trend" => Some(Box::new(LondonOrbTrendStrategy::default())),
        "mean_reversion_bb" => Some(Box::new(MeanReversionBbStrategy::default())),
        "swing_ema_pullback" => Some(Box::new(SwingEmaPullbackStrategy::default())),
        "tsmom_h4" => Some(Box::new(TsmomStrategy::default())),
        "prev_day_breakout" => Some(Box::new(PrevDayBreakoutStrategy::default())),
        "opening_fade_reversion" => Some(Box::new(OpeningFadeReversionStrategy::default())),
        "ny_momentum" => Some(Box::new(NyMomentumStrategy::default())),
        "vol_squeeze_breakout" => Some(Box::new(VolSqueezeBreakoutStrategy::default())),
        _ => None,
    }
}

/// Lists all built-in strategy identifiers.
pub const BUILTIN_STRATEGIES: &[(&str, &str)] = &[
    (
        "london_pullback",
        "London Session Structure / Pullback Continuation (H1 bias + M15 entry) [legacy baseline]",
    ),
    (
        "asian_sweep",
        "Asian-Range Liquidity Sweep & Reclaim (M15) [legacy baseline]",
    ),
    (
        "donchian_trend",
        "Donchian Channel Breakout + EMA200 & Kaufman ER (wide ATR SL, trend following)",
    ),
    (
        "london_orb_trend",
        "Selective London Asian-Box Breakout w/ H1 EMA50/200 Trend Filter (EOD flat)",
    ),
    (
        "mean_reversion_bb",
        "Low-ER Range Bollinger(2.2) + RSI Extreme Mean-Reversion (1 trade/day)",
    ),
    (
        "swing_ema_pullback",
        "Macro H1 EMA50/200 Pullback + RSI Dip Reclaim (wide SL, 12-bar cooldown)",
    ),
    (
        "tsmom_h4",
        "Time-Series Momentum (20-day return sign + EMA60 + Chandelier trail, H4)",
    ),
    (
        "prev_day_breakout",
        "Previous-Day High/Low Structural Breakout w/ Body & ATR Filter (EOD flat)",
    ),
    (
        "opening_fade_reversion",
        "PDH/PDL Failed-Breakout Liquidity Sweep Reversal / Turtle Soup (EOD flat)",
    ),
    (
        "ny_momentum",
        "NY Overlap Breakout of London Morning Range w/ EMA50 (EOD flat)",
    ),
    (
        "vol_squeeze_breakout",
        "Volatility Compression Squeeze Expansion Breakout (London/NY, 2.0R TP)",
    ),
];

/// Executes baseline + `1.5x` cost-stress portfolio backtest, optional walk-forward
/// OOS aggregation, optional Monte Carlo survival simulation, and promotion gate verdict.
pub fn run_strategy_evaluation(
    strategy_id: &str,
    profile: &PropFirmProfile,
    datasets: &[LoadedSymbolData],
    options: &BacktestOptions,
    walk_forward_cfg: Option<WalkForwardConfig>,
    mc_cfg: Option<MonteCarloConfig>,
) -> Result<StrategyEvaluationReport, BacktestError> {
    if datasets.is_empty() {
        return Err(BacktestError::InvalidData {
            reason: "at least one symbol dataset is required".to_owned(),
        });
    }
    if build_builtin_strategy(strategy_id).is_none() {
        return Err(BacktestError::InvalidData {
            reason: format!("unknown strategy '{strategy_id}'"),
        });
    }

    let mut fx_rates = BarSeriesQuoteRates::new();
    for ds in datasets {
        fx_rates.register_pair(&ds.instrument, &ds.ltf_bars);
    }

    let base_cost = CostModel::default();
    let stress_cost = base_cost.stressed_15x();

    let base_res = run_for_cost(
        strategy_id,
        profile,
        datasets,
        &base_cost,
        &fx_rates,
        options,
    )?;
    let stress_res = run_for_cost(
        strategy_id,
        profile,
        datasets,
        &stress_cost,
        &fx_rates,
        options,
    )?;

    const SLICE_WARMUP_BARS: usize = 250;
    let mut used_warmup_bars = 0usize;
    let (wf_metrics, wf_folds_count) = match walk_forward_cfg {
        Some(cfg) => {
            let min_len = datasets.iter().map(|d| d.ltf_bars.len()).min().unwrap_or(0);
            let folds = build_walk_forward_folds(min_len, cfg);
            let mut oos_trades: Vec<TradeRecord> = Vec::new();
            let mut worst_dd = Decimal::ZERO;
            for fold in &folds {
                let warmup_start = fold.test_start.saturating_sub(SLICE_WARMUP_BARS);
                used_warmup_bars = used_warmup_bars.max(fold.test_start - warmup_start);
                let mut sliced: Vec<LoadedSymbolData> = Vec::with_capacity(datasets.len());
                let mut test_start_utc: Option<chrono::DateTime<chrono::Utc>> = None;
                for ds in datasets {
                    let test_bar_utc = ds.ltf_bars[fold.test_start].close_time_utc();
                    let oos_end_utc = ds.ltf_bars[fold.test_end - 1].close_time_utc();
                    test_start_utc = Some(match test_start_utc {
                        Some(prev) => prev.min(test_bar_utc),
                        None => test_bar_utc,
                    });
                    let slice_bars = ds.ltf_bars[warmup_start..fold.test_end].to_vec();
                    let slice_htf: Vec<UtcBar> = ds
                        .htf_bars
                        .iter()
                        .filter(|b| b.close_time_utc() <= oos_end_utc)
                        .cloned()
                        .collect();
                    sliced.push(LoadedSymbolData {
                        instrument: ds.instrument.clone(),
                        ltf_bars: slice_bars,
                        htf_bars: slice_htf,
                    });
                }
                let mut slice_opts = options.clone();
                slice_opts.min_entry_time_utc = test_start_utc;
                let fold_res = run_for_cost(
                    strategy_id,
                    profile,
                    &sliced,
                    &base_cost,
                    &fx_rates,
                    &slice_opts,
                )?;
                if fold_res.metrics.max_trailing_dd_pct > worst_dd {
                    worst_dd = fold_res.metrics.max_trailing_dd_pct;
                }
                oos_trades.extend(fold_res.trades);
            }
            if folds.is_empty() {
                (None, 0)
            } else {
                (Some(compute_metrics(&oos_trades, worst_dd)), folds.len())
            }
        }
        None => (None, 0),
    };

    let mc_result = mc_cfg.map(|cfg| {
        let r_multiples: Vec<Decimal> = base_res.trades.iter().map(|t| t.r_multiple).collect();
        simulate_prop_survival(&r_multiples, profile, &cfg)
    });

    let gate_metrics = wf_metrics.as_ref().unwrap_or(&base_res.metrics);
    let promotion_gate = evaluate_promotion_gate(&PromotionGateInput {
        strategy_id: strategy_id.to_owned(),
        distinct_pairs_tested: datasets.len(),
        in_sample_pf: base_res.metrics.profit_factor,
        oos_trades: wf_metrics.as_ref().map_or(0, |m| m.total_trades),
        oos_pf: wf_metrics
            .as_ref()
            .map_or(Decimal::ZERO, |m| m.profit_factor),
        cost_stress_15x_pf: stress_res.metrics.profit_factor,
        swap_modeled: base_cost.model_swap,
        max_trailing_dd_pct: gate_metrics.max_trailing_dd_pct,
        max_portfolio_correlation: compute_max_pairwise_daily_corr(&base_res.trades),
        swap_required: true,
        max_dd_cap_pct: dec!(0.0300),
        min_instruments: 3,
        single_instrument_only: false,
        microscalp_profit_share_pct: Decimal::ZERO,
        simulated_breaches: base_res.diagnostics.emergency_flattens,
    });

    let mut sym_groups: BTreeMap<String, Vec<TradeRecord>> = BTreeMap::new();
    let mut dir_groups: BTreeMap<String, Vec<TradeRecord>> = BTreeMap::new();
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
    let by_symbol = sym_groups
        .into_iter()
        .map(|(k, ts)| (k, compute_metrics(&ts, Decimal::ZERO)))
        .collect();
    let by_direction = dir_groups
        .into_iter()
        .map(|(k, ts)| (k, compute_metrics(&ts, Decimal::ZERO)))
        .collect();

    Ok(StrategyEvaluationReport {
        strategy_id: strategy_id.to_owned(),
        symbols: datasets
            .iter()
            .map(|d| d.instrument.symbol.clone())
            .collect(),
        research_only: !options.enforce_compliance_halt,
        baseline_metrics: base_res.metrics,
        stress_15x_metrics: stress_res.metrics,
        ending_equity_usd: base_res.ending_equity,
        signals_generated: base_res.diagnostics.signals_generated,
        signals_approved: base_res.diagnostics.signals_approved,
        signals_rejected: base_res.diagnostics.signals_rejected,
        walk_forward_oos_metrics: wf_metrics,
        walk_forward_folds: wf_folds_count,
        monte_carlo: mc_result,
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
        news_unfiltered: base_res.diagnostics.news_unfiltered,
        by_symbol,
        by_direction,
    })
}

fn run_for_cost(
    strategy_id: &str,
    profile: &PropFirmProfile,
    datasets: &[LoadedSymbolData],
    cost_model: &CostModel,
    fx_rates: &BarSeriesQuoteRates,
    options: &BacktestOptions,
) -> Result<BacktestResult, BacktestError> {
    let mut strategies: Vec<Box<dyn Strategy>> = Vec::with_capacity(datasets.len());
    for _ in datasets {
        let Some(s) = build_builtin_strategy(strategy_id) else {
            return Err(BacktestError::InvalidData {
                reason: format!("unknown strategy '{strategy_id}'"),
            });
        };
        strategies.push(s);
    }

    let legs: Vec<PortfolioLeg<'_>> = datasets
        .iter()
        .zip(strategies.iter_mut())
        .map(|(ds, strat)| PortfolioLeg {
            instrument: &ds.instrument,
            ltf_bars: &ds.ltf_bars,
            htf_bars: &ds.htf_bars,
            strategy: strat.as_mut(),
        })
        .collect();

    run_portfolio_backtest("eval_account", profile, legs, cost_model, fx_rates, options)
}

/// Computes the maximum absolute pairwise daily-PnL Pearson correlation across symbols
/// in `trades` using exact `Decimal` arithmetic (`0` when fewer than 2 symbols overlap).
pub fn compute_max_pairwise_daily_corr(trades: &[TradeRecord]) -> Decimal {
    use std::collections::BTreeSet;
    let mut by_sym: BTreeMap<&str, BTreeMap<chrono::NaiveDate, Decimal>> = BTreeMap::new();
    for tr in trades {
        *by_sym
            .entry(tr.symbol.as_str())
            .or_default()
            .entry(tr.exit_time_utc.date_naive())
            .or_insert(Decimal::ZERO) += tr.net_pnl_usd;
    }
    let syms: Vec<&str> = by_sym.keys().copied().collect();
    let mut max_abs = Decimal::ZERO;
    for i in 0..syms.len() {
        for j in (i + 1)..syms.len() {
            let a = &by_sym[syms[i]];
            let b = &by_sym[syms[j]];
            let mut dates: BTreeSet<chrono::NaiveDate> = BTreeSet::new();
            for d in a.keys() {
                dates.insert(*d);
            }
            for d in b.keys() {
                dates.insert(*d);
            }
            if dates.len() < 3 {
                continue;
            }
            let n = Decimal::from(dates.len());
            let mut sum_a = Decimal::ZERO;
            let mut sum_b = Decimal::ZERO;
            for d in &dates {
                sum_a += a.get(d).copied().unwrap_or(Decimal::ZERO);
                sum_b += b.get(d).copied().unwrap_or(Decimal::ZERO);
            }
            let mean_a = sum_a / n;
            let mean_b = sum_b / n;
            let mut cov = Decimal::ZERO;
            let mut var_a = Decimal::ZERO;
            let mut var_b = Decimal::ZERO;
            for d in &dates {
                let da = a.get(d).copied().unwrap_or(Decimal::ZERO) - mean_a;
                let db = b.get(d).copied().unwrap_or(Decimal::ZERO) - mean_b;
                cov += da * db;
                var_a += da * da;
                var_b += db * db;
            }
            let denom = pg_strategy::decimal_sqrt(var_a * var_b).unwrap_or(Decimal::ZERO);
            if denom > Decimal::ZERO {
                let corr = (cov / denom).abs().min(Decimal::ONE).round_dp(4);
                if corr > max_abs {
                    max_abs = corr;
                }
            }
        }
    }
    max_abs
}
