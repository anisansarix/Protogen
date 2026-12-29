//! Integration tests loading synthetic Databento `GLBX.MDP3` `ohlcv-1m` CSV fixtures.
//!
//! These fixtures verify parsing, roll detection, CME session tagging, and resampling only.
//! They MUST NOT be treated as real market data or used to claim strategy viability.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use chrono::NaiveDate;
use pg_core::CmeSession;
use pg_data::{load_databento_ohlcv_1m, validate_futures_bars, Timeframe};
use rust_decimal_macros::dec;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn loads_mes_synthetic_fixture_with_maintenance_break_and_roll() {
    let series = load_databento_ohlcv_1m(&fixture_path("MES_v0_synthetic.csv"), "MES")
        .expect("MES fixture should load cleanly");
    assert_eq!(series.root_symbol, "MES");
    assert_eq!(series.bars.len(), 11);
    assert_eq!(series.roll_indices, vec![6]);
    assert_eq!(series.contract_at(5), Some("MESM26"));
    assert_eq!(series.contract_at(6), Some("MESU26"));

    // 13:30 UTC == 09:30 EDT (RTH)
    assert_eq!(series.cme_session_at_index(0), Some(CmeSession::Rth));
    assert_eq!(
        series.cme_trading_date_at_index(0),
        NaiveDate::from_ymd_opt(2026, 6, 15)
    );
    // 22:00 UTC == 18:00 EDT (Globex reopen -> next CME trading date 2026-06-16)
    assert_eq!(series.cme_session_at_index(6), Some(CmeSession::Globex));
    assert_eq!(
        series.cme_trading_date_at_index(6),
        NaiveDate::from_ymd_opt(2026, 6, 16)
    );

    let report = validate_futures_bars(&series.bars);
    assert!(report.is_valid);
    // Only the 13:34->20:59 intraday skip should warn; the 20:59->22:00 CME break should not.
    assert_eq!(report.gap_warnings.len(), 1);

    let m5 = series
        .resample(Timeframe::M5)
        .expect("M5 resample should succeed");
    assert_eq!(m5.bars.len(), 3);
    assert_eq!(m5.roll_indices, vec![2]);
    assert_eq!(m5.bars[0].tick_volume, 560);
    assert_eq!(m5.bars[2].open, dec!(5530.00));
}

#[test]
fn loads_mgc_synthetic_fixture_and_resamples_cleanly() {
    let series = load_databento_ohlcv_1m(&fixture_path("MGC_v0_synthetic.csv"), "mgc")
        .expect("MGC fixture should load cleanly");
    assert_eq!(series.root_symbol, "MGC");
    assert_eq!(series.bars.len(), 10);
    assert_eq!(series.roll_indices, vec![5]);
    assert_eq!(series.contract_at(4), Some("MGCM26"));
    assert_eq!(series.contract_at(5), Some("MGCQ26"));

    let m5 = series
        .resample(Timeframe::M5)
        .expect("M5 resample should succeed");
    assert_eq!(m5.bars.len(), 2);
    assert_eq!(m5.roll_indices, vec![1]);
    assert_eq!(m5.bars[0].close, dec!(3201.2));
    assert_eq!(m5.bars[1].open, dec!(3210.0));

    let h1 = series
        .resample(Timeframe::H1)
        .expect("H1 resample should succeed");
    assert_eq!(h1.bars.len(), 1);
    assert_eq!(h1.bars[0].tick_volume, 710);
}
