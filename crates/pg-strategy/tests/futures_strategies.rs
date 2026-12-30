//! Integration tests for RTH-bounded CME futures strategies and exact `vwap`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use pg_core::{parse_tz, CorrelationGroup, Direction, FuturesInstrumentConfig};
use pg_data::{Timeframe, UtcBar};
use pg_strategy::{
    vwap, FuturesStrategy, FuturesStrategyContext, GoldNyPullbackStrategy, NyOrbTrendStrategy,
    PositionSyncState, StrategyDecision, StrategyExitReason, VwapPrevDayFadeStrategy,
};
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn mes_spec() -> FuturesInstrumentConfig {
    FuturesInstrumentConfig {
        symbol: "MES".to_owned(),
        exchange: "CME".to_owned(),
        correlation_group: CorrelationGroup::UsEquityIndex,
        digits: 2,
        tick_size: dec!(0.25),
        tick_value_usd: dec!(1.25),
        point_value_usd: dec!(5.00),
        volume_min: dec!(1),
        volume_max: dec!(40),
        volume_step: dec!(1),
        micro_equivalent_weight: 1,
        commission_per_side_usd: dec!(0.25),
        exchange_fee_per_side_usd: dec!(0.35),
        nfa_fee_per_side_usd: dec!(0.02),
        intraday_margin_usd: dec!(50.00),
        default_risk_factor: dec!(1.00),
        max_trades_per_day: Some(2),
        default_spread_ticks: 1,
        contract_months: vec!["H".into(), "M".into(), "U".into(), "Z".into()],
    }
}

fn mgc_spec() -> FuturesInstrumentConfig {
    FuturesInstrumentConfig {
        symbol: "MGC".to_owned(),
        exchange: "COMEX".to_owned(),
        correlation_group: CorrelationGroup::Metals,
        digits: 1,
        tick_size: dec!(0.10),
        tick_value_usd: dec!(1.00),
        point_value_usd: dec!(10.00),
        volume_min: dec!(1),
        volume_max: dec!(40),
        volume_step: dec!(1),
        micro_equivalent_weight: 1,
        commission_per_side_usd: dec!(0.25),
        exchange_fee_per_side_usd: dec!(0.50),
        nfa_fee_per_side_usd: dec!(0.02),
        intraday_margin_usd: dec!(100.00),
        default_risk_factor: dec!(1.00),
        max_trades_per_day: Some(2),
        default_spread_ticks: 2,
        contract_months: vec!["G".into(), "J".into(), "M".into(), "Q".into(), "Z".into()],
    }
}

fn ny_utc(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> DateTime<Utc> {
    let naive = NaiveDate::from_ymd_opt(y, m, d)
        .unwrap()
        .and_hms_opt(hh, mm, 0)
        .unwrap();
    let tz = parse_tz("America/New_York").unwrap();
    tz.from_local_datetime(&naive)
        .single()
        .unwrap()
        .with_timezone(&Utc)
}

#[allow(clippy::too_many_arguments)]
fn bar(
    symbol: &str,
    tf: Timeframe,
    open_utc: DateTime<Utc>,
    o: Decimal,
    h: Decimal,
    l: Decimal,
    c: Decimal,
    vol: u64,
) -> UtcBar {
    UtcBar::new(symbol.to_owned(), tf, open_utc, o, h, l, c, vol, 1)
}

fn assert_tick_multiple(price: Decimal, tick_size: Decimal) {
    let steps = price / tick_size;
    assert!(
        steps.fract().is_zero(),
        "price {price} is not an exact multiple of tick_size {tick_size}"
    );
}

fn assert_valid_entry(
    decision: &StrategyDecision,
    expected_dir: Direction,
    tick_size: Decimal,
) -> (Decimal, Decimal, Option<Decimal>) {
    match decision {
        StrategyDecision::Enter(intent) => {
            assert_eq!(intent.direction, expected_dir);
            assert!(intent.stop_loss > Decimal::ZERO);
            assert_tick_multiple(intent.stop_loss, tick_size);
            if let Some(tp) = intent.take_profit {
                assert_tick_multiple(tp, tick_size);
            }
            match expected_dir {
                Direction::Long => {
                    assert!(
                        intent.stop_loss < intent.entry_price,
                        "Long SL {} must be < entry {}",
                        intent.stop_loss,
                        intent.entry_price
                    );
                    if let Some(tp) = intent.take_profit {
                        assert!(tp > intent.entry_price);
                    }
                }
                Direction::Short => {
                    assert!(
                        intent.stop_loss > intent.entry_price,
                        "Short SL {} must be > entry {}",
                        intent.stop_loss,
                        intent.entry_price
                    );
                    if let Some(tp) = intent.take_profit {
                        assert!(tp < intent.entry_price);
                    }
                }
            }
            (intent.entry_price, intent.stop_loss, intent.take_profit)
        }
        other => panic!("expected Enter({expected_dir:?}), got {other:?}"),
    }
}

fn build_ny_orb_htf_trend(end_close_utc: DateTime<Utc>, bullish: bool) -> Vec<UtcBar> {
    let mut out = Vec::new();
    let mut p = if bullish {
        dec!(5400.00)
    } else {
        dec!(5600.00)
    };
    let step = if bullish { dec!(1.00) } else { dec!(-1.00) };
    for i in (1..=60).rev() {
        let open_utc = end_close_utc - Duration::hours(i);
        let o = p;
        let c = p + step;
        let h = o.max(c) + dec!(0.50);
        let l = o.min(c) - dec!(0.50);
        out.push(bar("MES", Timeframe::H1, open_utc, o, h, l, c, 1000));
        p = c;
    }
    out
}

/// Builds a monotonic uptrend warmup ending right before `end_open_utc` on M5 bars.
fn build_ny_orb_long_fixture(date: (i32, u32, u32)) -> Vec<UtcBar> {
    let (y, m, d) = date;
    let mut bars = Vec::new();
    // 55 M5 bars ending at 09:25 ET -> strong uptrend so fast EMA > slow EMA.
    let start_0925 = ny_utc(y, m, d, 9, 25);
    let mut p = dec!(5400.00);
    for i in (0..55).rev() {
        let t = start_0925 - Duration::minutes(5 * i);
        let o = p;
        let c = p + dec!(0.50);
        bars.push(bar(
            "MES",
            Timeframe::M5,
            t,
            o,
            c + dec!(0.75),
            o - dec!(0.50),
            c,
            200,
        ));
        p = c;
    }
    // Opening range 09:30..10:00 ET (6 M5 bars), range = [5426.50, 5432.00] (width = 5.50).
    let orb_prices = [
        (dec!(5427.50), dec!(5430.00), dec!(5426.50), dec!(5429.00)),
        (dec!(5429.00), dec!(5431.50), dec!(5428.00), dec!(5430.50)),
        (dec!(5430.50), dec!(5432.00), dec!(5429.00), dec!(5430.00)),
        (dec!(5430.00), dec!(5431.00), dec!(5427.50), dec!(5428.50)),
        (dec!(5428.50), dec!(5431.25), dec!(5428.00), dec!(5430.75)),
        (dec!(5430.75), dec!(5431.75), dec!(5429.50), dec!(5431.25)),
    ];
    for (idx, &(o, h, l, c)) in orb_prices.iter().enumerate() {
        let t = ny_utc(y, m, d, 9, 30) + Duration::minutes(5 * idx as i64);
        bars.push(bar("MES", Timeframe::M5, t, o, h, l, c, 350));
    }
    // Breakout bar at 10:00 ET closing at 5433.50 (> 5432.00).
    bars.push(bar(
        "MES",
        Timeframe::M5,
        ny_utc(y, m, d, 10, 0),
        dec!(5431.25),
        dec!(5434.00),
        dec!(5431.00),
        dec!(5433.50),
        500,
    ));
    bars
}

#[test]
fn ny_orb_trend_enters_long_in_summer_and_winter_dst_and_respects_windows() {
    let inst = mes_spec();
    for date in [(2026, 6, 15), (2026, 1, 15)] {
        let bars = build_ny_orb_long_fixture(date);
        let curr = bars.last().unwrap();
        let mut strat = NyOrbTrendStrategy::default();

        // Zero lookahead: if now_utc is before the breakout bar closes, strategy must NOT see it.
        let unclosed_now = curr.open_time_utc + Duration::minutes(4);
        let d_unclosed = strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: unclosed_now,
            instrument: &inst,
            ltf_bars: &bars,
            htf_bars: &[],
            open_position: None,
        });
        assert_eq!(d_unclosed, StrategyDecision::Hold);

        // Once closed at 10:05 ET (14:05 UTC summer / 15:05 UTC winter):
        // Missing HTF MUST fail closed (Hold) rather than falling back to LTF.
        let closed_now = curr.close_time_utc();
        assert_eq!(
            strat.on_closed_bar(&FuturesStrategyContext {
                now_utc: closed_now,
                instrument: &inst,
                ltf_bars: &bars,
                htf_bars: &[],
                open_position: None,
            }),
            StrategyDecision::Hold
        );
        let htf = build_ny_orb_htf_trend(closed_now, true);
        let d = strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: closed_now,
            instrument: &inst,
            ltf_bars: &bars,
            htf_bars: &htf,
            open_position: None,
        });
        assert_valid_entry(&d, Direction::Long, inst.tick_size);

        // Flat exit emitted at exactly 16:15 ET (DST-aware).
        let open_pos = PositionSyncState {
            symbol: "MES".to_owned(),
            direction: Direction::Long,
            entry_price: dec!(5433.50),
            stop_loss: dec!(5429.00),
            take_profit: Some(dec!(5442.50)),
            opened_at_utc: closed_now,
        };
        let at_1614 = ny_utc(date.0, date.1, date.2, 16, 14);
        assert_eq!(
            strat.on_closed_bar(&FuturesStrategyContext {
                now_utc: at_1614,
                instrument: &inst,
                ltf_bars: &bars,
                htf_bars: &[],
                open_position: Some(&open_pos),
            }),
            StrategyDecision::Hold
        );
        let at_1615 = ny_utc(date.0, date.1, date.2, 16, 15);
        assert_eq!(
            strat.on_closed_bar(&FuturesStrategyContext {
                now_utc: at_1615,
                instrument: &inst,
                ltf_bars: &bars,
                htf_bars: &[],
                open_position: Some(&open_pos),
            }),
            StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat)
        );
    }
}

#[test]
fn ny_orb_trend_blocks_after_1330_et_and_caps_daily_trades() {
    let inst = mes_spec();
    let mut bars = build_ny_orb_long_fixture((2026, 6, 15));
    // Move breakout bar to 13:30 ET -> must hold.
    let late_bar = bars.pop().unwrap();
    let late_open = ny_utc(2026, 6, 15, 13, 30);
    bars.push(bar(
        "MES",
        Timeframe::M5,
        late_open,
        late_bar.open,
        late_bar.high,
        late_bar.low,
        late_bar.close,
        late_bar.tick_volume,
    ));
    let mut strat = NyOrbTrendStrategy::default();
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: late_open + Duration::minutes(5),
            instrument: &inst,
            ltf_bars: &bars,
            htf_bars: &[],
            open_position: None,
        }),
        StrategyDecision::Hold
    );

    // Enforce max_trades_per_day = 1.
    let mut strat_cap = NyOrbTrendStrategy::default();
    strat_cap.max_trades_per_day = 1;
    let bars_ok = build_ny_orb_long_fixture((2026, 6, 15));
    let htf_ok = build_ny_orb_htf_trend(bars_ok.last().unwrap().close_time_utc(), true);
    let first = strat_cap.on_closed_bar(&FuturesStrategyContext {
        now_utc: bars_ok.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &bars_ok,
        htf_bars: &htf_ok,
        open_position: None,
    });
    assert_valid_entry(&first, Direction::Long, inst.tick_size);

    let second = strat_cap.on_closed_bar(&FuturesStrategyContext {
        now_utc: bars_ok.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &bars_ok,
        htf_bars: &htf_ok,
        open_position: None,
    });
    assert_eq!(second, StrategyDecision::Hold);
}

#[test]
fn ny_orb_trend_enters_short_and_sync_hydrates_cap() {
    let inst = mes_spec();
    let (y, m, d) = (2026, 6, 16);
    let mut bars = Vec::new();
    let start_0925 = ny_utc(y, m, d, 9, 25);
    let mut p = dec!(5600.00);
    for i in (0..55).rev() {
        let t = start_0925 - Duration::minutes(5 * i);
        let o = p;
        let c = p - dec!(0.50);
        bars.push(bar(
            "MES",
            Timeframe::M5,
            t,
            o,
            o + dec!(0.50),
            c - dec!(0.75),
            c,
            200,
        ));
        p = c;
    }
    let orb = [
        (dec!(5572.50), dec!(5574.00), dec!(5570.00), dec!(5571.00)),
        (dec!(5571.00), dec!(5573.00), dec!(5569.50), dec!(5570.50)),
        (dec!(5570.50), dec!(5572.50), dec!(5569.00), dec!(5571.50)),
    ];
    for (idx, &(o, h, l, c)) in orb.iter().enumerate() {
        let t = ny_utc(y, m, d, 9, 30) + Duration::minutes(5 * idx as i64);
        bars.push(bar("MES", Timeframe::M5, t, o, h, l, c, 300));
    }
    bars.push(bar(
        "MES",
        Timeframe::M5,
        ny_utc(y, m, d, 10, 15),
        dec!(5571.50),
        dec!(5571.75),
        dec!(5567.00),
        dec!(5567.50),
        600,
    ));

    let mut strat = NyOrbTrendStrategy::default();
    let htf_short = build_ny_orb_htf_trend(bars.last().unwrap().close_time_utc(), false);
    let dec_short = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: bars.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &bars,
        htf_bars: &htf_short,
        open_position: None,
    });
    assert_valid_entry(&dec_short, Direction::Short, inst.tick_size);

    // Hydrating an existing trade with cap=1 blocks re-entry on same CME session date.
    let mut restarted = NyOrbTrendStrategy::default();
    restarted.max_trades_per_day = 1;
    restarted.sync_from_position(Some(&PositionSyncState {
        symbol: "MES".to_owned(),
        direction: Direction::Short,
        entry_price: dec!(5567.50),
        stop_loss: dec!(5572.00),
        take_profit: Some(dec!(5558.50)),
        opened_at_utc: ny_utc(y, m, d, 10, 20),
    }));
    assert_eq!(
        restarted.on_closed_bar(&FuturesStrategyContext {
            now_utc: bars.last().unwrap().close_time_utc(),
            instrument: &inst,
            ltf_bars: &bars,
            htf_bars: &htf_short,
            open_position: None,
        }),
        StrategyDecision::Hold
    );
}

fn build_vwap_fade_fixture(date: (i32, u32, u32), short_sweep: bool) -> Vec<UtcBar> {
    let (y, m, d) = date;
    let mut bars = Vec::new();
    // Prior CME day bars (previous calendar day, 10:00..11:45 ET, 8 M15 bars).
    let prev_day = NaiveDate::from_ymd_opt(y, m, d)
        .unwrap()
        .pred_opt()
        .unwrap();
    for i in 0..8 {
        let tz = parse_tz("America/New_York").unwrap();
        let t = tz
            .from_local_datetime(&prev_day.and_hms_opt(10, 0, 0).unwrap())
            .single()
            .unwrap()
            .with_timezone(&Utc)
            + Duration::minutes(15 * i);
        bars.push(bar(
            "MES",
            Timeframe::M15,
            t,
            dec!(5500.00),
            dec!(5510.00),
            dec!(5490.00),
            dec!(5502.00),
            400,
        ));
    }
    // Today's 09:30 ET bars (tight range around 5500 so VWAP ~ 5500 and ATR ~ 3.00).
    for i in 0..10 {
        let t = ny_utc(y, m, d, 9, 30) + Duration::minutes(5 * i);
        bars.push(bar(
            "MES",
            Timeframe::M5,
            t,
            dec!(5499.50),
            dec!(5501.50),
            dec!(5498.50),
            dec!(5500.00),
            600,
        ));
    }
    // Trigger bar at 10:20 ET (after 09:45, before 14:30).
    let t_trig = ny_utc(y, m, d, 10, 20);
    if short_sweep {
        // Sweeps above PDH (5510) and VWAP (~5500), rejects back down with long upper wick.
        bars.push(bar(
            "MES",
            Timeframe::M5,
            t_trig,
            dec!(5505.00),
            dec!(5513.00),
            dec!(5504.00),
            dec!(5504.50),
            900,
        ));
    } else {
        // Sweeps below PDL (5490) and VWAP (~5500), reclaims upward with long lower wick.
        bars.push(bar(
            "MES",
            Timeframe::M5,
            t_trig,
            dec!(5495.00),
            dec!(5496.00),
            dec!(5487.00),
            dec!(5495.50),
            900,
        ));
    }
    bars
}

#[test]
fn vwap_prevday_fade_triggers_short_and_long_rejections_and_skips_opening_15m() {
    let inst = mes_spec();
    let short_bars = build_vwap_fade_fixture((2026, 6, 17), true);
    let mut strat = VwapPrevDayFadeStrategy::default();

    // Unclosed bar ignored (zero lookahead).
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: short_bars.last().unwrap().open_time_utc + Duration::minutes(2),
            instrument: &inst,
            ltf_bars: &short_bars,
            htf_bars: &[],
            open_position: None,
        }),
        StrategyDecision::Hold
    );

    let d_short = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: short_bars.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &short_bars,
        htf_bars: &[],
        open_position: None,
    });
    assert_valid_entry(&d_short, Direction::Short, inst.tick_size);

    // Long PDL sweep fade.
    let long_bars = build_vwap_fade_fixture((2026, 6, 17), false);
    let mut strat_long = VwapPrevDayFadeStrategy::default();
    let d_long = strat_long.on_closed_bar(&FuturesStrategyContext {
        now_utc: long_bars.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &long_bars,
        htf_bars: &[],
        open_position: None,
    });
    assert_valid_entry(&d_long, Direction::Long, inst.tick_size);

    // Flat cutoff at 16:15 ET.
    let open_pos = PositionSyncState {
        symbol: "MES".to_owned(),
        direction: Direction::Short,
        entry_price: dec!(5504.50),
        stop_loss: dec!(5514.50),
        take_profit: Some(dec!(5490.00)),
        opened_at_utc: short_bars.last().unwrap().close_time_utc(),
    };
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: ny_utc(2026, 6, 17, 16, 15),
            instrument: &inst,
            ltf_bars: &short_bars,
            htf_bars: &[],
            open_position: Some(&open_pos),
        }),
        StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat)
    );
}

#[test]
fn vwap_prevday_fade_skips_first_15m_after_1430_and_zero_volume() {
    let inst = mes_spec();
    // Test 09:40 ET (inside opening 15m impulse -> must hold).
    let mut early = build_vwap_fade_fixture((2026, 6, 17), true);
    let trig = early.pop().unwrap();
    let t_0940 = ny_utc(2026, 6, 17, 9, 40);
    early.push(bar(
        "MES",
        Timeframe::M5,
        t_0940,
        trig.open,
        trig.high,
        trig.low,
        trig.close,
        trig.tick_volume,
    ));
    let mut strat = VwapPrevDayFadeStrategy::default();
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: t_0940 + Duration::minutes(5),
            instrument: &inst,
            ltf_bars: &early,
            htf_bars: &[],
            open_position: None,
        }),
        StrategyDecision::Hold
    );

    // Test 14:30 ET (past entry window -> must hold).
    let mut late = build_vwap_fade_fixture((2026, 6, 17), true);
    let trig = late.pop().unwrap();
    let t_1430 = ny_utc(2026, 6, 17, 14, 30);
    late.push(bar(
        "MES",
        Timeframe::M5,
        t_1430,
        trig.open,
        trig.high,
        trig.low,
        trig.close,
        trig.tick_volume,
    ));
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: t_1430 + Duration::minutes(5),
            instrument: &inst,
            ltf_bars: &late,
            htf_bars: &[],
            open_position: None,
        }),
        StrategyDecision::Hold
    );

    // Test zero volume (VWAP unavailable -> fail-closed Hold).
    let zero_vol: Vec<UtcBar> = build_vwap_fade_fixture((2026, 6, 17), true)
        .into_iter()
        .map(|mut b| {
            b.tick_volume = 0;
            b
        })
        .collect();
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: zero_vol.last().unwrap().close_time_utc(),
            instrument: &inst,
            ltf_bars: &zero_vol,
            htf_bars: &[],
            open_position: None,
        }),
        StrategyDecision::Hold
    );
}

fn build_gold_pullback_fixture(
    date: (i32, u32, u32),
    open_hh: u32,
    open_mm: u32,
) -> (Vec<UtcBar>, Vec<UtcBar>) {
    let (y, m, d) = date;
    // HTF uptrend (60 H1 bars rising smoothly).
    let htf_end = ny_utc(y, m, d, open_hh, 0) - Duration::hours(1);
    let mut htf = Vec::new();
    let mut hp = dec!(2600.0);
    for i in (0..60).rev() {
        let t = htf_end - Duration::hours(i);
        let o = hp;
        let c = hp + dec!(1.0);
        htf.push(bar(
            "MGC",
            Timeframe::H1,
            t,
            o,
            c + dec!(1.5),
            o - dec!(1.0),
            c,
            1000,
        ));
        hp = c;
    }

    // LTF M5 bars drifting gently up, then pulling back below EMA and reclaiming.
    let trig_open = ny_utc(y, m, d, open_hh, open_mm);
    let mut ltf = Vec::new();
    let mut lp = dec!(2650.0);
    for i in (2..30).rev() {
        let t = trig_open - Duration::minutes(5 * i);
        let o = lp;
        let c = lp + dec!(0.3);
        ltf.push(bar(
            "MGC",
            Timeframe::M5,
            t,
            o,
            c + dec!(0.8),
            o - dec!(0.8),
            c,
            300,
        ));
        lp = c;
    }
    // Prev bar dips below fast EMA (~2655.5).
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        trig_open - Duration::minutes(5),
        lp,
        lp + dec!(0.2),
        lp - dec!(4.0),
        lp - dec!(1.5),
        400,
    ));
    // Trigger bar reclaims above fast EMA bullishly.
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        trig_open,
        lp - dec!(1.2),
        lp + dec!(2.5),
        lp - dec!(1.5),
        lp + dec!(2.0),
        500,
    ));
    (ltf, htf)
}

#[test]
fn gold_ny_pullback_enforces_comex_window_trailing_and_flat_cutoff() {
    let inst = mgc_spec();
    // 08:15 ET is before COMEX 08:20 open -> Hold.
    let (ltf_early, htf_early) = build_gold_pullback_fixture((2026, 6, 18), 8, 15);
    let mut strat = GoldNyPullbackStrategy::default();
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: ltf_early.last().unwrap().close_time_utc(),
            instrument: &inst,
            ltf_bars: &ltf_early,
            htf_bars: &htf_early,
            open_position: None,
        }),
        StrategyDecision::Hold
    );

    // 13:00 ET is past entry window -> Hold.
    let (ltf_late, htf_late) = build_gold_pullback_fixture((2026, 6, 18), 13, 0);
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: ltf_late.last().unwrap().close_time_utc(),
            instrument: &inst,
            ltf_bars: &ltf_late,
            htf_bars: &htf_late,
            open_position: None,
        }),
        StrategyDecision::Hold
    );

    // 08:20 ET -> valid Long entry on MGC with exact 0.10 tick alignment.
    let (mut ltf, htf) = build_gold_pullback_fixture((2026, 6, 18), 8, 20);
    let d = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: ltf.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &ltf,
        htf_bars: &htf,
        open_position: None,
    });
    let (entry, sl, tp) = assert_valid_entry(&d, Direction::Long, inst.tick_size);

    // Simulate favorable rally beyond +1.0R -> breakeven trail first.
    let risk_dist = entry - sl;
    let rally_open = ltf.last().unwrap().close_time_utc();
    let rally_close = entry + risk_dist + dec!(0.5);
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        rally_open,
        entry,
        rally_close + dec!(0.5),
        entry - dec!(0.2),
        rally_close,
        450,
    ));
    let pos = PositionSyncState {
        symbol: "MGC".to_owned(),
        direction: Direction::Long,
        entry_price: entry,
        stop_loss: sl,
        take_profit: tp,
        opened_at_utc: rally_open,
    };
    let trail_be = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: ltf.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &ltf,
        htf_bars: &htf,
        open_position: Some(&pos),
    });
    match trail_be {
        StrategyDecision::TrailStopLoss { new_stop_loss } => {
            assert!(new_stop_loss > sl, "trailing SL must tighten favorably");
            assert!(new_stop_loss >= entry);
            assert_tick_multiple(new_stop_loss, inst.tick_size);
        }
        other => panic!("expected TrailStopLoss, got {other:?}"),
    }

    // Favorable-only check: after strong rally, pulling back must NEVER widen SL.
    let strong_open = ltf.last().unwrap().close_time_utc();
    let strong_close = entry + dec!(15.0);
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        strong_open,
        rally_close,
        strong_close + dec!(0.5),
        rally_close - dec!(0.2),
        strong_close,
        450,
    ));
    let pos_tight = PositionSyncState {
        stop_loss: entry + dec!(14.0),
        ..pos.clone()
    };
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: ltf.last().unwrap().close_time_utc(),
            instrument: &inst,
            ltf_bars: &ltf,
            htf_bars: &htf,
            open_position: Some(&pos_tight),
        }),
        StrategyDecision::Hold
    );

    // Flat cutoff at 16:15 ET.
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: ny_utc(2026, 6, 18, 16, 15),
            instrument: &inst,
            ltf_bars: &ltf,
            htf_bars: &htf,
            open_position: Some(&pos_tight),
        }),
        StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat)
    );
}

#[test]
fn gold_ny_pullback_short_entry_and_favorable_short_trail() {
    let inst = mgc_spec();
    let (y, m, d) = (2026, 1, 20); // Winter EST (UTC-5)
    let htf_end = ny_utc(y, m, d, 9, 0) - Duration::hours(1);
    let mut htf = Vec::new();
    let mut hp = dec!(2720.0);
    for i in (0..60).rev() {
        let t = htf_end - Duration::hours(i);
        let o = hp;
        let c = hp - dec!(1.0);
        htf.push(bar(
            "MGC",
            Timeframe::H1,
            t,
            o,
            o + dec!(1.0),
            c - dec!(1.5),
            c,
            1000,
        ));
        hp = c;
    }

    let trig_open = ny_utc(y, m, d, 9, 30);
    let mut ltf = Vec::new();
    let mut lp = dec!(2670.0);
    for i in (2..30).rev() {
        let t = trig_open - Duration::minutes(5 * i);
        let o = lp;
        let c = lp - dec!(0.3);
        ltf.push(bar(
            "MGC",
            Timeframe::M5,
            t,
            o,
            o + dec!(0.8),
            c - dec!(0.8),
            c,
            300,
        ));
        lp = c;
    }
    // Pullback rally above LTF EMA, then bearish rejection below EMA.
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        trig_open - Duration::minutes(5),
        lp,
        lp + dec!(4.0),
        lp - dec!(0.2),
        lp + dec!(1.5),
        400,
    ));
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        trig_open,
        lp + dec!(1.2),
        lp + dec!(1.5),
        lp - dec!(2.5),
        lp - dec!(2.0),
        500,
    ));

    let mut strat = GoldNyPullbackStrategy::default();
    let d_short = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: ltf.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &ltf,
        htf_bars: &htf,
        open_position: None,
    });
    let (entry, sl, tp) = assert_valid_entry(&d_short, Direction::Short, inst.tick_size);

    // Restart hydration + favorable drop beyond +1.0R tightens SL downward only.
    let mut restarted = GoldNyPullbackStrategy::default();
    let pos = PositionSyncState {
        symbol: "MGC".to_owned(),
        direction: Direction::Short,
        entry_price: entry,
        stop_loss: sl,
        take_profit: tp,
        opened_at_utc: ltf.last().unwrap().close_time_utc(),
    };
    restarted.sync_from_position(Some(&pos));

    let drop_open = ltf.last().unwrap().close_time_utc();
    let drop_close = entry - (sl - entry) - dec!(0.5);
    ltf.push(bar(
        "MGC",
        Timeframe::M5,
        drop_open,
        entry,
        entry + dec!(0.2),
        drop_close - dec!(0.5),
        drop_close,
        450,
    ));
    match restarted.on_closed_bar(&FuturesStrategyContext {
        now_utc: ltf.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &ltf,
        htf_bars: &htf,
        open_position: Some(&pos),
    }) {
        StrategyDecision::TrailStopLoss { new_stop_loss } => {
            assert!(
                new_stop_loss < sl,
                "short trailing SL must tighten downward"
            );
            assert!(new_stop_loss <= entry);
            assert_tick_multiple(new_stop_loss, inst.tick_size);
        }
        other => panic!("expected TrailStopLoss for short, got {other:?}"),
    }

    // Flat cutoff in winter EST (16:15 EST == 21:15 UTC).
    assert_eq!(
        restarted.on_closed_bar(&FuturesStrategyContext {
            now_utc: ny_utc(y, m, d, 16, 15),
            instrument: &inst,
            ltf_bars: &ltf,
            htf_bars: &htf,
            open_position: Some(&pos),
        }),
        StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat)
    );
}

#[test]
fn vwap_prevday_fade_enforces_daily_attempt_cap() {
    let inst = mes_spec();
    let bars = build_vwap_fade_fixture((2026, 6, 17), true);
    let mut strat = VwapPrevDayFadeStrategy::default();
    strat.max_trades_per_day = 1;

    let first = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: bars.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &bars,
        htf_bars: &[],
        open_position: None,
    });
    assert_valid_entry(&first, Direction::Short, inst.tick_size);

    let second = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: bars.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &bars,
        htf_bars: &[],
        open_position: None,
    });
    assert_eq!(second, StrategyDecision::Hold);
}

#[test]
fn vwap_prevday_fade_blocks_missing_wick_rejection() {
    let inst = mes_spec();
    let mut bars = build_vwap_fade_fixture((2026, 6, 17), true);
    let trig = bars.pop().unwrap();
    // Strong marubozu close at the high (zero upper wick) -> must NOT fade.
    bars.push(bar(
        "MES",
        Timeframe::M5,
        trig.open_time_utc,
        dec!(5504.00),
        dec!(5513.00),
        dec!(5504.00),
        dec!(5513.00),
        trig.tick_volume,
    ));
    let mut strat = VwapPrevDayFadeStrategy::default();
    assert_eq!(
        strat.on_closed_bar(&FuturesStrategyContext {
            now_utc: bars.last().unwrap().close_time_utc(),
            instrument: &inst,
            ltf_bars: &bars,
            htf_bars: &[],
            open_position: None,
        }),
        StrategyDecision::Hold
    );
}

#[test]
fn ny_orb_trend_resets_cap_on_next_cme_trading_day() {
    let inst = mes_spec();
    let mut strat = NyOrbTrendStrategy::default();
    strat.max_trades_per_day = 1;

    let day1 = build_ny_orb_long_fixture((2026, 6, 15));
    let htf1 = build_ny_orb_htf_trend(day1.last().unwrap().close_time_utc(), true);
    let d1 = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: day1.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &day1,
        htf_bars: &htf1,
        open_position: None,
    });
    assert_valid_entry(&d1, Direction::Long, inst.tick_size);

    let day2 = build_ny_orb_long_fixture((2026, 6, 16));
    let htf2 = build_ny_orb_htf_trend(day2.last().unwrap().close_time_utc(), true);
    let d2 = strat.on_closed_bar(&FuturesStrategyContext {
        now_utc: day2.last().unwrap().close_time_utc(),
        instrument: &inst,
        ltf_bars: &day2,
        htf_bars: &htf2,
        open_position: None,
    });
    assert_valid_entry(&d2, Direction::Long, inst.tick_size);
}

proptest! {
    #[test]
    fn prop_vwap_bounded_within_bar_low_high(
        entries in prop::collection::vec((1000i64..6000i64, 1u64..1000u64, 0i64..50i64), 1..40)
    ) {
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 13, 30, 0).unwrap();
        let bars: Vec<UtcBar> = entries
            .iter()
            .enumerate()
            .map(|(i, &(base, vol, range))| {
                let lo = Decimal::from(base);
                let hi = Decimal::from(base + range);
                let close = Decimal::from(base + range / 2);
                bar(
                    "MES",
                    Timeframe::M5,
                    t0 + Duration::minutes(5 * i as i64),
                    lo,
                    hi,
                    lo,
                    close,
                    vol,
                )
            })
            .collect();
        let min_lo = bars.iter().map(|b| b.low).min().unwrap();
        let max_hi = bars.iter().map(|b| b.high).max().unwrap();
        let v = vwap(&bars).unwrap();
        prop_assert!(v >= min_lo && v <= max_hi, "vwap {v} outside [{min_lo}, {max_hi}]");
    }
}
