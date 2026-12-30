//! Regression tests for T13: FundingPips Zero profile-driven Friday entry cutoff
//! and forced close across DST (EST/EDT), timer ticks, and backtests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use chrono::{Datelike, TimeZone, Utc, Weekday};
use pg_backtest::{run_single_symbol_backtest, CostModel};
use pg_compliance::{evaluate_compliance, AccountComplianceState, NewsCalendarStatus};
use pg_core::{Direction, InstrumentConfig, PropFirmProfile};
use pg_data::{Timeframe, UtcBar};
use pg_strategy::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
};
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

#[test]
fn fundingpips_zero_enforces_friday_cutoff_and_dst_aware_force_flat() {
    let profile = load_fp();

    // Thursday 2026-06-18 15:30 EDT (19:30 UTC) -> open for swing holding.
    let thu = Utc.with_ymd_and_hms(2026, 6, 18, 19, 30, 0).unwrap();
    let mut s = AccountComplianceState::new("fp_t13", &profile, thu).unwrap();
    let cal_thu = NewsCalendarStatus::Fresh {
        events: vec![],
        updated_at_utc: thu,
    };
    let d_thu = evaluate_compliance(
        &profile,
        &mut s,
        dec!(25000),
        dec!(25000),
        thu,
        None,
        &cal_thu,
    )
    .unwrap();
    assert!(
        d_thu.can_open_new_entry && !d_thu.should_emergency_flatten,
        "Mon-Thu must stay open on weekend-only flat window"
    );

    // Summer Friday 2026-06-19 14:45 EDT (18:45 UTC) -> entry halt (no new entries).
    let fri_halt = Utc.with_ymd_and_hms(2026, 6, 19, 18, 45, 0).unwrap();
    let cal_halt = NewsCalendarStatus::Fresh {
        events: vec![],
        updated_at_utc: fri_halt,
    };
    let d_halt = evaluate_compliance(
        &profile,
        &mut s,
        dec!(25000),
        dec!(25000),
        fri_halt,
        None,
        &cal_halt,
    )
    .unwrap();
    assert!(
        !d_halt.can_open_new_entry,
        "Friday after entry cutoff must block new entries"
    );
    assert!(!d_halt.should_emergency_flatten);

    // Summer Friday 2026-06-19 15:05 EDT (19:05 UTC) -> forced close!
    let fri_flat_edt = Utc.with_ymd_and_hms(2026, 6, 19, 19, 5, 0).unwrap();
    let cal_edt = NewsCalendarStatus::Fresh {
        events: vec![],
        updated_at_utc: fri_flat_edt,
    };
    let d_edt = evaluate_compliance(
        &profile,
        &mut s,
        dec!(25000),
        dec!(25000),
        fri_flat_edt,
        None,
        &cal_edt,
    )
    .unwrap();
    assert!(
        d_edt.should_emergency_flatten,
        "Friday force-flat window (EDT) must trigger EmergencyFlatten"
    );

    // Winter Friday 2026-01-16 15:05 EST (20:05 UTC) -> forced close under EST!
    let fri_flat_est = Utc.with_ymd_and_hms(2026, 1, 16, 20, 5, 0).unwrap();
    let mut s_est = AccountComplianceState::new("fp_t13_est", &profile, fri_flat_est).unwrap();
    let cal_est = NewsCalendarStatus::Fresh {
        events: vec![],
        updated_at_utc: fri_flat_est,
    };
    let d_est = evaluate_compliance(
        &profile,
        &mut s_est,
        dec!(25000),
        dec!(25000),
        fri_flat_est,
        None,
        &cal_est,
    )
    .unwrap();
    assert!(
        d_est.should_emergency_flatten,
        "Friday force-flat window (EST) must trigger EmergencyFlatten"
    );
}

struct EnterOnceThursdayStrategy {
    entered: bool,
}
impl Strategy for EnterOnceThursdayStrategy {
    fn id(&self) -> &'static str {
        "enter_once_thu"
    }
    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        if self.entered || ctx.open_position.is_some() {
            return StrategyDecision::Hold;
        }
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };
        if curr.open_time_utc.weekday() == Weekday::Thu {
            self.entered = true;
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: curr.close - dec!(15.00),
                take_profit: Some(curr.close + dec!(200.00)),
                reason: "hold into weekend test".to_owned(),
            });
        }
        StrategyDecision::Hold
    }
}

#[test]
fn fundingpips_zero_backtest_never_holds_position_over_weekend() {
    let profile = load_fp();
    let inst = load_xauusd();
    // H4 bars from Thu 2026-06-18 00:00 UTC through Mon 2026-06-22 12:00 UTC (skipping Sat/Sun gap).
    let mut bars = Vec::new();
    let mut ts = Utc.with_ymd_and_hms(2026, 6, 18, 0, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2026, 6, 22, 12, 0, 0).unwrap();
    while ts <= end {
        let wd = ts.weekday();
        let closed = wd == Weekday::Sat
            || (wd == Weekday::Fri && ts >= Utc.with_ymd_and_hms(2026, 6, 19, 20, 0, 0).unwrap())
            || (wd == Weekday::Sun && ts < Utc.with_ymd_and_hms(2026, 6, 21, 20, 0, 0).unwrap());
        if !closed {
            bars.push(UtcBar::new(
                "XAUUSD".to_owned(),
                Timeframe::H4,
                ts,
                dec!(2350.00),
                dec!(2352.00),
                dec!(2348.00),
                dec!(2351.00),
                100,
                15,
            ));
        }
        ts += chrono::Duration::hours(4);
    }

    let mut strat = EnterOnceThursdayStrategy { entered: false };
    let res = run_single_symbol_backtest(
        "fp_t13_bt",
        &profile,
        &inst,
        &bars,
        &bars,
        &CostModel::default(),
        &mut strat,
    )
    .unwrap();

    assert_eq!(
        res.trades.len(),
        1,
        "expected the Thursday position to be closed before weekend"
    );
    assert_eq!(res.trades[0].exit_reason, "emergency_flatten");
    let fri_close_utc = Utc.with_ymd_and_hms(2026, 6, 19, 21, 0, 0).unwrap();
    assert!(
        res.trades[0].exit_time_utc <= fri_close_utc,
        "position must close before Friday market close, closed at {}",
        res.trades[0].exit_time_utc
    );
}
