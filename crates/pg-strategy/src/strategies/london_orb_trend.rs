//! Strategy 4: Selective London Asian-Box Opening Range Breakout (Trend-Aligned, EOD Flat).
//!
//! Thesis:
//! - Fixes `asian_sweep`'s flaw (blindly fading real breakouts in trend days).
//! - Measures the completed `Tokyo` range and skips dead tiny ranges AND already-exhausted
//!   oversized ranges relative to ATR.
//! - Takes AT MOST 1 breakout per symbol per day strictly in the direction of the H1 EMA(50/200)
//!   trend during London open, with EOD flat exit before rollover (zero overnight/3x Wed swap).

use chrono::NaiveDate;
use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, ema};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`LondonOrbTrendStrategy`].
#[derive(Debug, Clone)]
pub struct LondonOrbTrendStrategy {
    /// HTF fast EMA period.
    pub htf_fast_ema: usize,
    /// HTF slow EMA period.
    pub htf_slow_ema: usize,
    /// ATR period for SL/range normalization.
    pub atr_period: usize,
    /// Minimum box width in ATR multiples.
    pub min_range_atr: Decimal,
    /// Maximum box width in ATR multiples.
    pub max_range_atr: Decimal,
    /// Stop-loss distance in ATR multiples (minimum 12 pips floor for low cost drag).
    pub sl_atr_mult: Decimal,
    /// Take-profit R multiple.
    pub reward_to_risk: Decimal,
    last_traded_date: Option<NaiveDate>,
}

impl Default for LondonOrbTrendStrategy {
    fn default() -> Self {
        Self {
            htf_fast_ema: 50,
            htf_slow_ema: 200,
            atr_period: 14,
            min_range_atr: dec!(1.2),
            max_range_atr: dec!(6.0),
            sl_atr_mult: dec!(2.0),
            reward_to_risk: dec!(1.8),
            last_traded_date: None,
        }
    }
}

impl Strategy for LondonOrbTrendStrategy {
    fn id(&self) -> &'static str {
        "london_orb_trend"
    }

    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>) {
        if let Some(p) = pos {
            self.last_traded_date = Some(p.opened_at_utc.date_naive());
        }
    }

    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };

        if ctx.open_position.is_some() {
            if curr.session == TradingSession::Rollover {
                return StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat);
            }
            return StrategyDecision::Hold;
        }

        if curr.session != TradingSession::London {
            return StrategyDecision::Hold;
        }
        let today = curr.open_time_utc.date_naive();
        if self.last_traded_date == Some(today) {
            return StrategyDecision::Hold;
        }
        if ctx.ltf_bars.len() < self.atr_period + 2 {
            return StrategyDecision::Hold;
        }
        let htf_src = if ctx.htf_bars.len() >= self.htf_slow_ema {
            ctx.htf_bars
        } else {
            ctx.ltf_bars
        };
        if htf_src.len() < self.htf_slow_ema {
            return StrategyDecision::Hold;
        }
        let fast_win = htf_src.len().saturating_sub(self.htf_fast_ema * 4);
        let slow_win = htf_src.len().saturating_sub(self.htf_slow_ema * 4);
        let Some(htf_fast) = ema(&htf_src[fast_win..], self.htf_fast_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(htf_slow) = ema(&htf_src[slow_win..], self.htf_slow_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        // Scan today's completed Tokyo bars.
        let mut asian_count = 0usize;
        let mut range_high = Decimal::ZERO;
        let mut range_low = Decimal::MAX;
        for b in ctx.ltf_bars[..ctx.ltf_bars.len() - 1].iter().rev() {
            if b.open_time_utc.date_naive() != today {
                break;
            }
            if b.session == TradingSession::Tokyo {
                if asian_count == 0 {
                    range_high = b.high;
                    range_low = b.low;
                } else {
                    if b.high > range_high {
                        range_high = b.high;
                    }
                    if b.low < range_low {
                        range_low = b.low;
                    }
                }
                asian_count += 1;
            }
        }
        if asian_count < 3 || range_high <= range_low {
            return StrategyDecision::Hold;
        }
        let box_width = range_high - range_low;
        if box_width < bar_atr * self.min_range_atr || box_width > bar_atr * self.max_range_atr {
            return StrategyDecision::Hold;
        }

        let prev = &ctx.ltf_bars[ctx.ltf_bars.len() - 2];
        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(12));
        let digits = u32::from(ctx.instrument.digits);

        if htf_fast > htf_slow && prev.close <= range_high && curr.close > range_high {
            self.last_traded_date = Some(today);
            let sl = (curr.close - sl_dist).round_dp(digits);
            let tp = (curr.close + sl_dist * self.reward_to_risk).round_dp(digits);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "Trend-aligned London ORB breakout long".to_owned(),
            });
        }

        if htf_fast < htf_slow && prev.close >= range_low && curr.close < range_low {
            self.last_traded_date = Some(today);
            let sl = (curr.close + sl_dist).round_dp(digits);
            let tp = (curr.close - sl_dist * self.reward_to_risk).round_dp(digits);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "Trend-aligned London ORB breakout short".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
