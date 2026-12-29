//! Strategy 5: Low-ER Range Mean-Reversion (Bollinger + RSI Extreme Fade).
//!
//! Thesis:
//! - Activates ONLY in choppy/non-trending regimes (Kaufman Efficiency Ratio < `0.25`)
//!   to provide low correlation against trend-breakout strategies.
//! - Fades closes outside `2.2`-stddev Bollinger Bands confirmed by RSI extreme (`<28` / `>72`).
//! - Targets `1.25R` mean-reversion move with wide `2.0 * ATR(14)` SL (high WR smoother).

use chrono::NaiveDate;
use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, bollinger_bands, efficiency_ratio, rsi};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`MeanReversionBbStrategy`].
#[derive(Debug, Clone)]
pub struct MeanReversionBbStrategy {
    /// Bollinger Band SMA period.
    pub bb_period: usize,
    /// Bollinger Band standard-deviation multiplier.
    pub bb_std_mult: Decimal,
    /// RSI lookback period.
    pub rsi_period: usize,
    /// RSI oversold threshold.
    pub rsi_oversold: Decimal,
    /// RSI overbought threshold.
    pub rsi_overbought: Decimal,
    /// Maximum Kaufman ER allowed (strictly ranging market filter).
    pub max_efficiency_ratio: Decimal,
    /// Efficiency ratio lookback bars.
    pub er_period: usize,
    /// ATR period for stop sizing.
    pub atr_period: usize,
    /// Stop-loss ATR multiplier.
    pub sl_atr_mult: Decimal,
    /// Take-profit R multiple.
    pub reward_to_risk: Decimal,
    last_traded_date: Option<NaiveDate>,
}

impl Default for MeanReversionBbStrategy {
    fn default() -> Self {
        Self {
            bb_period: 20,
            bb_std_mult: dec!(2.2),
            rsi_period: 14,
            rsi_oversold: dec!(28),
            rsi_overbought: dec!(72),
            max_efficiency_ratio: dec!(0.25),
            er_period: 24,
            atr_period: 14,
            sl_atr_mult: dec!(2.0),
            reward_to_risk: dec!(1.25),
            last_traded_date: None,
        }
    }
}

impl Strategy for MeanReversionBbStrategy {
    fn id(&self) -> &'static str {
        "mean_reversion_bb"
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

        if let Some(pos) = ctx.open_position {
            if curr.session == TradingSession::Rollover {
                return StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat);
            }
            // Exit early if price reverts cleanly past BB midline in profit.
            if let Some((_, mid, _)) =
                bollinger_bands(ctx.ltf_bars, self.bb_period, self.bb_std_mult)
            {
                let hit_mean = match pos.direction {
                    Direction::Long => curr.close >= mid && curr.close > pos.entry_price,
                    Direction::Short => curr.close <= mid && curr.close < pos.entry_price,
                };
                if hit_mean {
                    return StrategyDecision::Exit(StrategyExitReason::SignalInvalidation {
                        reason: "mean reversion reached BB midline".to_owned(),
                    });
                }
            }
            return StrategyDecision::Hold;
        }

        if curr.session == TradingSession::Rollover {
            return StrategyDecision::Hold;
        }
        let today = curr.open_time_utc.date_naive();
        if self.last_traded_date == Some(today) {
            return StrategyDecision::Hold;
        }
        let min_len = self
            .bb_period
            .max(self.rsi_period)
            .max(self.er_period)
            .max(self.atr_period)
            + 2;
        if ctx.ltf_bars.len() < min_len {
            return StrategyDecision::Hold;
        }

        let Some(er) = efficiency_ratio(ctx.ltf_bars, self.er_period) else {
            return StrategyDecision::Hold;
        };
        if er > self.max_efficiency_ratio {
            return StrategyDecision::Hold;
        }
        let Some((lower, _, upper)) =
            bollinger_bands(ctx.ltf_bars, self.bb_period, self.bb_std_mult)
        else {
            return StrategyDecision::Hold;
        };
        let Some(rsi_val) = rsi(ctx.ltf_bars, self.rsi_period) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(12));
        let digits = u32::from(ctx.instrument.digits);

        if curr.close < lower && rsi_val <= self.rsi_oversold {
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
                reason: "Low-ER BB lower break + RSI oversold fade".to_owned(),
            });
        }

        if curr.close > upper && rsi_val >= self.rsi_overbought {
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
                reason: "Low-ER BB upper break + RSI overbought fade".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
