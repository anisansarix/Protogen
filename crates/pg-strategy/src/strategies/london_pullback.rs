//! Strategy 1: London Session Pullback Continuation (H1 bias + M15 entry).
//!
//! Thesis:
//! - Active during DST-aware `London` and `NewYork` overlap sessions.
//! - Uses closed H1 fast/slow EMA alignment for directional bias.
//! - Enters on M15 pullback reclaim of the fast M15 EMA with ATR-scaled SL and `1.6R` TP.
//! - Moves SL favorably to breakeven once unrealized profit exceeds `+1.0R`.
//! - Exits flat before `Rollover` to avoid wide spreads and 3x Wednesday swap.

use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, ema};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters & hydrated state for [`LondonPullbackStrategy`].
#[derive(Debug, Clone)]
pub struct LondonPullbackStrategy {
    /// Fast EMA period on HTF (H1) bias bars.
    pub htf_fast_ema: usize,
    /// Slow EMA period on HTF (H1) bias bars.
    pub htf_slow_ema: usize,
    /// Pullback EMA period on LTF (M15) execution bars.
    pub ltf_ema: usize,
    /// ATR lookback period on LTF bars.
    pub atr_period: usize,
    /// Stop-loss distance as a multiple of LTF ATR.
    pub sl_atr_mult: Decimal,
    /// Take-profit reward-to-risk ratio (`R`).
    pub reward_to_risk: Decimal,
    /// Tracks whether breakeven ratchet was already requested for the active trade.
    moved_to_be: bool,
}

impl Default for LondonPullbackStrategy {
    fn default() -> Self {
        Self {
            htf_fast_ema: 20,
            htf_slow_ema: 50,
            ltf_ema: 20,
            atr_period: 14,
            sl_atr_mult: dec!(1.5),
            reward_to_risk: dec!(1.6),
            moved_to_be: false,
        }
    }
}

impl Strategy for LondonPullbackStrategy {
    fn id(&self) -> &'static str {
        "london_pb_h1m15"
    }

    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>) {
        self.moved_to_be = match pos {
            None => false,
            Some(p) => match p.direction {
                Direction::Long => p.stop_loss >= p.entry_price,
                Direction::Short => p.stop_loss <= p.entry_price,
            },
        };
    }

    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };

        // Manage existing position first (never block exits!).
        if let Some(pos) = ctx.open_position {
            if curr.session == TradingSession::Rollover {
                return StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat);
            }
            if !self.moved_to_be {
                let risk_dist = (pos.entry_price - pos.stop_loss).abs();
                let favorable_move = match pos.direction {
                    Direction::Long => curr.close - pos.entry_price,
                    Direction::Short => pos.entry_price - curr.close,
                };
                if risk_dist > Decimal::ZERO && favorable_move >= risk_dist {
                    self.moved_to_be = true;
                    return StrategyDecision::TrailStopLoss {
                        new_stop_loss: pos.entry_price,
                    };
                }
            }
            return StrategyDecision::Hold;
        }

        // New entries restricted to liquid London/NewYork sessions.
        if !matches!(
            curr.session,
            TradingSession::London | TradingSession::NewYork
        ) {
            return StrategyDecision::Hold;
        }
        if ctx.ltf_bars.len() < self.ltf_ema.max(self.atr_period + 1) + 1 {
            return StrategyDecision::Hold;
        }

        let htf_fast_win = ctx.htf_bars.len().saturating_sub(self.htf_fast_ema * 8);
        let htf_slow_win = ctx.htf_bars.len().saturating_sub(self.htf_slow_ema * 8);
        let ltf_win = ctx.ltf_bars.len().saturating_sub(self.ltf_ema * 8);

        let Some(htf_fast) = ema(&ctx.htf_bars[htf_fast_win..], self.htf_fast_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(htf_slow) = ema(&ctx.htf_bars[htf_slow_win..], self.htf_slow_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(ltf_ma) = ema(&ctx.ltf_bars[ltf_win..], self.ltf_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(ltf_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if ltf_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let prev = &ctx.ltf_bars[ctx.ltf_bars.len() - 2];
        let sl_dist = (ltf_atr * self.sl_atr_mult).max(ctx.instrument.tick_size);

        // Long: HTF uptrend + M15 pulled back to/below EMA and reclaimed above it.
        if htf_fast > htf_slow
            && prev.low <= ltf_ma
            && curr.close > ltf_ma
            && curr.close > curr.open
        {
            let sl = (curr.close - sl_dist).round_dp(u32::from(ctx.instrument.digits));
            let tp = (curr.close + sl_dist * self.reward_to_risk)
                .round_dp(u32::from(ctx.instrument.digits));
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "H1 EMA bullish bias + M15 EMA pullback reclaim".to_owned(),
            });
        }

        // Short: HTF downtrend + M15 pulled back to/above EMA and rejected below it.
        if htf_fast < htf_slow
            && prev.high >= ltf_ma
            && curr.close < ltf_ma
            && curr.close < curr.open
        {
            let sl = (curr.close + sl_dist).round_dp(u32::from(ctx.instrument.digits));
            let tp = (curr.close - sl_dist * self.reward_to_risk)
                .round_dp(u32::from(ctx.instrument.digits));
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "H1 EMA bearish bias + M15 EMA pullback rejection".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
