//! Strategy 6: Swing EMA Pullback (Macro EMA50/200 + RSI Pullback Reclaim, Wide SL).
//!
//! Thesis:
//! - Proper structural pullback continuation operating on H1 (not noisy M15).
//! - Waits for macro trend alignment (`EMA50` vs `EMA200`), a meaningful RSI pullback
//!   dip, and a decisive reclaim close across `EMA20` with 12-bar cooldown.
//! - Uses a wide `2.0 * ATR(14)` SL and `2.0R` TP with NO premature breakeven stop-out.

use pg_core::Direction;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, ema, rsi};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
};

/// Parameters for [`SwingEmaPullbackStrategy`].
#[derive(Debug, Clone)]
pub struct SwingEmaPullbackStrategy {
    /// Entry reclaim EMA period.
    pub entry_ema_period: usize,
    /// Medium trend EMA period.
    pub fast_trend_ema: usize,
    /// Slow macro trend EMA period.
    pub slow_trend_ema: usize,
    /// RSI period.
    pub rsi_period: usize,
    /// ATR period.
    pub atr_period: usize,
    /// SL multiplier in ATR units.
    pub sl_atr_mult: Decimal,
    /// TP reward-to-risk ratio.
    pub reward_to_risk: Decimal,
    /// Cooldown bars between entries.
    pub cooldown_bars: usize,
    bars_since_entry: usize,
}

impl Default for SwingEmaPullbackStrategy {
    fn default() -> Self {
        Self {
            entry_ema_period: 20,
            fast_trend_ema: 50,
            slow_trend_ema: 200,
            rsi_period: 14,
            atr_period: 14,
            sl_atr_mult: dec!(2.0),
            reward_to_risk: dec!(2.0),
            cooldown_bars: 12,
            bars_since_entry: 100,
        }
    }
}

impl Strategy for SwingEmaPullbackStrategy {
    fn id(&self) -> &'static str {
        "swing_ema_pullback"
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
        if ctx.ltf_bars.len() < self.slow_trend_ema + 2 {
            return StrategyDecision::Hold;
        }

        let n = ctx.ltf_bars.len();
        let entry_win = n.saturating_sub(self.entry_ema_period * 4);
        let fast_win = n.saturating_sub(self.fast_trend_ema * 4);
        let slow_win = n.saturating_sub(self.slow_trend_ema * 4);

        let Some(ema_entry) = ema(&ctx.ltf_bars[entry_win..], self.entry_ema_period) else {
            return StrategyDecision::Hold;
        };
        let Some(ema_fast) = ema(&ctx.ltf_bars[fast_win..], self.fast_trend_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(ema_slow) = ema(&ctx.ltf_bars[slow_win..], self.slow_trend_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(prev_rsi) = rsi(&ctx.ltf_bars[..n - 1], self.rsi_period) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let prev = &ctx.ltf_bars[n - 2];
        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(12));
        let digits = u32::from(ctx.instrument.digits);

        if ema_fast > ema_slow
            && prev_rsi <= dec!(45)
            && prev.close <= ema_entry
            && curr.close > ema_entry
            && curr.close > curr.open
        {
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
                reason: "H1 EMA50>200 uptrend + RSI pullback reclaim".to_owned(),
            });
        }

        if ema_fast < ema_slow
            && prev_rsi >= dec!(55)
            && prev.close >= ema_entry
            && curr.close < ema_entry
            && curr.close < curr.open
        {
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
                reason: "H1 EMA50<200 downtrend + RSI pullback rejection".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
