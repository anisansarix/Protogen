//! End-to-end **SYNTHETIC PIPELINE VERIFICATION ONLY** for the CME futures
//! backtest pipeline (`pg-data` Databento parser -> resample -> `pg-strategy`
//! RTH strategies -> `FuturesCostModel` -> `pg-compliance` -> `pg-risk` ->
//! `simulate_lucid_survival` -> `evaluate_promotion_gate`).
//!
//! **IMPORTANT:** All fixtures in this test are deterministic synthetic CSVs.
//! Results from this test prove plumbing correctness ONLY and MUST NEVER be
//! treated as evidence of live trading viability.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use chrono::{Duration, TimeZone, Utc};
use pg_backtest::{
    evaluate_promotion_gate, run_futures_backtest, simulate_lucid_survival, FuturesBacktestOptions,
    FuturesCostModel, MonteCarloConfig, PromotionGateInput, LUCID_FUTURES_MAX_DD_CAP_PCT,
};
use pg_core::{FuturesInstrumentConfig, PropFirmProfile};
use pg_data::{parse_databento_ohlcv_1m, FuturesBarSeries, Timeframe};
use pg_strategy::{GoldNyPullbackStrategy, NyOrbTrendStrategy, VwapPrevDayFadeStrategy};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn load_profile(name: &str) -> PropFirmProfile {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../config/prop_firms/{name}.toml"));
    PropFirmProfile::from_toml_file(&p).unwrap()
}

fn load_futures(symbol: &str) -> FuturesInstrumentConfig {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../config/futures/{symbol}.toml"));
    FuturesInstrumentConfig::from_toml_file(&p).unwrap()
}

/// Builds a deterministic 4-day synthetic Databento `GLBX.MDP3` `ohlcv-1m` CSV
/// covering `08:00..16:45 EDT` (with a contract roll on day 3) containing:
/// - Trend days for ORB breakout (`ny_orb_trend`)
/// - Stretch + rejection wicks for VWAP / PDH-PDL fade (`vwap_prevday_fade`)
/// - Pullback reclaims for COMEX gold momentum (`gold_ny_pullback`)
///
/// **Synthetic pipeline fixture only — NOT market data or live viability.**
fn build_synthetic_multiday_csv(
    front_contract: &str,
    next_contract: &str,
    base_price: Decimal,
    tick_size: Decimal,
) -> String {
    let mut csv = String::from(
        "ts_event,rtype,publisher_id,instrument_id,open,high,low,close,volume,symbol\n",
    );
    // 2026-06-15..2026-06-18 (Mon..Thu, EDT = UTC-4).
    // 08:00 EDT = 12:00 UTC .. 16:45 EDT = 20:45 UTC (525 1-minute bars/day).
    let mut prev_close = base_price;

    for day in 0i64..4 {
        let day_start = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap() + Duration::days(day);
        let (inst_id, contract) = if day >= 2 {
            if day == 2 {
                // Synthetic roll jump between front and next contract at start of day 3.
                prev_close += tick_size * dec!(20);
            }
            (42_002u32, next_contract)
        } else {
            (42_001u32, front_contract)
        };

        for min in 0i64..525 {
            let ts = day_start + Duration::minutes(min);
            let open = prev_close;

            // Deterministic intraday regime across each day:
            // - 0..90 (08:00..09:30): mild upward drift
            // - 90..120 (09:30..10:00): opening range oscillation
            // - 120..300 (10:00..13:00): trend expansion with periodic pullbacks
            // - 300..420 (13:00..15:00): mean-reverting pullback
            // - 420..525 (15:00..16:45): calm drift into 16:40 flat cutoff
            let delta_ticks = if min < 90 {
                if min % 3 == 0 {
                    dec!(2)
                } else {
                    dec!(-1)
                }
            } else if min < 120 {
                if (min / 5) % 2 == 0 {
                    dec!(2)
                } else {
                    dec!(-2)
                }
            } else if min < 300 {
                let sign = if day % 2 == 0 { dec!(1) } else { dec!(-1) };
                if min % 7 == 0 || min % 7 == 1 {
                    -sign * dec!(2)
                } else {
                    sign * dec!(3)
                }
            } else if min < 420 {
                let sign = if day % 2 == 0 { dec!(-1) } else { dec!(1) };
                if min % 5 == 0 {
                    -sign * dec!(2)
                } else {
                    sign * dec!(2)
                }
            } else if min % 2 == 0 {
                dec!(1)
            } else {
                dec!(-1)
            };

            let close = (open + delta_ticks * tick_size).max(tick_size * dec!(10));
            let wick = if min % 10 == 4 {
                tick_size * dec!(8)
            } else {
                tick_size * dec!(2)
            };
            let high = open.max(close) + wick;
            let low = (open.min(close) - tick_size * dec!(2)).max(tick_size);
            let vol = 120u64 + u64::try_from((min % 15) * 10).unwrap_or(0);

            csv.push_str(&format!(
                "{},33,1,{inst_id},{open},{high},{low},{close},{vol},{contract}\n",
                ts.to_rfc3339()
            ));
            prev_close = close;
        }
    }

    csv
}

fn load_synthetic_series(
    root: &str,
    front: &str,
    next: &str,
    base: Decimal,
    tick: Decimal,
) -> (FuturesBarSeries, FuturesBarSeries) {
    let csv = build_synthetic_multiday_csv(front, next, base, tick);
    let m1 = parse_databento_ohlcv_1m(&csv, root).unwrap();
    assert_eq!(m1.roll_indices.len(), 1);
    let m5 = m1.resample(Timeframe::M5).unwrap();
    let h1 = m1.resample(Timeframe::H1).unwrap();
    (m5, h1)
}

#[test]
fn synthetic_futures_pipeline_e2e_all_three_strategies_and_lucid_gate() {
    let flex_eval = load_profile("lucid_flex_50k_eval");
    let flex_funded = load_profile("lucid_flex_50k_funded");
    let pro_funded = load_profile("lucid_pro_50k_funded");

    let mes = load_futures("MES");
    let mnq = load_futures("MNQ");
    let mgc = load_futures("MGC");

    let (mes_m5, mes_h1) =
        load_synthetic_series("MES", "MESM26", "MESU26", dec!(5500.00), dec!(0.25));
    let (mnq_m5, mnq_h1) =
        load_synthetic_series("MNQ", "MNQM26", "MNQU26", dec!(20000.00), dec!(0.25));
    let (mgc_m5, mgc_h1) =
        load_synthetic_series("MGC", "MGCM26", "MGCQ26", dec!(3200.0), dec!(0.10));

    let base_cost = FuturesCostModel::default();
    let stress_cost = base_cost.stressed_15x();
    let opts = FuturesBacktestOptions::default();

    // 1. NyOrbTrendStrategy on MES and MNQ (baseline + 1.5x stress).
    let mut orb_mes = NyOrbTrendStrategy::default();
    let res_orb_mes = run_futures_backtest(
        "synth_flex_eval",
        &flex_eval,
        &mes,
        &mes_m5,
        &mes_h1.bars,
        &base_cost,
        &opts,
        &mut orb_mes,
    )
    .unwrap();
    assert_eq!(res_orb_mes.metrics.total_swap_usd, Decimal::ZERO);
    assert!(res_orb_mes.eod_closes_processed >= 4);
    assert_eq!(res_orb_mes.active_scaling_cap_micros, Some(20));

    let mut orb_mnq = NyOrbTrendStrategy::default();
    let res_orb_mnq = run_futures_backtest(
        "synth_flex_funded",
        &flex_funded,
        &mnq,
        &mnq_m5,
        &mnq_h1.bars,
        &stress_cost,
        &opts,
        &mut orb_mnq,
    )
    .unwrap();
    assert_eq!(res_orb_mnq.metrics.total_swap_usd, Decimal::ZERO);
    assert!(res_orb_mnq.eod_closes_processed >= 4);

    // 2. VwapPrevDayFadeStrategy on MES and MGC.
    let mut vwap_mes = VwapPrevDayFadeStrategy::default();
    let res_vwap_mes = run_futures_backtest(
        "synth_pro_funded",
        &pro_funded,
        &mes,
        &mes_m5,
        &mes_h1.bars,
        &base_cost,
        &opts,
        &mut vwap_mes,
    )
    .unwrap();
    assert_eq!(res_vwap_mes.metrics.total_swap_usd, Decimal::ZERO);
    assert_eq!(res_vwap_mes.active_scaling_cap_micros, None); // LucidPro full 4/40

    let mut vwap_mgc = VwapPrevDayFadeStrategy::default();
    let res_vwap_mgc = run_futures_backtest(
        "synth_flex_funded",
        &flex_funded,
        &mgc,
        &mgc_m5,
        &mgc_h1.bars,
        &base_cost,
        &opts,
        &mut vwap_mgc,
    )
    .unwrap();
    assert_eq!(res_vwap_mgc.metrics.total_swap_usd, Decimal::ZERO);

    // 3. GoldNyPullbackStrategy on MGC (baseline + 1.5x stress).
    let mut gold_mgc = GoldNyPullbackStrategy::default();
    let res_gold_mgc = run_futures_backtest(
        "synth_flex_funded",
        &flex_funded,
        &mgc,
        &mgc_m5,
        &mgc_h1.bars,
        &base_cost,
        &opts,
        &mut gold_mgc,
    )
    .unwrap();
    assert_eq!(res_gold_mgc.metrics.total_swap_usd, Decimal::ZERO);
    assert!(res_gold_mgc.eod_closes_processed >= 4);

    let mut gold_mgc_stress = GoldNyPullbackStrategy::default();
    let res_gold_stress = run_futures_backtest(
        "synth_flex_funded",
        &flex_funded,
        &mgc,
        &mgc_m5,
        &mgc_h1.bars,
        &stress_cost,
        &opts,
        &mut gold_mgc_stress,
    )
    .unwrap();
    assert_eq!(res_gold_stress.metrics.total_swap_usd, Decimal::ZERO);

    // Collect realized R-multiples across synthetic runs (all zero-swap, non-microscalp).
    let all_trades = res_orb_mes
        .trades
        .iter()
        .chain(res_orb_mnq.trades.iter())
        .chain(res_vwap_mes.trades.iter())
        .chain(res_vwap_mgc.trades.iter())
        .chain(res_gold_mgc.trades.iter())
        .collect::<Vec<_>>();
    for t in &all_trades {
        assert_eq!(t.swap_usd, Decimal::ZERO);
        assert!(t.commission_usd < Decimal::ZERO);
        assert!(t.lot_size.fract().is_zero());
        assert!(t.lot_size >= Decimal::ONE);
    }

    // 4. Feed R-multiples through simulate_lucid_survival across all three Lucid profiles.
    // (Fallback vector is strictly for plumbing verification if synthetic pattern yields 0 trades.)
    let r_sample: Vec<Decimal> = if all_trades.is_empty() {
        vec![dec!(1.5), dec!(-1.0)]
    } else {
        all_trades.iter().map(|t| t.r_multiple).collect()
    };
    let mc_cfg = MonteCarloConfig {
        simulations: 100,
        seed: 20261230,
        max_trades_per_sim: 200,
        risk_per_trade_pct: dec!(0.0020),
    };
    for profile in [&flex_eval, &flex_funded, &pro_funded] {
        let mc = simulate_lucid_survival(&r_sample, profile, &mc_cfg);
        assert_eq!(mc.simulations, 100);
        assert_eq!(
            mc.payout_survival_pct + mc.breach_pct + mc.timeout_pct,
            Decimal::ONE
        );
    }

    // 5. Promotion gate MUST REJECT synthetic tiny-sample runs (honesty invariant:
    //    never claim viability from synthetic fixtures!).
    let multi_gate = evaluate_promotion_gate(&PromotionGateInput {
        strategy_id: "ny_orb_trend_SYNTHETIC_ONLY".to_owned(),
        distinct_pairs_tested: 2,
        in_sample_pf: res_orb_mes.metrics.profit_factor,
        oos_trades: res_orb_mes.metrics.total_trades + res_orb_mnq.metrics.total_trades,
        oos_pf: res_orb_mes.metrics.profit_factor,
        cost_stress_15x_pf: res_orb_mnq.metrics.profit_factor,
        swap_modeled: false,
        max_trailing_dd_pct: res_orb_mes
            .metrics
            .max_trailing_dd_pct
            .max(res_orb_mnq.metrics.max_trailing_dd_pct),
        max_portfolio_correlation: dec!(0.20),
        swap_required: false,
        max_dd_cap_pct: LUCID_FUTURES_MAX_DD_CAP_PCT,
        min_instruments: 3,
        single_instrument_only: false,
        microscalp_profit_share_pct: res_orb_mes.microscalp_profit_share_pct,
        simulated_breaches: usize::from(res_orb_mes.breached || res_orb_mnq.breached),
    });
    assert!(!multi_gate.demo_approved);
    assert_eq!(multi_gate.verdict_label, "MULTI_INSTRUMENT");

    let single_gate = evaluate_promotion_gate(&PromotionGateInput {
        strategy_id: "gold_ny_pullback_SYNTHETIC_ONLY".to_owned(),
        distinct_pairs_tested: 1,
        in_sample_pf: res_gold_mgc.metrics.profit_factor,
        oos_trades: res_gold_mgc.metrics.total_trades,
        oos_pf: res_gold_mgc.metrics.profit_factor,
        cost_stress_15x_pf: res_gold_stress.metrics.profit_factor,
        swap_modeled: false,
        max_trailing_dd_pct: res_gold_mgc.metrics.max_trailing_dd_pct,
        max_portfolio_correlation: dec!(0.15),
        swap_required: false,
        max_dd_cap_pct: LUCID_FUTURES_MAX_DD_CAP_PCT,
        min_instruments: 1,
        single_instrument_only: true,
        microscalp_profit_share_pct: res_gold_mgc.microscalp_profit_share_pct,
        simulated_breaches: usize::from(res_gold_mgc.breached),
    });
    assert!(!single_gate.demo_approved);
    assert_eq!(single_gate.verdict_label, "SINGLE_INSTRUMENT");
}
