//! Regression tests for T7: intrabar worst-case FX drawdown, news-unfiltered labeling,
//! next-bar-open vs signal-bar-close fills, and shared-account futures portfolio backtest.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use chrono::{TimeZone, Utc};
use pg_backtest::{
    run_futures_portfolio_backtest, run_portfolio_backtest, run_single_symbol_backtest,
    run_single_symbol_backtest_with_options, BacktestOptions, BarSeriesQuoteRates, CostModel,
    EntryFillMode, FuturesBacktestOptions, FuturesCostModel, FuturesPortfolioLeg, PortfolioLeg,
};
use pg_core::{Direction, FuturesInstrumentConfig, InstrumentConfig, PropFirmProfile};
use pg_data::{FuturesBarSeries, Timeframe, UtcBar};
use pg_strategy::{
    FuturesStrategy, FuturesStrategyContext, PositionSyncState, Strategy, StrategyContext,
    StrategyDecision, StrategyEntryIntent,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn load_fp() -> PropFirmProfile {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../config/prop_firms/fundingpips_zero_25k.toml");
    PropFirmProfile::from_toml_file(&p).unwrap()
}

fn load_eurusd() -> InstrumentConfig {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments/EURUSD.toml");
    InstrumentConfig::from_toml_file(&p).unwrap()
}

fn load_lucid() -> PropFirmProfile {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../config/prop_firms/lucid_flex_50k_funded.toml");
    PropFirmProfile::from_toml_file(&p).unwrap()
}

fn load_fut(sym: &str) -> FuturesInstrumentConfig {
    let p =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../config/futures/{sym}.toml"));
    FuturesInstrumentConfig::from_toml_file(&p).unwrap()
}

struct EnterOnceStrategy {
    entered: bool,
    sl_dist: Decimal,
}

impl Strategy for EnterOnceStrategy {
    fn id(&self) -> &'static str {
        "enter_once_t7"
    }
    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        if self.entered || ctx.open_position.is_some() {
            return StrategyDecision::Hold;
        }
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };
        self.entered = true;
        StrategyDecision::Enter(StrategyEntryIntent {
            strategy_id: self.id().to_owned(),
            symbol: ctx.instrument.symbol.clone(),
            direction: Direction::Long,
            entry_price: curr.close,
            stop_loss: curr.close - self.sl_dist,
            take_profit: Some(curr.close + dec!(0.0500)),
            reason: "t7 test".to_owned(),
        })
    }
}

#[test]
fn fx_intrabar_wick_dd_and_news_unfiltered_flag_are_honest() {
    let profile = load_fp();
    let inst = load_eurusd();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
    let bars = vec![
        UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            t0,
            dec!(1.1000),
            dec!(1.1002),
            dec!(1.0998),
            dec!(1.1000),
            100,
            4,
        ),
        UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            t0 + chrono::Duration::hours(1),
            dec!(1.1000),
            dec!(1.1002),
            dec!(1.0905),
            dec!(1.1000),
            100,
            4,
        ),
    ];

    let mut strat = EnterOnceStrategy {
        entered: false,
        sl_dist: dec!(0.0100),
    };
    let res = run_single_symbol_backtest(
        "t7_fx_dd",
        &profile,
        &inst,
        &bars,
        &bars,
        &CostModel::default(),
        &mut strat,
    )
    .unwrap();
    assert!(
        res.metrics.max_trailing_dd_pct > dec!(0.0010),
        "expected intrabar worst-case DD (>0.10%), got {}",
        res.metrics.max_trailing_dd_pct
    );
    assert!(
        res.diagnostics.news_unfiltered,
        "news-gated profile with no historical calendar must be flagged news_unfiltered"
    );
}

#[test]
fn fx_next_bar_open_fills_at_next_open_not_signal_close() {
    let profile = load_fp();
    let inst = load_eurusd();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
    let bars = vec![
        UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            t0,
            dec!(1.1000),
            dec!(1.1002),
            dec!(1.0998),
            dec!(1.1000),
            100,
            4,
        ),
        // Next bar gaps UP +20 pips to open 1.1020!
        UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            t0 + chrono::Duration::hours(1),
            dec!(1.1020),
            dec!(1.1025),
            dec!(1.1018),
            dec!(1.1022),
            100,
            4,
        ),
    ];

    let mut s_close = EnterOnceStrategy {
        entered: false,
        sl_dist: dec!(0.0100),
    };
    let r_close = run_single_symbol_backtest_with_options(
        "t7_close",
        &profile,
        &inst,
        &bars,
        &bars,
        &CostModel::default(),
        &BacktestOptions {
            entry_fill_mode: EntryFillMode::SignalBarClose,
            ..BacktestOptions::default()
        },
        &mut s_close,
    )
    .unwrap();

    let mut s_open = EnterOnceStrategy {
        entered: false,
        sl_dist: dec!(0.0100),
    };
    let r_open = run_single_symbol_backtest_with_options(
        "t7_open",
        &profile,
        &inst,
        &bars,
        &bars,
        &CostModel::default(),
        &BacktestOptions {
            entry_fill_mode: EntryFillMode::NextBarOpen,
            ..BacktestOptions::default()
        },
        &mut s_open,
    )
    .unwrap();

    assert_eq!(r_close.trades.len(), 1);
    assert_eq!(r_open.trades.len(), 1);
    assert!(
        r_open.trades[0].entry_price >= dec!(1.1020),
        "next_bar_open must fill at gapped open (>=1.1020), got {}",
        r_open.trades[0].entry_price
    );
    assert!(
        r_close.trades[0].entry_price < dec!(1.1010),
        "signal_bar_close filled near 1.1000, got {}",
        r_close.trades[0].entry_price
    );
}

struct EnterOnceFutures {
    entered: bool,
    dir: Direction,
    sl_dist: Decimal,
    id: &'static str,
}

impl FuturesStrategy for EnterOnceFutures {
    fn id(&self) -> &'static str {
        self.id
    }
    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
    fn on_closed_bar(&mut self, ctx: &FuturesStrategyContext<'_>) -> StrategyDecision {
        if self.entered || ctx.open_position.is_some() {
            return StrategyDecision::Hold;
        }
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };
        self.entered = true;
        let sl = match self.dir {
            Direction::Long => curr.close - self.sl_dist,
            Direction::Short => curr.close + self.sl_dist,
        };
        StrategyDecision::Enter(StrategyEntryIntent {
            strategy_id: self.id.to_owned(),
            symbol: ctx.instrument.symbol.clone(),
            direction: self.dir,
            entry_price: curr.close,
            stop_loss: sl,
            take_profit: None,
            reason: "t7 shared portfolio test".to_owned(),
        })
    }
}

#[test]
fn shared_account_futures_portfolio_blocks_opposing_correlated_leg() {
    let profile = load_lucid();
    let mes = load_fut("MES");
    let mnq = load_fut("MNQ");
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap(); // 10:00 EDT

    let mes_bars = vec![
        UtcBar::new(
            "MES".to_owned(),
            Timeframe::M15,
            t0,
            dec!(5800.00),
            dec!(5805.00),
            dec!(5798.00),
            dec!(5802.00),
            100,
            1,
        ),
        UtcBar::new(
            "MES".to_owned(),
            Timeframe::M15,
            t0 + chrono::Duration::minutes(15),
            dec!(5802.00),
            dec!(5808.00),
            dec!(5800.00),
            dec!(5806.00),
            100,
            1,
        ),
    ];
    let mnq_bars = vec![
        UtcBar::new(
            "MNQ".to_owned(),
            Timeframe::M15,
            t0,
            dec!(20500.00),
            dec!(20520.00),
            dec!(20490.00),
            dec!(20510.00),
            100,
            1,
        ),
        UtcBar::new(
            "MNQ".to_owned(),
            Timeframe::M15,
            t0 + chrono::Duration::minutes(15),
            dec!(20510.00),
            dec!(20515.00),
            dec!(20480.00),
            dec!(20490.00),
            100,
            1,
        ),
    ];

    let mes_series = FuturesBarSeries {
        root_symbol: "MES".to_owned(),
        bars: mes_bars.clone(),
        contract_symbols: vec!["MESM26".to_owned(), "MESM26".to_owned()],
        roll_indices: vec![],
    };
    let mnq_series = FuturesBarSeries {
        root_symbol: "MNQ".to_owned(),
        bars: mnq_bars.clone(),
        contract_symbols: vec!["MNQM26".to_owned(), "MNQM26".to_owned()],
        roll_indices: vec![],
    };

    let mut s_mes = EnterOnceFutures {
        entered: false,
        dir: Direction::Long,
        sl_dist: dec!(10.00),
        id: "mes_long",
    };
    let mut s_mnq = EnterOnceFutures {
        entered: false,
        dir: Direction::Short,
        sl_dist: dec!(40.00),
        id: "mnq_short",
    };

    let mut legs = vec![
        FuturesPortfolioLeg {
            instrument: &mes,
            series: &mes_series,
            htf_bars: &mes_bars,
            strategy: &mut s_mes,
        },
        FuturesPortfolioLeg {
            instrument: &mnq,
            series: &mnq_series,
            htf_bars: &mnq_bars,
            strategy: &mut s_mnq,
        },
    ];

    let res = run_futures_portfolio_backtest(
        "t7_shared_fut",
        &profile,
        &mut legs,
        &FuturesCostModel::default(),
        &FuturesBacktestOptions::default(),
    )
    .unwrap();

    // MES opens LONG first (alphabetical tie-break); opposing MNQ SHORT in same UsEquityIndex
    // correlation group MUST be rejected by anti-hedging on the shared account!
    assert_eq!(
        res.trades.len(),
        1,
        "opposing MNQ short must be blocked by shared-account anti-hedging"
    );
    assert_eq!(res.trades[0].symbol, "MES");
    assert!(res.diagnostics.signals_rejected >= 1);
}

#[test]
fn fx_portfolio_next_bar_open_fills_at_next_open() {
    let profile = load_fp();
    let eurusd = load_eurusd();
    let t0 = Utc.with_ymd_and_hms(2025, 3, 10, 10, 0, 0).unwrap();
    let bars = vec![
        UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            t0,
            dec!(1.1000),
            dec!(1.1010),
            dec!(1.0990),
            dec!(1.1005),
            100,
            0,
        ),
        UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            t0 + chrono::Duration::hours(1),
            dec!(1.1030), // gapped +25 pips above signal bar close
            dec!(1.1040),
            dec!(1.1025),
            dec!(1.1035),
            100,
            0,
        ),
    ];
    let mut fx_rates = BarSeriesQuoteRates::new();
    fx_rates.register_pair(&eurusd, &bars);
    let mut strat = EnterOnceStrategy {
        entered: false,
        sl_dist: dec!(0.0060),
    };
    let legs = vec![PortfolioLeg {
        instrument: &eurusd,
        ltf_bars: &bars,
        htf_bars: &bars,
        strategy: &mut strat,
    }];
    let opts = BacktestOptions {
        entry_fill_mode: EntryFillMode::NextBarOpen,
        enforce_compliance_halt: false,
        ..BacktestOptions::default()
    };
    let cost = CostModel {
        slippage_pips: dec!(0),
        ..CostModel::default()
    };
    let res =
        run_portfolio_backtest("t7_port_nbo", &profile, legs, &cost, &fx_rates, &opts).unwrap();
    assert_eq!(res.trades.len(), 1);
    // Filled at next bar's open (1.1030) + instrument spread floor (0.4 pips), NOT signal close (1.1005).
    assert!(
        res.trades[0].entry_price >= dec!(1.1030) && res.trades[0].entry_price < dec!(1.1032),
        "expected fill near next bar open 1.1030, got {}",
        res.trades[0].entry_price
    );
    assert_eq!(
        res.trades[0].entry_time_utc,
        t0 + chrono::Duration::hours(1)
    );
}
