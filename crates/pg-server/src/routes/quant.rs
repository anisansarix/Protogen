//! Quant Lab endpoints: built-in strategy catalog, saved run history, and live
//! Rust backtest / walk-forward / Monte Carlo evaluation runner.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use pg_backtest::{
    run_strategy_evaluation, BacktestOptions, LoadedSymbolData, MonteCarloConfig,
    WalkForwardConfig, BUILTIN_STRATEGIES,
};
use pg_core::InstrumentConfig;
use pg_data::{load_bars_from_csv_file, Timeframe};
use serde::Deserialize;

use crate::routes::{err_response, ok_response};
use crate::state::AppState;
use crate::store_v2::StoredBacktestRun;

/// Request body for `POST /api/v1/quant/run`.
#[derive(Debug, Deserialize)]
pub struct RunQuantRequest {
    /// Strategy ID (`"london_pullback"` or `"asian_sweep"`).
    pub strategy_id: String,
    /// Symbols to include (e.g., `["EURUSD", "GBPUSD"]`).
    pub symbols: Vec<String>,
    /// MT5 broker server timezone (default `"Europe/Athens"`).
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
    let items: Vec<serde_json::Value> = BUILTIN_STRATEGIES
        .iter()
        .map(|(id, desc)| serde_json::json!({ "id": id, "description": desc }))
        .collect();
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
    let raw_dir = state.data_dir.join("raw");
    let strategy_id = req.strategy_id.clone();
    let symbols: Vec<String> = req
        .symbols
        .iter()
        .map(|s| s.trim().to_ascii_uppercase())
        .collect();
    let server_tz = req.server_tz.clone();
    let wf_cfg = if req.walk_forward {
        Some(WalkForwardConfig {
            train_bars: 20_000,
            purge_bars: 96,
            test_bars: 10_000,
        })
    } else {
        None
    };
    let mc_cfg = req.mc_sims.map(|s| MonteCarloConfig {
        simulations: s.min(5000),
        ..MonteCarloConfig::default()
    });
    let options = BacktestOptions {
        enforce_compliance_halt: !req.research_no_halt,
        ..BacktestOptions::default()
    };

    let join_res = tokio::task::spawn_blocking(move || {
        let mut datasets = Vec::with_capacity(symbols.len());
        for sym in &symbols {
            let inst_path = config_dir.join("instruments").join(format!("{sym}.toml"));
            let instrument =
                InstrumentConfig::from_toml_file(&inst_path).map_err(|e| e.to_string())?;
            let ltf_path = raw_dir.join(format!("{sym}_M15.csv"));
            let htf_path = raw_dir.join(format!("{sym}_H1.csv"));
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
    .await;

    let report = match join_res {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => return err_response(StatusCode::BAD_REQUEST, err),
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let now = Utc::now();
    let run_id = format!("run_{}", now.timestamp_millis());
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
