//! Quant Lab endpoints: built-in FX & CME Futures strategy catalog, saved run
//! history, and live Rust backtest / walk-forward / Monte Carlo evaluation runner.

use std::collections::BTreeMap;
use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use pg_backtest::{
    compute_metrics, evaluate_promotion_gate, run_futures_backtest, run_strategy_evaluation,
    simulate_lucid_survival, BacktestOptions, FuturesBacktestOptions, FuturesCostModel,
    LoadedSymbolData, MonteCarloConfig, PromotionGateInput, StrategyEvaluationReport, TradeRecord,
    WalkForwardConfig, BUILTIN_STRATEGIES, LUCID_FUTURES_MAX_DD_CAP_PCT,
};
use pg_core::{Direction, FuturesInstrumentConfig, InstrumentConfig, ProgramType, PropFirmProfile};
use pg_data::{load_bars_from_csv_file, load_databento_ohlcv_1m, Timeframe};
use pg_strategy::{
    FuturesStrategy, GoldNyPullbackStrategy, NyOrbTrendStrategy, VwapPrevDayFadeStrategy,
};
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::routes::{err_response, ok_response};
use crate::state::{resolve_safe_child, validate_safe_id, AppState};
use crate::store_v2::StoredBacktestRun;

/// Built-in CME futures strategies exposed in Quant Lab alongside FX strategies.
pub const BUILTIN_FUTURES_STRATEGIES: &[(&str, &str)] = &[
    (
        "ny_orb_trend",
        "NY Opening Range Breakout w/ H1 Trend Filter (CME Futures, 16:15 ET flat)",
    ),
    (
        "vwap_prevday_fade",
        "Previous-Day High/Low Failed Breakout VWAP Fade (CME Futures, 16:15 ET flat)",
    ),
    (
        "gold_ny_pullback",
        "COMEX Gold NY Session Pullback Continuation (CME Futures, 16:15 ET flat)",
    ),
];

/// Builds a built-in futures strategy instance by ID.
#[must_use]
pub fn build_builtin_futures_strategy(strategy_id: &str) -> Option<Box<dyn FuturesStrategy>> {
    match strategy_id {
        "ny_orb_trend" => Some(Box::new(NyOrbTrendStrategy::default())),
        "vwap_prevday_fade" => Some(Box::new(VwapPrevDayFadeStrategy::default())),
        "gold_ny_pullback" => Some(Box::new(GoldNyPullbackStrategy::default())),
        _ => None,
    }
}

/// Request body for `POST /api/v1/quant/run`.
#[derive(Debug, Deserialize)]
pub struct RunQuantRequest {
    /// Strategy ID (FX e.g. `"donchian_trend"` or futures e.g. `"ny_orb_trend"`).
    pub strategy_id: String,
    /// Symbols to include (e.g., `["EURUSD", "GBPUSD"]` or `["MES", "MGC"]`).
    pub symbols: Vec<String>,
    /// MT5 broker server timezone (default `"Europe/Athens"`; ignored for Databento UTC futures).
    #[serde(default = "default_tz")]
    pub server_tz: String,
    /// Required firm profile ID (must be supplied explicitly; omitting returns HTTP 400).
    pub firm_profile_id: Option<String>,
    /// Enable walk-forward OOS validation.
    #[serde(default)]
    pub walk_forward: bool,
    /// Optional Monte Carlo simulation count.
    pub mc_sims: Option<usize>,
    /// Research-only mode bypassing compliance entry halts.
    #[serde(default)]
    pub research_no_halt: bool,
}

fn default_tz() -> String {
    "Europe/Athens".to_owned()
}

/// `GET /api/v1/quant/strategies`
pub async fn list_strategies() -> Response {
    let mut items: Vec<serde_json::Value> = BUILTIN_STRATEGIES
        .iter()
        .map(|(id, desc)| {
            serde_json::json!({
                "id": id,
                "description": desc,
                "asset_class": "forex"
            })
        })
        .collect();
    for (id, desc) in BUILTIN_FUTURES_STRATEGIES {
        items.push(serde_json::json!({
            "id": id,
            "description": desc,
            "asset_class": "futures"
        }));
    }
    ok_response(items)
}

/// `GET /api/v1/quant/runs`
pub async fn list_runs(State(state): State<AppState>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.list_backtest_runs(50) {
        Ok(runs) => ok_response(runs),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// `POST /api/v1/quant/run`
pub async fn run_evaluation(
    State(state): State<AppState>,
    Json(req): Json<RunQuantRequest>,
) -> Response {
    if req.symbols.is_empty() {
        return err_response(StatusCode::BAD_REQUEST, "symbols must not be empty");
    }
    let Some(profile_id) = req
        .firm_profile_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return err_response(StatusCode::BAD_REQUEST, "firm_profile_id is required");
    };
    let profile = match state.load_firm_profile(profile_id) {
        Ok(p) => p,
        Err(err) => return err_response(StatusCode::BAD_REQUEST, err),
    };

    let config_dir = state.config_dir.clone();
    let data_dir = state.data_dir.clone();
    let strategy_id = req.strategy_id.clone();
    let mut symbols: Vec<String> = Vec::new();
    for raw_sym in &req.symbols {
        let sym = match validate_safe_id(&raw_sym.to_ascii_uppercase(), "symbol") {
            Ok(s) => s,
            Err(err) => return err_response(StatusCode::BAD_REQUEST, err),
        };
        if !symbols.contains(&sym) {
            symbols.push(sym);
        }
    }
    if symbols.is_empty() || symbols.len() > 16 {
        return err_response(
            StatusCode::BAD_REQUEST,
            "symbols must contain 1..=16 unique valid entries",
        );
    }
    let server_tz = req.server_tz.clone();
    let mc_cfg = req.mc_sims.map(|s| MonteCarloConfig {
        simulations: s.min(5000),
        ..MonteCarloConfig::default()
    });
    let is_futures = matches!(
        profile.program_type,
        ProgramType::FuturesEval | ProgramType::FuturesFunded
    );

    let join_res = if is_futures {
        let research_only = req.research_no_halt;
        tokio::task::spawn_blocking(move || {
            run_futures_evaluation(
                &strategy_id,
                &profile,
                &symbols,
                &config_dir,
                &data_dir,
                mc_cfg,
                research_only,
            )
        })
        .await
    } else {
        let raw_dir = data_dir.join("raw");
        let wf_cfg = if req.walk_forward {
            Some(WalkForwardConfig {
                train_bars: 20_000,
                purge_bars: 96,
                test_bars: 10_000,
            })
        } else {
            None
        };
        let options = BacktestOptions {
            enforce_compliance_halt: !req.research_no_halt,
            ..BacktestOptions::default()
        };

        tokio::task::spawn_blocking(move || {
            let mut datasets = Vec::with_capacity(symbols.len());
            let inst_base = config_dir.join("instruments");
            for sym in &symbols {
                let inst_path = resolve_safe_child(&inst_base, sym, "toml")?;
                let instrument =
                    InstrumentConfig::from_toml_file(&inst_path).map_err(|e| e.to_string())?;
                let ltf_path = resolve_safe_child(&raw_dir, &format!("{sym}_M15"), "csv")?;
                let htf_path = resolve_safe_child(&raw_dir, &format!("{sym}_H1"), "csv")?;
                let ltf_bars = load_bars_from_csv_file(&ltf_path, sym, Timeframe::M15, &server_tz)
                    .map_err(|e| e.to_string())?;
                let htf_bars = load_bars_from_csv_file(&htf_path, sym, Timeframe::H1, &server_tz)
                    .map_err(|e| e.to_string())?;
                datasets.push(LoadedSymbolData {
                    instrument,
                    ltf_bars,
                    htf_bars,
                });
            }
            run_strategy_evaluation(&strategy_id, &profile, &datasets, &options, wf_cfg, mc_cfg)
                .map_err(|e| e.to_string())
        })
        .await
    };

    let report = match join_res {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => return err_response(StatusCode::BAD_REQUEST, err),
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let now = Utc::now();
    let run_id = format!(
        "run_{}_{}",
        now.timestamp_nanos_opt()
            .unwrap_or_else(|| now.timestamp_millis()),
        report.strategy_id
    );
    let run_record = StoredBacktestRun {
        id: run_id.clone(),
        strategy_id: report.strategy_id.clone(),
        symbols_json: serde_json::to_string(&report.symbols).unwrap_or_else(|_| "[]".to_owned()),
        mode: if report.research_only {
            "research_no_halt".to_owned()
        } else {
            "compliance".to_owned()
        },
        demo_approved: report.promotion_gate.demo_approved,
        result_json: serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_owned()),
        created_at_utc: now.to_rfc3339(),
    };
    if let Ok(mut store) = state.store.lock() {
        let _ = store.save_backtest_run(&run_record);
    }
    state.emit(
        "quant_run",
        None,
        serde_json::json!({
            "id": run_id,
            "strategy_id": report.strategy_id,
            "demo_approved": report.promotion_gate.demo_approved
        }),
    );

    ok_response(report)
}

fn run_futures_evaluation(
    strategy_id: &str,
    profile: &PropFirmProfile,
    symbols: &[String],
    config_dir: &Path,
    data_dir: &Path,
    mc_cfg: Option<MonteCarloConfig>,
    research_only: bool,
) -> Result<StrategyEvaluationReport, String> {
    if build_builtin_futures_strategy(strategy_id).is_none() {
        return Err(format!("unknown futures strategy '{strategy_id}'"));
    }

    let futures_dir = data_dir.join("futures");
    let base_cost = FuturesCostModel::default();
    let stress_cost = base_cost.stressed_15x();
    let options = FuturesBacktestOptions::default();

    let mut base_trades: Vec<TradeRecord> = Vec::new();
    let mut stress_trades: Vec<TradeRecord> = Vec::new();
    let mut worst_base_dd = Decimal::ZERO;
    let mut worst_stress_dd = Decimal::ZERO;
    let mut worst_microscalp_share = Decimal::ZERO;
    let mut simulated_breaches = 0usize;
    let mut signals_generated = 0usize;
    let mut signals_approved = 0usize;
    let mut signals_rejected = 0usize;
    let mut ending_equity_usd = profile.initial_balance;
    let mut by_symbol = BTreeMap::new();

    let fut_inst_base = config_dir.join("futures");
    for sym in symbols {
        let inst_path = resolve_safe_child(&fut_inst_base, sym, "toml")?;
        if !inst_path.exists() {
            return Err(format!("missing futures instrument config for '{sym}'"));
        }
        let instrument =
            FuturesInstrumentConfig::from_toml_file(&inst_path).map_err(|e| e.to_string())?;

        let clean_sym = validate_safe_id(sym, "symbol")?;
        let csv_path = futures_dir.join(format!("{clean_sym}.v.0.csv"));
        if csv_path.exists() && futures_dir.exists() {
            let cb = futures_dir.canonicalize().map_err(|e| e.to_string())?;
            let cc = csv_path.canonicalize().map_err(|e| e.to_string())?;
            if !cc.starts_with(&cb) {
                return Err(format!("path escapes futures dir: '{clean_sym}'"));
            }
        }
        if !csv_path.exists() {
            return Err(format!("missing Databento futures CSV for '{sym}'"));
        }
        let m1_series = load_databento_ohlcv_1m(&csv_path, sym).map_err(|e| e.to_string())?;
        let ltf_series = m1_series
            .resample(Timeframe::M15)
            .map_err(|e| e.to_string())?;
        let htf_series = m1_series
            .resample(Timeframe::H1)
            .map_err(|e| e.to_string())?;

        let Some(mut base_strat) = build_builtin_futures_strategy(strategy_id) else {
            return Err(format!("unknown futures strategy '{strategy_id}'"));
        };
        let base_res = run_futures_backtest(
            &format!("quant_base_{sym}"),
            profile,
            &instrument,
            &ltf_series,
            &htf_series.bars,
            &base_cost,
            &options,
            base_strat.as_mut(),
        )
        .map_err(|e| e.to_string())?;

        let Some(mut stress_strat) = build_builtin_futures_strategy(strategy_id) else {
            return Err(format!("unknown futures strategy '{strategy_id}'"));
        };
        let stress_res = run_futures_backtest(
            &format!("quant_stress_{sym}"),
            profile,
            &instrument,
            &ltf_series,
            &htf_series.bars,
            &stress_cost,
            &options,
            stress_strat.as_mut(),
        )
        .map_err(|e| e.to_string())?;

        if base_res.metrics.max_trailing_dd_pct > worst_base_dd {
            worst_base_dd = base_res.metrics.max_trailing_dd_pct;
        }
        if stress_res.metrics.max_trailing_dd_pct > worst_stress_dd {
            worst_stress_dd = stress_res.metrics.max_trailing_dd_pct;
        }
        if base_res.microscalp_profit_share_pct > worst_microscalp_share {
            worst_microscalp_share = base_res.microscalp_profit_share_pct;
        }
        if base_res.breached {
            simulated_breaches = simulated_breaches.saturating_add(1);
        }
        signals_generated =
            signals_generated.saturating_add(base_res.diagnostics.signals_generated);
        signals_approved = signals_approved.saturating_add(base_res.diagnostics.signals_approved);
        signals_rejected = signals_rejected.saturating_add(base_res.diagnostics.signals_rejected);
        ending_equity_usd += base_res.ending_equity - profile.initial_balance;

        by_symbol.insert(sym.clone(), base_res.metrics);
        base_trades.extend(base_res.trades);
        stress_trades.extend(stress_res.trades);
    }

    let baseline_metrics = compute_metrics(&base_trades, worst_base_dd);
    let stress_15x_metrics = compute_metrics(&stress_trades, worst_stress_dd);

    let mut dir_groups: BTreeMap<String, Vec<TradeRecord>> = BTreeMap::new();
    for tr in &base_trades {
        let key = match tr.direction {
            Direction::Long => "long",
            Direction::Short => "short",
        };
        dir_groups
            .entry(key.to_owned())
            .or_default()
            .push(tr.clone());
    }
    let by_direction = dir_groups
        .into_iter()
        .map(|(k, ts)| (k, compute_metrics(&ts, Decimal::ZERO)))
        .collect();

    let monte_carlo = mc_cfg.map(|cfg| {
        let r_multiples: Vec<Decimal> = base_trades.iter().map(|t| t.r_multiple).collect();
        simulate_lucid_survival(&r_multiples, profile, &cfg)
    });

    let single_instrument_only = symbols.len() == 1;
    let promotion_gate = evaluate_promotion_gate(&PromotionGateInput {
        strategy_id: strategy_id.to_owned(),
        distinct_pairs_tested: symbols.len(),
        in_sample_pf: baseline_metrics.profit_factor,
        oos_trades: 0,
        oos_pf: Decimal::ZERO,
        cost_stress_15x_pf: stress_15x_metrics.profit_factor,
        swap_modeled: false,
        max_trailing_dd_pct: baseline_metrics.max_trailing_dd_pct,
        max_portfolio_correlation: pg_backtest::compute_max_pairwise_daily_corr(&base_trades),
        swap_required: false,
        max_dd_cap_pct: LUCID_FUTURES_MAX_DD_CAP_PCT,
        min_instruments: if single_instrument_only { 1 } else { 3 },
        single_instrument_only,
        microscalp_profit_share_pct: worst_microscalp_share,
        simulated_breaches,
    });

    Ok(StrategyEvaluationReport {
        strategy_id: strategy_id.to_owned(),
        symbols: symbols.to_vec(),
        research_only,
        validation_mode: "none".to_owned(),
        slice_account_state: "single_run".to_owned(),
        warmup_bars: 0,
        news_unfiltered: profile.news_blackout_enabled,
        baseline_metrics,
        stress_15x_metrics,
        ending_equity_usd,
        signals_generated,
        signals_approved,
        signals_rejected,
        walk_forward_oos_metrics: None,
        walk_forward_folds: 0,
        monte_carlo,
        promotion_gate,
        by_symbol,
        by_direction,
    })
}
