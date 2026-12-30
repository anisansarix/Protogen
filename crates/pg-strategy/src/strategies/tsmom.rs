//! Strategy 7: Time-Series Momentum (TSMOM) w/ Chandelier Trailing Exit (H4-native).
//!
//! Thesis (Moskowitz-Ooi-Pedersen style):
//! - Measures medium-horizon signed return (`lookback = 120` H4 bars ≈ 20 trading days).
//! - Confirms trend cleanliness via Kaufman Efficiency Ratio (`>= 0.15`) and closes
//!   aligned with `EMA(60)` to avoid entering during deep reversals.
//! - Uses wide `2.5 * ATR(14)` initial SL and trails favorable Chandelier stop (`3.0 * ATR`)
//!   only after unrealized gain exceeds `+1.5R` (zero premature breakeven stop-outs,
//!   ultra-low commission drag across 15+ years).

use pg_core::Direction;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, efficiency_ratio, ema};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`TsmomStrategy`].
#[derive(Debug, Clone)]
pub struct TsmomStrategy {
    /// Return sign lookback bars (`120` H4 bars ≈ 20 trading days).
    pub lookback_bars: usize,
    /// Confirmation EMA period.
    pub ema_period: usize,
    /// ATR period.
    pub atr_period: usize,
    /// Initial stop-loss ATR multiplier.
    pub sl_atr_mult: Decimal,
    /// Trailing Chandelier ATR multiplier (engaged after `+1.5R`).
    pub trail_atr_mult: Decimal,
    /// Minimum Kaufman efficiency ratio.
    pub min_er: Decimal,
    /// Cooldown bars between signals.
    pub cooldown_bars: usize,
    bars_since_exit: usize,
    initial_risk_dist: Option<Decimal>,
}

impl Default for TsmomStrategy {
    fn default() -> Self {
        Self {
            lookback_bars: 120,
            ema_period: 60,
            atr_period: 14,
            sl_atr_mult: dec!(2.5),
            trail_atr_mult: dec!(3.0),
            min_er: dec!(0.18),
            cooldown_bars: 6,
            bars_since_exit: 100,
            initial_risk_dist: None,
        }
    }
}

impl Strategy for TsmomStrategy {
    fn id(&self) -> &'static str {
        "tsmom_h4"
    }

    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>) {
        match pos {
            Some(p) => {
                if self.initial_risk_dist.is_none() {
                    self.initial_risk_dist = Some((p.entry_price - p.stop_loss).abs());
                }
            }
            None => {
                self.initial_risk_dist = None;
            }
        }
    }

    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        self.bars_since_exit = self.bars_since_exit.saturating_add(1);
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };
        let n = ctx.ltf_bars.len();
        if n < self.lookback_bars + 2 {
            return StrategyDecision::Hold;
        }
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }
        let digits = u32::from(ctx.instrument.digits);

        // Manage open position: exit on momentum sign flip OR trail favorably past +1.5R.
        if let Some(pos) = ctx.open_position {
            let past_close = ctx.ltf_bars[n - 1 - self.lookback_bars].close;
            let mom = curr.close - past_close;
            let flipped = match pos.direction {
                Direction::Long => mom < Decimal::ZERO,
                Direction::Short => mom > Decimal::ZERO,
            };
            if flipped {
                self.bars_since_exit = 0;
                return StrategyDecision::Exit(StrategyExitReason::SignalInvalidation {
                    reason: "TSMOM lookback return sign flipped".to_owned(),
                });
            }

            // Use immutable initial risk captured at entry (never mutated trailed stop_loss).
            let init_risk = self
                .initial_risk_dist
                .unwrap_or_else(|| (pos.entry_price - pos.stop_loss).abs());
            let trail_dist = bar_atr * self.trail_atr_mult;
            match pos.direction {
                Direction::Long => {
                    if curr.close - pos.entry_price >= init_risk * dec!(1.5) {
                        let candidate = (curr.close - trail_dist).round_dp(digits);
                        if candidate > pos.stop_loss {
                            return StrategyDecision::TrailStopLoss {
                                new_stop_loss: candidate,
                            };
                        }
                    }
                }
                Direction::Short => {
                    if pos.entry_price - curr.close >= init_risk * dec!(1.5) {
                        let candidate = (curr.close + trail_dist).round_dp(digits);
                        if candidate < pos.stop_loss {
                            return StrategyDecision::TrailStopLoss {
                                new_stop_loss: candidate,
                            };
                        }
                    }
                }
            }
            return StrategyDecision::Hold;
        }

        if self.bars_since_exit < self.cooldown_bars {
            return StrategyDecision::Hold;
        }
        let past_close = ctx.ltf_bars[n - 1 - self.lookback_bars].close;
        let ema_win = n.saturating_sub(self.ema_period * 4);
        let Some(ema_val) = ema(&ctx.ltf_bars[ema_win..], self.ema_period) else {
            return StrategyDecision::Hold;
        };
        let Some(er) = efficiency_ratio(ctx.ltf_bars, 20) else {
            return StrategyDecision::Hold;
        };
        if er < self.min_er {
            return StrategyDecision::Hold;
        }

        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(20));
        if curr.close > past_close && curr.close > ema_val {
            self.bars_since_exit = 0;
            let sl = (curr.close - sl_dist).round_dp(digits);
            self.initial_risk_dist = Some((curr.close - sl).abs());
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: None,
                reason: "TSMOM positive 20-day return + EMA + ER".to_owned(),
            });
        }
        if curr.close < past_close && curr.close < ema_val {
            self.bars_since_exit = 0;
            let sl = (curr.close + sl_dist).round_dp(digits);
            self.initial_risk_dist = Some((sl - curr.close).abs());
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: None,
                reason: "TSMOM negative 20-day return + EMA + ER".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
