//! Regression tests for T8: honest fixed-parameter rolling-slice labels and
//! leak-free indicator warm-up across FX and futures runners.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use chrono::{Duration, TimeZone, Utc};
use pg_backtest::{
    run_futures_evaluation, run_strategy_evaluation, BacktestOptions, FuturesBacktestOptions,
    LoadedFuturesData, LoadedSymbolData, WalkForwardConfig,
};
use pg_core::{FuturesInstrumentConfig, InstrumentConfig, PropFirmProfile};
use pg_data::{FuturesBarSeries, Timeframe, UtcBar};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn load_fp() -> PropFirmProfile {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../config/prop_firms/fundingpips_zero_25k.toml");
    PropFirmProfile::from_toml_file(&p).unwrap()
}

fn load_xauusd() -> InstrumentConfig {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments/XAUUSD.toml");
    InstrumentConfig::from_toml_file(&p).unwrap()
}

fn load_lucid() -> PropFirmProfile {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../config/prop_firms/lucid_flex_50k_funded.toml");
    PropFirmProfile::from_toml_file(&p).unwrap()
}

fn load_mes() -> FuturesInstrumentConfig {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures/MES.toml");
    FuturesInstrumentConfig::from_toml_file(&p).unwrap()
}

fn make_trending_h4_bars(count: usize) -> Vec<UtcBar> {
    // Strictly monotonic uptrend starting Mon 2025-01-06 00:00 UTC, skipping Sat/Sun.
    let mut t = Utc.with_ymd_and_hms(2025, 1, 6, 0, 0, 0).unwrap();
    let mut bars = Vec::with_capacity(count);
    let mut price = dec!(2000.00);
    while bars.len() < count {
        use chrono::Datelike;
        let wd = t.weekday();
        if wd == chrono::Weekday::Sat || wd == chrono::Weekday::Sun {
            t += Duration::hours(4);
            continue;
        }
        let open = price;
        let close = price + dec!(2.50);
        let high = close + dec!(1.00);
        let low = open - dec!(0.50);
        bars.push(UtcBar::new(
            "XAUUSD".to_owned(),
            Timeframe::H4,
            t,
            open,
            high,
            low,
            close,
            1000,
            10,
        ));
        price = close;
        t += Duration::hours(4);
    }
    bars
}

#[test]
fn fx_rolling_slices_warm_up_indicators_and_label_fixed_params() {
    let profile = load_fp();
    let inst = load_xauusd();
    let h4 = make_trending_h4_bars(500);
    let ds = LoadedSymbolData {
        instrument: inst,
        ltf_bars: h4.clone(),
        htf_bars: h4,
    };
    let opts = BacktestOptions {
        enforce_compliance_halt: false,
        ..BacktestOptions::default()
    };
    let wf = WalkForwardConfig {
        train_bars: 260,
        purge_bars: 10,
        test_bars: 100,
    };

    let report =
        run_strategy_evaluation("donchian_trend", &profile, &[ds], &opts, Some(wf), None).unwrap();

    assert_eq!(report.validation_mode, "fixed_param_rolling_slices");
    assert_eq!(report.slice_account_state, "reset_per_slice");
    assert!(report.warmup_bars >= 202);
    assert!(report.walk_forward_folds >= 1);
    let wf_metrics = report.walk_forward_oos_metrics.unwrap();
    // Without pre-test warm-up bars, a 100-bar test slice cannot satisfy donchian_trend's 202-bar requirement.
    assert!(
        wf_metrics.total_trades > 0,
        "expected trades inside warmed-up 100-bar slice, got 0"
    );
}

#[test]
fn futures_rolling_slices_report_honest_fixed_param_metadata() {
    let profile = load_lucid();
    let inst = load_mes();
    let mut t = Utc.with_ymd_and_hms(2025, 1, 6, 13, 30, 0).unwrap();
    let mut bars = Vec::new();
    let mut contracts = Vec::new();
    let mut price = Decimal::from(5900);
    for i in 0..400usize {
        bars.push(UtcBar::new(
            "MES".to_owned(),
            Timeframe::M15,
            t,
            price,
            price + dec!(2.00),
            price - dec!(1.00),
            price + dec!(0.50),
            500,
            1,
        ));
        contracts.push("MESH25".to_owned());
        price += if i % 2 == 0 { dec!(0.50) } else { dec!(-0.25) };
        t += Duration::minutes(15);
    }
    let series = FuturesBarSeries {
        root_symbol: "MES".to_owned(),
        bars: bars.clone(),
        contract_symbols: contracts,
        roll_indices: Vec::new(),
    };
    let ds = LoadedFuturesData {
        instrument: inst,
        ltf_series: series,
        htf_bars: bars,
    };
    let wf = WalkForwardConfig {
        train_bars: 200,
        purge_bars: 10,
        test_bars: 100,
    };
    let report = run_futures_evaluation(
        "ny_orb_trend",
        &profile,
        &[ds],
        Timeframe::M15,
        &FuturesBacktestOptions::default(),
        Some(wf),
        None,
        "synthetic_t8",
    )
    .unwrap();

    assert_eq!(report.validation_mode, "fixed_param_rolling_slices");
    assert_eq!(report.slice_account_state, "reset_per_slice");
    assert!(report.warmup_bars > 0);
}
