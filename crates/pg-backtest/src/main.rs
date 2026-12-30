//! Runnable backtest CLI executing the exact `pg-strategy`, `pg-risk`, and
//! `pg-compliance` crates against MT5-exported FX CSVs or Databento CME futures CSVs.
//!
//! Legacy FX positional syntax:
//!   pg-backtest <SYMBOL> <LTF_CSV> <HTF_CSV> <MT5_SERVER_TZ> <london_pullback|asian_sweep>
//!
//! FX multi-pair syntax:
//!   pg-backtest [--mode fx] [--profile <id|path>] --symbols EURUSD,GBPUSD --strategy asian_sweep
//!               --tz Europe/Athens [--data-dir data/raw] [--tf M15|H1|H4] [--start-year YYYY]
//!               [--end-year YYYY] [--walk-forward] [--mc-sims N] [--research-no-halt] [--json] [--out file.json]
//!
//! Futures / Databento syntax:
//!   pg-backtest [--mode futures] --profile <id|path> --symbols MES,MNQ,MGC
//!               --strategy ny_orb_trend|vwap_prevday_fade|gold_ny_pullback
//!               [--data-dir data/futures] [--tf M5|M15] [--start-year YYYY] [--end-year YYYY]
//!               [--walk-forward] [--mc-sims N] [--json] [--out file.json]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Datelike;
use pg_backtest::{
    filter_futures_series_by_year, run_futures_evaluation, run_strategy_evaluation,
    BacktestOptions, EntryFillMode, FuturesBacktestOptions, FuturesEvaluationReport,
    LoadedFuturesData, LoadedSymbolData, MonteCarloConfig, StrategyEvaluationReport,
    WalkForwardConfig,
};
use pg_core::{FuturesInstrumentConfig, InstrumentConfig, ProgramType, PropFirmProfile};
use pg_data::{
    load_bars_from_csv_file, load_databento_ohlcv_1m, resample_h1_to_h4_closed, Timeframe,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Fx,
    Futures,
}

#[derive(Debug, Default)]
struct FlagArgs {
    mode: Option<RunMode>,
    profile_spec: Option<String>,
    symbols: Vec<String>,
    strategy: Option<String>,
    tz: String,
    data_dir: Option<String>,
    tf_label: Option<String>,
    start_year: Option<i32>,
    end_year: Option<i32>,
    walk_forward: bool,
    mc_sims: Option<usize>,
    research_no_halt: bool,
    next_bar_open: bool,
    emit_json: bool,
    out_path: Option<String>,
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        std::process::exit(2);
    }

    if args[1].starts_with("--") {
        run_flag_cli(&args[1..]);
    } else {
        run_legacy_positional_cli(&args[1..]);
    }
}

fn run_legacy_positional_cli(args: &[String]) {
    if args.len() < 5 {
        print_usage();
        std::process::exit(2);
    }
    let profile_path = Path::new("config/prop_firms/fundingpips_zero_25k.toml");
    let profile = load_profile(profile_path);
    let symbol = args[0].to_ascii_uppercase();
    let ds = load_fx_symbol_dataset(
        &symbol,
        Path::new(&args[1]),
        Path::new(&args[2]),
        &args[3],
        Timeframe::M15,
    );
    let report = match run_strategy_evaluation(
        &args[4],
        &profile,
        &[ds],
        &BacktestOptions::default(),
        None,
        None,
    ) {
        Ok(r) => r,
        Err(err) => fail(&format!("backtest evaluation failed: {err}")),
    };
    emit_fx_report(&report, false, None);
}

fn run_flag_cli(args: &[String]) {
    let flags = parse_flags(args);
    if flags.symbols.is_empty() {
        eprintln!("--symbols is required");
        std::process::exit(2);
    }

    // Resolve profile strictly without defaulting futures runs to fundingpips_zero_25k.toml.
    let profile_path = match (&flags.mode, &flags.profile_spec) {
        (Some(RunMode::Futures), None) => {
            eprintln!("--profile <id|path> is required in --mode futures");
            std::process::exit(2);
        }
        (_, Some(spec)) => resolve_profile_path(spec),
        (_, None) => PathBuf::from("config/prop_firms/fundingpips_zero_25k.toml"),
    };
    let profile = load_profile(&profile_path);
    let profile_is_futures = matches!(
        profile.program_type,
        ProgramType::FuturesEval | ProgramType::FuturesFunded
    );

    let effective_mode = match (flags.mode, profile_is_futures) {
        (None, true) => RunMode::Futures,
        (None, false) => RunMode::Fx,
        (Some(RunMode::Futures), true) => RunMode::Futures,
        (Some(RunMode::Fx), false) => RunMode::Fx,
        (Some(RunMode::Futures), false) => {
            fail(&format!(
                "--mode futures conflicts with non-futures profile '{}' ({:?})",
                profile.id, profile.program_type
            ));
        }
        (Some(RunMode::Fx), true) => {
            fail(&format!(
                "--mode fx conflicts with futures profile '{}' ({:?})",
                profile.id, profile.program_type
            ));
        }
    };

    match effective_mode {
        RunMode::Futures => run_futures_cli(&profile, &flags),
        RunMode::Fx => run_fx_cli(&profile, &flags),
    }
}

fn run_futures_cli(profile: &PropFirmProfile, flags: &FlagArgs) {
    if flags.research_no_halt {
        fail("--research-no-halt is not permitted in futures compliance-enforced mode");
    }
    let strategy_id = flags
        .strategy
        .clone()
        .unwrap_or_else(|| String::from("ny_orb_trend"));
    let data_dir = flags
        .data_dir
        .clone()
        .unwrap_or_else(|| String::from("data/futures"));
    let tf_label = flags
        .tf_label
        .as_deref()
        .unwrap_or("M5")
        .to_ascii_uppercase();
    let primary_tf = match tf_label.as_str() {
        "M5" => Timeframe::M5,
        "M15" => Timeframe::M15,
        other => {
            eprintln!("unsupported futures timeframe '{other}'; expected M5 or M15");
            std::process::exit(2);
        }
    };

    let datasets: Vec<LoadedFuturesData> = flags
        .symbols
        .iter()
        .map(|sym| {
            load_futures_symbol_dataset(
                sym,
                Path::new(&data_dir),
                primary_tf,
                flags.start_year,
                flags.end_year,
            )
        })
        .collect();

    let wf_cfg = if flags.walk_forward {
        Some(match primary_tf {
            Timeframe::M5 => WalkForwardConfig {
                train_bars: 12_000,
                purge_bars: 288,
                test_bars: 6_000,
            },
            _ => WalkForwardConfig {
                train_bars: 4_000,
                purge_bars: 96,
                test_bars: 2_000,
            },
        })
    } else {
        None
    };
    let mc_cfg = flags.mc_sims.map(|simulations| MonteCarloConfig {
        simulations,
        ..MonteCarloConfig::default()
    });

    let opts = FuturesBacktestOptions {
        entry_fill_mode: if flags.next_bar_open {
            EntryFillMode::NextBarOpen
        } else {
            EntryFillMode::SignalBarClose
        },
        ..FuturesBacktestOptions::default()
    };
    let report = match run_futures_evaluation(
        &strategy_id,
        profile,
        &datasets,
        primary_tf,
        &opts,
        wf_cfg,
        mc_cfg,
        "databento_glbx_mdp3_ohlcv_1m",
    ) {
        Ok(r) => r,
        Err(err) => fail(&format!("futures backtest evaluation failed: {err}")),
    };

    emit_futures_report(&report, flags.emit_json, flags.out_path.as_deref());
}

fn run_fx_cli(profile: &PropFirmProfile, flags: &FlagArgs) {
    let strategy_id = flags
        .strategy
        .clone()
        .unwrap_or_else(|| String::from("asian_sweep"));
    let data_dir = flags
        .data_dir
        .clone()
        .unwrap_or_else(|| String::from("data/raw"));
    let tf_label = flags
        .tf_label
        .as_deref()
        .unwrap_or("M15")
        .to_ascii_uppercase();
    let primary_tf = match tf_label.as_str() {
        "H4" => Timeframe::H4,
        "H1" => Timeframe::H1,
        "M15" => Timeframe::M15,
        other => {
            eprintln!("unsupported FX timeframe '{other}'; expected M15, H1, or H4");
            std::process::exit(2);
        }
    };

    let datasets: Vec<LoadedSymbolData> = flags
        .symbols
        .iter()
        .map(|sym| {
            let ltf_file = if primary_tf == Timeframe::H4 {
                format!("{sym}_H1.csv")
            } else {
                format!("{sym}_{}.csv", primary_tf.as_str())
            };
            let ltf = Path::new(&data_dir).join(ltf_file);
            let htf = Path::new(&data_dir).join(format!("{sym}_H1.csv"));
            let mut ds = load_fx_symbol_dataset(sym, &ltf, &htf, &flags.tz, primary_tf);
            filter_fx_bars_by_year(&mut ds, flags.start_year, flags.end_year);
            ds
        })
        .collect();

    let options = BacktestOptions {
        enforce_compliance_halt: !flags.research_no_halt,
        ..BacktestOptions::default()
    };
    let wf_cfg = if flags.walk_forward {
        Some(match primary_tf {
            Timeframe::H4 => WalkForwardConfig {
                train_bars: 6_000,
                purge_bars: 24,
                test_bars: 3_000,
            },
            _ => WalkForwardConfig {
                train_bars: 20_000,
                purge_bars: 96,
                test_bars: 10_000,
            },
        })
    } else {
        None
    };
    let mc_cfg = flags.mc_sims.map(|simulations| MonteCarloConfig {
        simulations,
        ..MonteCarloConfig::default()
    });

    let report =
        match run_strategy_evaluation(&strategy_id, profile, &datasets, &options, wf_cfg, mc_cfg) {
            Ok(r) => r,
            Err(err) => fail(&format!("backtest evaluation failed: {err}")),
        };
    emit_fx_report(&report, flags.emit_json, flags.out_path.as_deref());
}

fn parse_flags(args: &[String]) -> FlagArgs {
    let mut flags = FlagArgs {
        tz: String::from("Europe/Athens"),
        ..FlagArgs::default()
    };

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" if i + 1 < args.len() => {
                flags.mode = match args[i + 1].to_ascii_lowercase().as_str() {
                    "fx" => Some(RunMode::Fx),
                    "futures" => Some(RunMode::Futures),
                    other => {
                        eprintln!("invalid --mode '{other}'; expected fx or futures");
                        std::process::exit(2);
                    }
                };
                i += 2;
            }
            "--profile" if i + 1 < args.len() => {
                flags.profile_spec = Some(args[i + 1].clone());
                i += 2;
            }
            "--symbols" if i + 1 < args.len() => {
                flags.symbols = args[i + 1]
                    .split(',')
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--strategy" if i + 1 < args.len() => {
                flags.strategy = Some(args[i + 1].clone());
                i += 2;
            }
            "--tz" if i + 1 < args.len() => {
                flags.tz = args[i + 1].clone();
                i += 2;
            }
            "--data-dir" if i + 1 < args.len() => {
                flags.data_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--tf" if i + 1 < args.len() => {
                flags.tf_label = Some(args[i + 1].to_ascii_uppercase());
                i += 2;
            }
            "--start-year" if i + 1 < args.len() => {
                flags.start_year = Some(parse_i32_arg("--start-year", &args[i + 1]));
                i += 2;
            }
            "--end-year" if i + 1 < args.len() => {
                flags.end_year = Some(parse_i32_arg("--end-year", &args[i + 1]));
                i += 2;
            }
            "--walk-forward" => {
                flags.walk_forward = true;
                i += 1;
            }
            "--mc-sims" if i + 1 < args.len() => {
                flags.mc_sims = Some(parse_usize_arg("--mc-sims", &args[i + 1]));
                i += 2;
            }
            "--research-no-halt" => {
                flags.research_no_halt = true;
                i += 1;
            }
            "--next-bar-open" => {
                flags.next_bar_open = true;
                i += 1;
            }
            "--json" => {
                flags.emit_json = true;
                i += 1;
            }
            "--out" if i + 1 < args.len() => {
                flags.out_path = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                eprintln!("unknown flag or missing value for '{other}'");
                print_usage();
                std::process::exit(2);
            }
        }
    }
    flags
}

fn parse_i32_arg(flag: &str, raw: &str) -> i32 {
    match raw.parse::<i32>() {
        Ok(v) => v,
        Err(err) => {
            eprintln!("invalid value '{raw}' for {flag}: {err}");
            std::process::exit(2);
        }
    }
}

fn parse_usize_arg(flag: &str, raw: &str) -> usize {
    match raw.parse::<usize>() {
        Ok(v) => v,
        Err(err) => {
            eprintln!("invalid value '{raw}' for {flag}: {err}");
            std::process::exit(2);
        }
    }
}

fn resolve_profile_path(spec: &str) -> PathBuf {
    if spec.contains('/') || spec.contains('\\') || spec.ends_with(".toml") {
        PathBuf::from(spec)
    } else {
        PathBuf::from(format!("config/prop_firms/{spec}.toml"))
    }
}

fn load_profile(path: &Path) -> PropFirmProfile {
    match PropFirmProfile::from_toml_file(path) {
        Ok(p) => p,
        Err(err) => fail(&format!(
            "failed to load firm profile '{}': {err}",
            path.display()
        )),
    }
}

fn load_futures_symbol_dataset(
    symbol: &str,
    data_dir: &Path,
    primary_tf: Timeframe,
    start_year: Option<i32>,
    end_year: Option<i32>,
) -> LoadedFuturesData {
    let inst_path = format!("config/futures/{symbol}.toml");
    let instrument = match FuturesInstrumentConfig::from_toml_file(Path::new(&inst_path)) {
        Ok(i) => i,
        Err(err) => fail(&format!(
            "failed to load futures config '{inst_path}': {err}"
        )),
    };
    let csv_path = data_dir.join(format!("{symbol}.v.0.csv"));
    if !csv_path.exists() {
        fail(&format!(
            "missing Databento ohlcv-1m CSV '{}'",
            csv_path.display()
        ));
    }
    let m1_series = match load_databento_ohlcv_1m(&csv_path, symbol) {
        Ok(s) => s,
        Err(err) => fail(&format!(
            "failed to load Databento CSV '{}': {err}",
            csv_path.display()
        )),
    };
    let filtered = filter_futures_series_by_year(&m1_series, start_year, end_year);
    if filtered.bars.is_empty() {
        fail(&format!(
            "no bars remaining for '{symbol}' after year filter ({start_year:?}..{end_year:?}) in '{}'",
            csv_path.display()
        ));
    }
    let ltf_series = match filtered.resample(primary_tf) {
        Ok(s) => s,
        Err(err) => fail(&format!(
            "failed to resample '{symbol}' M1 -> {}: {err}",
            primary_tf.as_str()
        )),
    };
    let htf_series = match filtered.resample(Timeframe::H1) {
        Ok(s) => s,
        Err(err) => fail(&format!("failed to resample '{symbol}' M1 -> H1: {err}")),
    };
    LoadedFuturesData {
        instrument,
        ltf_series,
        htf_bars: htf_series.bars,
    }
}

fn load_fx_symbol_dataset(
    symbol: &str,
    ltf_path: &Path,
    htf_path: &Path,
    server_tz: &str,
    primary_tf: Timeframe,
) -> LoadedSymbolData {
    let inst_path = format!("config/instruments/{symbol}.toml");
    let instrument = match InstrumentConfig::from_toml_file(Path::new(&inst_path)) {
        Ok(i) => i,
        Err(err) => fail(&format!("failed to load instrument '{inst_path}': {err}")),
    };
    let ltf_bars = if primary_tf == Timeframe::H4 {
        let h1 = match load_bars_from_csv_file(ltf_path, symbol, Timeframe::H1, server_tz) {
            Ok(b) => b,
            Err(err) => fail(&format!(
                "failed to load H1 bars for H4 resample '{}': {err}",
                ltf_path.display()
            )),
        };
        let eval_now = h1
            .last()
            .map(|b| b.open_time_utc + chrono::Duration::seconds(b.timeframe.duration_seconds()))
            .unwrap_or_else(chrono::Utc::now);
        resample_h1_to_h4_closed(&h1, eval_now)
    } else {
        match load_bars_from_csv_file(ltf_path, symbol, primary_tf, server_tz) {
            Ok(b) => b,
            Err(err) => fail(&format!(
                "failed to load LTF bars '{}': {err}",
                ltf_path.display()
            )),
        }
    };
    let htf_bars = if primary_tf == Timeframe::H1 || primary_tf == Timeframe::H4 {
        ltf_bars.clone()
    } else {
        match load_bars_from_csv_file(htf_path, symbol, Timeframe::H1, server_tz) {
            Ok(b) => b,
            Err(err) => fail(&format!(
                "failed to load HTF bars '{}': {err}",
                htf_path.display()
            )),
        }
    };
    LoadedSymbolData {
        instrument,
        ltf_bars,
        htf_bars,
    }
}

fn filter_fx_bars_by_year(
    ds: &mut LoadedSymbolData,
    start_year: Option<i32>,
    end_year: Option<i32>,
) {
    if let (Some(sy), Some(ey)) = (start_year, end_year) {
        ds.ltf_bars.retain(|b| {
            let y = b.open_time_utc.year();
            y >= sy && y <= ey
        });
        ds.htf_bars.retain(|b| {
            let y = b.open_time_utc.year();
            y >= sy && y <= ey
        });
    } else if let Some(sy) = start_year {
        ds.ltf_bars.retain(|b| b.open_time_utc.year() >= sy);
        ds.htf_bars.retain(|b| b.open_time_utc.year() >= sy);
    } else if let Some(ey) = end_year {
        ds.ltf_bars.retain(|b| b.open_time_utc.year() <= ey);
        ds.htf_bars.retain(|b| b.open_time_utc.year() <= ey);
    }
}

fn emit_futures_report(report: &FuturesEvaluationReport, emit_json: bool, out_path: Option<&str>) {
    let json_text = match serde_json::to_string_pretty(report) {
        Ok(j) => j,
        Err(err) => fail(&format!("failed to serialize futures report: {err}")),
    };
    if let Some(p) = out_path {
        if let Err(err) = fs::write(p, &json_text) {
            fail(&format!("failed to write report to '{p}': {err}"));
        }
    }
    if emit_json {
        println!("{json_text}");
        return;
    }

    let b = &report.baseline_metrics;
    let s = &report.stress_15x_metrics;
    println!(
        "=== ProtoGen Futures Evaluation: {:?} / {} [profile={} {} tf={} src={}] ===",
        report.symbols,
        report.strategy_id,
        report.profile_id,
        report.program_type,
        report.timeframe,
        report.data_source
    );
    println!(
        "Baseline  -> trades={} wr={} pf={} expR={} net=${} fees=${} swap=${} maxDD={} lossStreak={}",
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
        "Lucid     -> microscalpShare={} haltLatched={} breaches={} softDllPauses={} rollFlattens={} eodFlats={} eodCloses={} peakMicros={}",
        report.microscalp_profit_share_pct,
        report.microscalp_halt_latched,
        report.simulated_breaches,
        report.soft_dll_pauses,
        report.roll_flattens,
        report.eod_flat_count,
        report.eod_closes_processed,
        report.peak_micro_equivalents_open
    );
    println!(
        "Eval/MC   -> evalPassed={} evalPassRate={:?} payoutSurvival={:?}",
        report.eval_passed, report.eval_pass_rate, report.payout_survival_pct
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
        "Gate      -> label={} demo_approved={} failures={:?}",
        report.promotion_gate.verdict_label,
        report.promotion_gate.demo_approved,
        report.promotion_gate.failures
    );
}

fn emit_fx_report(report: &StrategyEvaluationReport, emit_json: bool, out_path: Option<&str>) {
    let json_text = match serde_json::to_string_pretty(report) {
        Ok(j) => j,
        Err(err) => fail(&format!("failed to serialize report: {err}")),
    };
    if let Some(p) = out_path {
        if let Err(err) = fs::write(p, &json_text) {
            fail(&format!("failed to write report to '{p}': {err}"));
        }
    }
    if emit_json {
        println!("{json_text}");
        return;
    }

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

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn print_usage() {
    eprintln!(
        "Usage:\n  pg-backtest <SYMBOL> <LTF_CSV> <HTF_CSV> <MT5_SERVER_TZ> <london_pullback|asian_sweep>\n  pg-backtest [--mode fx] [--profile <id|path>] --symbols EURUSD,GBPUSD --strategy asian_sweep --tz Europe/Athens [--walk-forward] [--mc-sims 1000] [--research-no-halt] [--json] [--out file.json]\n  pg-backtest [--mode futures] --profile <id|path> --symbols MES,MNQ,MGC --strategy <ny_orb_trend|vwap_prevday_fade|gold_ny_pullback> [--data-dir data/futures] [--tf M5|M15] [--start-year YYYY] [--end-year YYYY] [--walk-forward] [--mc-sims 1000] [--json] [--out file.json]"
    );
}
