//! Strategy 2: Asian-Range Liquidity Sweep & Reclaim.
//!
//! Thesis:
//! - Measures the completed `Tokyo` session high/low range.
//! - During `London` open, detects a brief wick sweep beyond the range edge followed
//!   by a decisive close back inside the range (stop-run reclaim).
//! - Places ATR-buffered SL beyond the sweep extreme with `1.5R` TP and EOD flat exit.

use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::atr;
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`AsianSweepStrategy`].
#[derive(Debug, Clone)]
pub struct AsianSweepStrategy {
    /// ATR lookback period on execution bars.
    pub atr_period: usize,
    /// Extra stop-loss buffer added beyond the sweep extreme (ATR fraction).
    pub sweep_buffer_atr_mult: Decimal,
    /// Take-profit reward-to-risk ratio (`R`).
    pub reward_to_risk: Decimal,
    /// Minimum Asian bars required to form a valid range.
    pub min_asian_bars: usize,
}

impl Default for AsianSweepStrategy {
    fn default() -> Self {
        Self {
            atr_period: 14,
            sweep_buffer_atr_mult: dec!(0.5),
            reward_to_risk: dec!(1.5),
            min_asian_bars: 8,
        }
    }
}

impl Strategy for AsianSweepStrategy {
    fn id(&self) -> &'static str {
        "asian_sweep_reclaim"
    }

    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}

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
        let Some(ltf_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if ltf_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let today = curr.open_time_utc.date_naive();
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
        if asian_count < self.min_asian_bars || range_high <= range_low {
            return StrategyDecision::Hold;
        }

        let buffer = (ltf_atr * self.sweep_buffer_atr_mult).max(ctx.instrument.tick_size);

        // Bullish reclaim: wicked below Asian low, closed back inside range.
        if curr.low < range_low && curr.close > range_low && curr.close < range_high {
            let sl = (curr.low - buffer).round_dp(u32::from(ctx.instrument.digits));
            let risk = (curr.close - sl).abs();
            if risk <= Decimal::ZERO {
                return StrategyDecision::Hold;
            }
            let tp = (curr.close + risk * self.reward_to_risk)
                .round_dp(u32::from(ctx.instrument.digits));
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "Asian-low sweep reclaimed inside range".to_owned(),
            });
        }

        // Bearish reclaim: wicked above Asian high, closed back inside range.
        if curr.high > range_high && curr.close < range_high && curr.close > range_low {
            let sl = (curr.high + buffer).round_dp(u32::from(ctx.instrument.digits));
            let risk = (sl - curr.close).abs();
            if risk <= Decimal::ZERO {
                return StrategyDecision::Hold;
            }
            let tp = (curr.close - risk * self.reward_to_risk)
                .round_dp(u32::from(ctx.instrument.digits));
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "Asian-high sweep reclaimed inside range".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
