//! CLI integration tests for `pg-backtest` futures/Databento mode.
//!
//! Uses deterministic synthetic Databento `GLBX.MDP3` `ohlcv-1m` CSV fixtures in a
//! temporary directory. Plumbing verification ONLY — never live trading viability.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn make_temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pg_backtest_cli_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_synthetic_databento_csv(path: &Path, front: &str, next: &str) {
    let mut csv = String::from(
        "ts_event,rtype,publisher_id,instrument_id,open,high,low,close,volume,symbol\n",
    );
    let mut prev_close = dec!(5500.00);
    let tick_size = dec!(0.25);

    for day in 0i64..3 {
        let day_start = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap() + Duration::days(day);
        let (inst_id, contract) = if day >= 2 {
            if day == 2 {
                prev_close += tick_size * dec!(12);
            }
            (42_002u32, next)
        } else {
            (42_001u32, front)
        };
        for min in 0i64..525 {
            let ts = day_start + Duration::minutes(min);
            let open = prev_close;
            let delta = if min % 5 == 0 {
                dec!(3)
            } else if min % 3 == 0 {
                dec!(-2)
            } else {
                dec!(1)
            };
            let close: Decimal = (open + delta * tick_size).max(tick_size * dec!(10));
            let high = open.max(close) + tick_size * dec!(2);
            let low = (open.min(close) - tick_size * dec!(2)).max(tick_size);
            let vol = 100u64 + u64::try_from((min % 10) * 15).unwrap_or(0);
            csv.push_str(&format!(
                "{},33,1,{inst_id},{open},{high},{low},{close},{vol},{contract}\n",
                ts.to_rfc3339()
            ));
            prev_close = close;
        }
    }
    fs::write(path, csv).unwrap();
}

#[test]
fn cli_futures_autodetect_json_and_required_lucid_fields() {
    let tmp = make_temp_dir("autodetect");
    let csv_path = tmp.join("MES.v.0.csv");
    write_synthetic_databento_csv(&csv_path, "MESM26", "MESU26");
    let out_path = tmp.join("report.json");

    let output = Command::new(env!("CARGO_BIN_EXE_pg-backtest"))
        .current_dir(workspace_root())
        .args([
            "--profile",
            "lucid_flex_50k_eval",
            "--symbols",
            "MES",
            "--strategy",
            "ny_orb_trend",
            "--data-dir",
            tmp.to_str().unwrap(),
            "--tf",
            "M5",
            "--mc-sims",
            "50",
            "--json",
            "--out",
            out_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let v: Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(v["mode"], "futures");
    assert_eq!(v["profile_id"], "lucid_flex_50k_eval");
    assert_eq!(v["program_type"], "futures_eval");
    assert_eq!(v["strategy_id"], "ny_orb_trend");
    assert_eq!(v["data_source"], "databento_glbx_mdp3_ohlcv_1m");
    assert_eq!(v["research_only"], false);
    assert_eq!(v["baseline_metrics"]["total_swap_usd"], "0");

    // Required Lucid fields present in JSON report.
    assert!(v.get("microscalp_profit_share_pct").is_some());
    assert!(v.get("simulated_breaches").is_some());
    assert!(v.get("roll_flattens").is_some());
    assert!(v.get("eod_flat_count").is_some());
    assert!(v.get("eval_pass_rate").is_some());
    assert!(v.get("payout_survival_pct").is_some());

    // Single-instrument honesty + promotion gate rejects tiny synthetic run.
    assert_eq!(v["promotion_gate"]["verdict_label"], "SINGLE_INSTRUMENT");
    assert_eq!(v["promotion_gate"]["demo_approved"], false);

    // --out file matches stdout JSON.
    let file_json: Value = serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(file_json, v);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_futures_missing_csv_produces_clear_error_and_nonzero_exit() {
    let tmp = make_temp_dir("missing_csv");
    let expected_path = tmp.join("MES.v.0.csv");

    let output = Command::new(env!("CARGO_BIN_EXE_pg-backtest"))
        .current_dir(workspace_root())
        .args([
            "--mode",
            "futures",
            "--profile",
            "lucid_flex_50k_funded",
            "--symbols",
            "MES",
            "--strategy",
            "vwap_prevday_fade",
            "--data-dir",
            tmp.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("MES.v.0.csv"),
        "expected missing path in stderr, got: {stderr}"
    );
    assert!(
        stderr.contains(&expected_path.display().to_string()),
        "expected full missing path in stderr, got: {stderr}"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_futures_requires_profile_and_rejects_mode_mismatch() {
    let no_profile = Command::new(env!("CARGO_BIN_EXE_pg-backtest"))
        .current_dir(workspace_root())
        .args([
            "--mode",
            "futures",
            "--symbols",
            "MES",
            "--strategy",
            "ny_orb_trend",
        ])
        .output()
        .unwrap();
    assert!(!no_profile.status.success());
    assert!(String::from_utf8_lossy(&no_profile.stderr).contains("--profile"));

    let mismatch = Command::new(env!("CARGO_BIN_EXE_pg-backtest"))
        .current_dir(workspace_root())
        .args([
            "--mode",
            "fx",
            "--profile",
            "lucid_flex_50k_funded",
            "--symbols",
            "EURUSD",
            "--strategy",
            "asian_sweep",
        ])
        .output()
        .unwrap();
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("conflicts"));
}
