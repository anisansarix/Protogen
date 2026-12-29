//! Runnable backtest CLI executing the exact `pg-strategy`, `pg-risk`, and
//! `pg-compliance` crates against MT5-exported or ProtoGen CSV bar files.
//!
//! Usage:
//!   pg-backtest <SYMBOL> <LTF_CSV> <HTF_CSV> <MT5_SERVER_TZ> <london_pullback|asian_sweep>

use std::env;
use std::path::Path;

use pg_backtest::{run_single_symbol_backtest, CostModel};
use pg_core::{InstrumentConfig, PropFirmProfile};
use pg_data::{load_bars_from_csv_file, Timeframe};
use pg_strategy::{AsianSweepStrategy, LondonPullbackStrategy, Strategy};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 6 {
        eprintln!(
            "Usage: pg-backtest <SYMBOL> <LTF_CSV> <HTF_CSV> <MT5_SERVER_TZ> <london_pullback|asian_sweep>"
        );
        std::process::exit(2);
    }

    let symbol = args[1].to_ascii_uppercase();
    let ltf_path = Path::new(&args[2]);
    let htf_path = Path::new(&args[3]);
    let server_tz = &args[4];
    let strategy_key = args[5].as_str();

    let profile_path = Path::new("config/prop_firms/fundingpips_zero_25k.toml");
    let profile = match PropFirmProfile::from_toml_file(profile_path) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("failed to load firm profile: {err}");
            std::process::exit(1);
        }
    };

    let inst_path = format!("config/instruments/{symbol}.toml");
    let instrument = match InstrumentConfig::from_toml_file(Path::new(&inst_path)) {
        Ok(i) => i,
        Err(err) => {
            eprintln!("failed to load instrument '{inst_path}': {err}");
            std::process::exit(1);
        }
    };

    let ltf_bars = match load_bars_from_csv_file(ltf_path, &symbol, Timeframe::M15, server_tz) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("failed to load LTF bars: {err}");
            std::process::exit(1);
        }
    };
    let htf_bars = match load_bars_from_csv_file(htf_path, &symbol, Timeframe::H1, server_tz) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("failed to load HTF bars: {err}");
            std::process::exit(1);
        }
    };

    let base_cost = CostModel::default();
    let stress_cost = base_cost.stressed_15x();

    let mut strat_base: Box<dyn Strategy> = match build_strategy(strategy_key) {
        Some(s) => s,
        None => {
            eprintln!("unknown strategy '{strategy_key}' (use london_pullback or asian_sweep)");
            std::process::exit(2);
        }
    };
    let mut strat_stress: Box<dyn Strategy> = match build_strategy(strategy_key) {
        Some(s) => s,
        None => std::process::exit(2),
    };

    let base_res = match run_single_symbol_backtest(
        "backtest_fp_zero",
        &profile,
        &instrument,
        &ltf_bars,
        &htf_bars,
        &base_cost,
        strat_base.as_mut(),
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("baseline backtest failed: {err}");
            std::process::exit(1);
        }
    };

    let stress_res = match run_single_symbol_backtest(
        "backtest_fp_zero_stress",
        &profile,
        &instrument,
        &ltf_bars,
        &htf_bars,
        &stress_cost,
        strat_stress.as_mut(),
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("1.5x cost-stress backtest failed: {err}");
            std::process::exit(1);
        }
    };

    println!("=== ProtoGen Backtest: {symbol} / {strategy_key} ===");
    println!(
        "Baseline  -> trades={} wr={} pf={} expR={} net=${} comm=${} swap=${} maxDD={} maxLossStreak={}",
        base_res.metrics.total_trades,
        base_res.metrics.win_rate_pct,
        base_res.metrics.profit_factor,
        base_res.metrics.expectancy_r,
        base_res.metrics.net_pnl_usd,
        base_res.metrics.total_commission_usd,
        base_res.metrics.total_swap_usd,
        base_res.metrics.max_trailing_dd_pct,
        base_res.metrics.max_losing_streak
    );
    let d = &base_res.diagnostics;
    println!(
        "Data      -> LTF={} ({}..{}) HTF={}",
        d.ltf_bars,
        d.first_bar_utc.format("%Y-%m-%d"),
        d.last_bar_utc.format("%Y-%m-%d"),
        d.htf_bars
    );
    println!(
        "Funnel    -> signals={} approved={} rejected={} emergencyFlattens={} avgWinR={} avgLossR={}",
        d.signals_generated,
        d.signals_approved,
        d.signals_rejected,
        d.emergency_flattens,
        d.avg_win_r,
        d.avg_loss_r
    );
    if let (Some(first), Some(last)) = (d.first_trade_utc, d.last_trade_utc) {
        println!(
            "Active    -> {} .. {}",
            first.format("%Y-%m-%d"),
            last.format("%Y-%m-%d")
        );
    }
    println!("Exits     -> {:?}", d.exit_reasons);
    println!("Rejects   -> {:?}", d.rejection_reasons);
    println!(
        "1.5xCost  -> trades={} wr={} pf={} expR={} net=${} maxDD={}",
        stress_res.metrics.total_trades,
        stress_res.metrics.win_rate_pct,
        stress_res.metrics.profit_factor,
        stress_res.metrics.expectancy_r,
        stress_res.metrics.net_pnl_usd,
        stress_res.metrics.max_trailing_dd_pct
    );
}

fn build_strategy(key: &str) -> Option<Box<dyn Strategy>> {
    match key {
        "london_pullback" => Some(Box::new(LondonPullbackStrategy::default())),
        "asian_sweep" => Some(Box::new(AsianSweepStrategy::default())),
        _ => None,
    }
}
