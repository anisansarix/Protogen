//! Futures Strategy 1: NY Opening Range Breakout with Trend Confirmation (`MES`, `MNQ`).
//!
//! Thesis:
//! - Defines the Opening Range from closed bars in `09:30–10:00 America/New_York`.
//! - Enters on breakout confirmation strictly aligned with EMA trend during `10:00–13:30 ET`.
//! - Mandatory ATR-based Stop-Loss rounded away from entry to exact `tick_size`.
//! - Low turnover (max 1–2 trades per CME trading day), flat by `16:15 ET`.

use pg_core::{cme_trading_date, Direction};
use pg_data::UtcBar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::futures::{
    ceil_to_tick, closed_bars_prefix, floor_to_tick, in_ny_window, is_flat_cutoff_or_closed,
    ny_date_and_mins, DailyTradeCounter, RTH_OPEN_MINS,
};
use crate::futures_traits::{FuturesStrategy, FuturesStrategyContext};
use crate::indicators::{atr, ema};
use crate::traits::{PositionSyncState, StrategyDecision, StrategyEntryIntent, StrategyExitReason};

const ORB_END_MINS: u32 = 10 * 60;
const ENTRY_END_MINS: u32 = 13 * 60 + 30;

/// Parameters & hydrated state for [`NyOrbTrendStrategy`].
#[derive(Debug, Clone)]
pub struct NyOrbTrendStrategy {
    /// Fast EMA period for trend confirmation.
    pub fast_ema: usize,
    /// Slow EMA period for trend confirmation.
    pub slow_ema: usize,
    /// ATR lookback period on LTF bars.
    pub atr_period: usize,
    /// Minimum number of closed bars required inside `09:30–10:00 ET`.
    pub min_orb_bars: usize,
    /// Minimum opening-range width expressed in ATR multiples.
    pub min_range_atr: Decimal,
    /// Maximum opening-range width expressed in ATR multiples.
    pub max_range_atr: Decimal,
    /// Stop-loss distance in ATR multiples.
    pub sl_atr_mult: Decimal,
    /// Minimum stop-loss distance in ticks (prevents micro-contract fee drag).
    pub min_sl_ticks: u32,
    /// Take-profit reward-to-risk ratio (`R`).
    pub reward_to_risk: Decimal,
    /// Maximum trades permitted per CME trading day.
    pub max_trades_per_day: u32,
    daily_trades: DailyTradeCounter,
}

impl Default for NyOrbTrendStrategy {
    fn default() -> Self {
        Self {
            fast_ema: 20,
            slow_ema: 50,
            atr_period: 14,
            min_orb_bars: 2,
            min_range_atr: dec!(0.5),
            max_range_atr: dec!(6.0),
            sl_atr_mult: dec!(1.8),
            min_sl_ticks: 8,
            reward_to_risk: dec!(2.0),
            max_trades_per_day: 2,
            daily_trades: DailyTradeCounter::default(),
        }
    }
}

impl NyOrbTrendStrategy {
    fn opening_range(
        &self,
        bars_before_curr: &[UtcBar],
        today: chrono::NaiveDate,
    ) -> Option<(Decimal, Decimal)> {
        let mut count = 0usize;
        let mut hi = Decimal::ZERO;
        let mut lo = Decimal::MAX;
        for b in bars_before_curr.iter().rev() {
            if b.cme_trading_date() != today {
                break;
            }
            let (_, mins) = ny_date_and_mins(b.open_time_utc)?;
            if (RTH_OPEN_MINS..ORB_END_MINS).contains(&mins) {
                if count == 0 {
                    hi = b.high;
                    lo = b.low;
                } else {
                    if b.high > hi {
                        hi = b.high;
                    }
                    if b.low < lo {
                        lo = b.low;
                    }
                }
                count += 1;
            }
        }
        if count >= self.min_orb_bars && hi > lo {
            Some((hi, lo))
        } else {
            None
        }
    }
}

impl FuturesStrategy for NyOrbTrendStrategy {
    fn id(&self) -> &'static str {
        "ny_orb_trend"
    }

    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>) {
        if let Some(p) = pos {
            self.daily_trades.sync_from_open_time(p.opened_at_utc);
        }
    }

    fn on_closed_bar(&mut self, ctx: &FuturesStrategyContext<'_>) -> StrategyDecision {
        // Always check flat cutoff on wall clock first (never block exits!).
        if ctx.open_position.is_some() {
            if is_flat_cutoff_or_closed(ctx.now_utc) {
                return StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat);
            }
            return StrategyDecision::Hold;
        }

        if is_flat_cutoff_or_closed(ctx.now_utc) {
            return StrategyDecision::Hold;
        }

        let closed_ltf = closed_bars_prefix(ctx.ltf_bars, ctx.now_utc);
        if closed_ltf.len() < self.atr_period + 2 {
            return StrategyDecision::Hold;
        }
        let curr = &closed_ltf[closed_ltf.len() - 1];
        let prev = &closed_ltf[closed_ltf.len() - 2];

        // Entries strictly restricted to 10:00–13:30 America/New_York.
        if !in_ny_window(curr.open_time_utc, ORB_END_MINS, ENTRY_END_MINS) {
            return StrategyDecision::Hold;
        }

        let today = cme_trading_date(curr.open_time_utc);
        if !self.daily_trades.can_enter(today, self.max_trades_per_day) {
            return StrategyDecision::Hold;
        }

        let closed_htf = closed_bars_prefix(ctx.htf_bars, ctx.now_utc);
        let trend_src = if closed_htf.len() >= self.slow_ema {
            closed_htf
        } else {
            closed_ltf
        };
        if trend_src.len() < self.slow_ema {
            return StrategyDecision::Hold;
        }
        let fast_win = trend_src.len().saturating_sub(self.fast_ema * 4);
        let slow_win = trend_src.len().saturating_sub(self.slow_ema * 4);
        let Some(fast) = ema(&trend_src[fast_win..], self.fast_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(slow) = ema(&trend_src[slow_win..], self.slow_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(closed_ltf, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let Some((range_high, range_low)) =
            self.opening_range(&closed_ltf[..closed_ltf.len() - 1], today)
        else {
            return StrategyDecision::Hold;
        };
        let box_width = range_high - range_low;
        if box_width < bar_atr * self.min_range_atr || box_width > bar_atr * self.max_range_atr {
            return StrategyDecision::Hold;
        }

        let tick = ctx.instrument.tick_size;
        let digits = ctx.instrument.digits;
        let sl_dist = (bar_atr * self.sl_atr_mult).max(tick * Decimal::from(self.min_sl_ticks));

        if fast > slow
            && prev.close <= range_high
            && curr.close > range_high
            && curr.close > curr.open
        {
            let Some(sl) = floor_to_tick(curr.close - sl_dist, tick, digits) else {
                return StrategyDecision::Hold;
            };
            if sl <= Decimal::ZERO || sl >= curr.close {
                return StrategyDecision::Hold;
            }
            let actual_risk = curr.close - sl;
            let tp = floor_to_tick(curr.close + actual_risk * self.reward_to_risk, tick, digits)
                .filter(|&t| t > curr.close);
            self.daily_trades.record_entry(today);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "NY ORB trend-aligned breakout long".to_owned(),
            });
        }

        if fast < slow
            && prev.close >= range_low
            && curr.close < range_low
            && curr.close < curr.open
        {
            let Some(sl) = ceil_to_tick(curr.close + sl_dist, tick, digits) else {
                return StrategyDecision::Hold;
            };
            if sl <= curr.close {
                return StrategyDecision::Hold;
            }
            let actual_risk = sl - curr.close;
            let tp = ceil_to_tick(curr.close - actual_risk * self.reward_to_risk, tick, digits)
                .filter(|&t| t > Decimal::ZERO && t < curr.close);
            self.daily_trades.record_entry(today);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "NY ORB trend-aligned breakout short".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
