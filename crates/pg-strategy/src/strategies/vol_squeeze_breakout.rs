//! Intraday Strategy D: Volatility Squeeze Expansion Breakout (H1).
//!
//! Thesis:
//! - Detects genuine coiled-spring consolidation where short-term ATR(10) drops below
//!   75% of baseline ATR(60).
//! - Takes the first decisive breakout beyond the prior 20-bar high/low during liquid
//!   `London`/`NewYork` aligned with `EMA(100)`, `2.0 * ATR` SL (min `15` pips), `2.0R` TP.

use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, donchian_high_prior, donchian_low_prior, ema};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
};

/// Parameters for [`VolSqueezeBreakoutStrategy`].
#[derive(Debug, Clone)]
pub struct VolSqueezeBreakoutStrategy {
    /// Squeeze channel lookback bars.
    pub channel_period: usize,
    /// Trend EMA filter period.
    pub trend_ema_period: usize,
    /// Short ATR period measuring compression.
    pub short_atr_period: usize,
    /// Baseline ATR period.
    pub long_atr_period: usize,
    /// Compression threshold (`short_atr / long_atr <= ratio`).
    pub squeeze_ratio: Decimal,
    /// SL multiplier in baseline ATR units.
    pub sl_atr_mult: Decimal,
    /// TP R multiple.
    pub reward_to_risk: Decimal,
    /// Cooldown bars between trades.
    pub cooldown_bars: usize,
    bars_since_entry: usize,
}

impl Default for VolSqueezeBreakoutStrategy {
    fn default() -> Self {
        Self {
            channel_period: 20,
            trend_ema_period: 100,
            short_atr_period: 10,
            long_atr_period: 60,
            squeeze_ratio: dec!(0.82),
            sl_atr_mult: dec!(2.0),
            reward_to_risk: dec!(2.0),
            cooldown_bars: 12,
            bars_since_entry: 100,
        }
    }
}

impl Strategy for VolSqueezeBreakoutStrategy {
    fn id(&self) -> &'static str {
        "vol_squeeze_breakout"
    }

    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}

    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        self.bars_since_entry = self.bars_since_entry.saturating_add(1);
        if ctx.open_position.is_some() || self.bars_since_entry < self.cooldown_bars {
            return StrategyDecision::Hold;
        }
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };
        if !matches!(
            curr.session,
            TradingSession::London | TradingSession::NewYork
        ) {
            return StrategyDecision::Hold;
        }
        if ctx.ltf_bars.len() < self.trend_ema_period + 5 {
            return StrategyDecision::Hold;
        }

        // Check squeeze on the PRIOR bar so expansion bar itself can break out cleanly.
        let prev_slice = &ctx.ltf_bars[..ctx.ltf_bars.len() - 1];
        let Some(short_atr) = atr(prev_slice, self.short_atr_period) else {
            return StrategyDecision::Hold;
        };
        let Some(long_atr) = atr(prev_slice, self.long_atr_period) else {
            return StrategyDecision::Hold;
        };
        if long_atr <= Decimal::ZERO || short_atr > long_atr * self.squeeze_ratio {
            return StrategyDecision::Hold;
        }

        let ema_win = ctx.ltf_bars.len().saturating_sub(self.trend_ema_period * 4);
        let Some(trend_ema) = ema(&ctx.ltf_bars[ema_win..], self.trend_ema_period) else {
            return StrategyDecision::Hold;
        };
        let Some(hi) = donchian_high_prior(ctx.ltf_bars, self.channel_period) else {
            return StrategyDecision::Hold;
        };
        let Some(lo) = donchian_low_prior(ctx.ltf_bars, self.channel_period) else {
            return StrategyDecision::Hold;
        };

        let sl_dist = (long_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(15));
        let digits = u32::from(ctx.instrument.digits);

        if curr.close > hi && curr.close > trend_ema {
            self.bars_since_entry = 0;
            let sl = (curr.close - sl_dist).round_dp(digits);
            let tp = (curr.close + sl_dist * self.reward_to_risk).round_dp(digits);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "ATR squeeze expansion breakout long".to_owned(),
            });
        }

        if curr.close < lo && curr.close < trend_ema {
            self.bars_since_entry = 0;
            let sl = (curr.close + sl_dist).round_dp(digits);
            let tp = (curr.close - sl_dist * self.reward_to_risk).round_dp(digits);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "ATR squeeze expansion breakdown short".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
