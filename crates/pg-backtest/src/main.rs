//! Runnable backtest CLI executing the exact `pg-strategy`, `pg-risk`, and
//! `pg-compliance` crates against MT5-exported or ProtoGen CSV bar files.
//!
//! Legacy positional syntax:
//!   pg-backtest <SYMBOL> <LTF_CSV> <HTF_CSV> <MT5_SERVER_TZ> <london_pullback|asian_sweep>
//!
//! Multi-pair / Research / JSON syntax:
//!   pg-backtest --symbols EURUSD,GBPUSD --strategy asian_sweep --tz Europe/Athens
//!               [--walk-forward] [--mc-sims 1000] [--research-no-halt] [--json] [--out file.json]

use std::env;
use std::fs;
use std::path::Path;

use pg_backtest::{
    run_strategy_evaluation, BacktestOptions, LoadedSymbolData, MonteCarloConfig, WalkForwardConfig,
};
use pg_core::{InstrumentConfig, PropFirmProfile};
use pg_data::{load_bars_from_csv_file, Timeframe};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        std::process::exit(2);
    }

    let profile_path = Path::new("config/prop_firms/fundingpips_zero_25k.toml");
    let profile = match PropFirmProfile::from_toml_file(profile_path) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("failed to load firm profile: {err}");
            std::process::exit(1);
        }
    };

    let (datasets, strategy_id, options, wf_cfg, mc_cfg, emit_json, out_path) =
        if args[1].starts_with("--") {
            parse_flag_args(&args[1..])
        } else {
            parse_positional_args(&args[1..])
        };

    let report = match run_strategy_evaluation(
        &strategy_id,
        &profile,
        &datasets,
        &options,
        wf_cfg,
        mc_cfg,
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("backtest evaluation failed: {err}");
            std::process::exit(1);
        }
    };

    let json_text = match serde_json::to_string_pretty(&report) {
        Ok(j) => j,
        Err(err) => {
            eprintln!("failed to serialize report: {err}");
            std::process::exit(1);
        }
    };

    if let Some(p) = out_path {
        if let Err(err) = fs::write(&p, &json_text) {
            eprintln!("failed to write report to '{p}': {err}");
            std::process::exit(1);
        }
    }

    if emit_json {
        println!("{json_text}");
    } else {
        let mode = if report.research_only {
            "RESEARCH-ONLY (compliance halt bypassed)"
        } else {
            "COMPLIANCE-ENFORCED"
        };
        println!(
            "=== ProtoGen Evaluation: {:?} / {} [{}] ===",
            report.symbols, report.strategy_id, mode
        );
        let b = &report.baseline_metrics;
        let s = &report.stress_15x_metrics;
        println!(
            "Baseline  -> trades={} wr={} pf={} expR={} net=${} comm=${} swap=${} maxDD={} lossStreak={}",
            b.total_trades,
            b.win_rate_pct,
            b.profit_factor,
            b.expectancy_r,
            b.net_pnl_usd,
            b.total_commission_usd,
            b.total_swap_usd,
            b.max_trailing_dd_pct,
            b.max_losing_streak
        );
        println!(
            "1.5xCost  -> trades={} wr={} pf={} expR={} net=${} maxDD={}",
            s.total_trades,
            s.win_rate_pct,
            s.profit_factor,
            s.expectancy_r,
            s.net_pnl_usd,
            s.max_trailing_dd_pct
        );
        println!(
            "Funnel    -> signals={} approved={} rejected={}",
            report.signals_generated, report.signals_approved, report.signals_rejected
        );
        if let Some(wf) = &report.walk_forward_oos_metrics {
            println!(
                "WalkFwd   -> folds={} oos_trades={} wr={} pf={} expR={} maxDD={}",
                report.walk_forward_folds,
                wf.total_trades,
                wf.win_rate_pct,
                wf.profit_factor,
                wf.expectancy_r,
                wf.max_trailing_dd_pct
            );
        }
        if let Some(mc) = &report.monte_carlo {
            println!(
                "MonteCarlo-> sims={} survive={} breach={} timeout={} p95DD={} worstStreak={}",
                mc.simulations,
                mc.payout_survival_pct,
                mc.breach_pct,
                mc.timeout_pct,
                mc.p95_max_dd_pct,
                mc.worst_losing_streak
            );
        }
        println!(
            "Gate      -> demo_approved={} failures={:?}",
            report.promotion_gate.demo_approved, report.promotion_gate.failures
        );
    }
}

type ParsedCli = (
    Vec<LoadedSymbolData>,
    String,
    BacktestOptions,
    Option<WalkForwardConfig>,
    Option<MonteCarloConfig>,
    bool,
    Option<String>,
);

fn parse_positional_args(args: &[String]) -> ParsedCli {
    if args.len() < 5 {
        print_usage();
        std::process::exit(2);
    }
    let symbol = args[0].to_ascii_uppercase();
    let ds = load_symbol_dataset(&symbol, Path::new(&args[1]), Path::new(&args[2]), &args[3]);
    (
        vec![ds],
        args[4].clone(),
        BacktestOptions::default(),
        None,
        None,
        false,
        None,
    )
}

fn parse_flag_args(args: &[String]) -> ParsedCli {
    let mut symbols: Vec<String> = Vec::new();
    let mut strategy = String::from("asian_sweep");
    let mut tz = String::from("Europe/Athens");
    let mut data_dir = String::from("data/raw");
    let mut tf_label = String::from("M15");
    let mut walk_forward = false;
    let mut mc_sims: Option<usize> = None;
    let mut research_no_halt = false;
    let mut emit_json = false;
    let mut out_path: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--symbols" if i + 1 < args.len() => {
                symbols = args[i + 1]
                    .split(',')
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--strategy" if i + 1 < args.len() => {
                strategy = args[i + 1].clone();
                i += 2;
            }
            "--tz" if i + 1 < args.len() => {
                tz = args[i + 1].clone();
                i += 2;
            }
            "--data-dir" if i + 1 < args.len() => {
                data_dir = args[i + 1].clone();
                i += 2;
            }
            "--tf" if i + 1 < args.len() => {
                tf_label = args[i + 1].to_ascii_uppercase();
                i += 2;
            }
            "--walk-forward" => {
                walk_forward = true;
                i += 1;
            }
            "--mc-sims" if i + 1 < args.len() => {
                mc_sims = args[i + 1].parse::<usize>().ok();
                i += 2;
            }
            "--research-no-halt" => {
                research_no_halt = true;
                i += 1;
            }
            "--json" => {
                emit_json = true;
                i += 1;
            }
            "--out" if i + 1 < args.len() => {
                out_path = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                eprintln!("unknown flag '{other}'");
                print_usage();
                std::process::exit(2);
            }
        }
    }

    if symbols.is_empty() {
        eprintln!("--symbols is required");
        std::process::exit(2);
    }

    let primary_tf = match tf_label.as_str() {
        "H1" => Timeframe::H1,
        _ => Timeframe::M15,
    };
    let datasets = symbols
        .iter()
        .map(|sym| {
            let ltf = Path::new(&data_dir).join(format!("{sym}_{}.csv", primary_tf.as_str()));
            let htf = Path::new(&data_dir).join(format!("{sym}_H1.csv"));
            load_symbol_dataset_tf(sym, &ltf, &htf, &tz, primary_tf)
        })
        .collect();

    let options = BacktestOptions {
        enforce_compliance_halt: !research_no_halt,
        ..BacktestOptions::default()
    };
    let wf_cfg = if walk_forward {
        Some(WalkForwardConfig {
            train_bars: 20_000,
            purge_bars: 96,
            test_bars: 10_000,
        })
    } else {
        None
    };
    let mc_cfg = mc_sims.map(|sims| MonteCarloConfig {
        simulations: sims,
        ..MonteCarloConfig::default()
    });

    (
        datasets, strategy, options, wf_cfg, mc_cfg, emit_json, out_path,
    )
}

fn load_symbol_dataset(
    symbol: &str,
    ltf_path: &Path,
    htf_path: &Path,
    server_tz: &str,
) -> LoadedSymbolData {
    load_symbol_dataset_tf(symbol, ltf_path, htf_path, server_tz, Timeframe::M15)
}

fn load_symbol_dataset_tf(
    symbol: &str,
    ltf_path: &Path,
    htf_path: &Path,
    server_tz: &str,
    primary_tf: Timeframe,
) -> LoadedSymbolData {
    let inst_path = format!("config/instruments/{symbol}.toml");
    let instrument = match InstrumentConfig::from_toml_file(Path::new(&inst_path)) {
        Ok(i) => i,
        Err(err) => {
            eprintln!("failed to load instrument '{inst_path}': {err}");
            std::process::exit(1);
        }
    };
    let ltf_bars = match load_bars_from_csv_file(ltf_path, symbol, primary_tf, server_tz) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("failed to load LTF bars '{}': {err}", ltf_path.display());
            std::process::exit(1);
        }
    };
    let htf_bars = if primary_tf == Timeframe::H1 {
        ltf_bars.clone()
    } else {
        match load_bars_from_csv_file(htf_path, symbol, Timeframe::H1, server_tz) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("failed to load HTF bars '{}': {err}", htf_path.display());
                std::process::exit(1);
            }
        }
    };
    LoadedSymbolData {
        instrument,
        ltf_bars,
        htf_bars,
    }
}

fn print_usage() {
    eprintln!(
        "Usage:\n  pg-backtest <SYMBOL> <LTF_CSV> <HTF_CSV> <MT5_SERVER_TZ> <london_pullback|asian_sweep>\n  pg-backtest --symbols EURUSD,GBPUSD --strategy asian_sweep --tz Europe/Athens [--walk-forward] [--mc-sims 1000] [--research-no-halt] [--json] [--out file.json]"
    );
}
