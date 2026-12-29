//! Strategy 3: Donchian Channel Volatility-Scaled Trend Breakout (H1/swing-safe).
//!
//! Thesis:
//! - Captures sustained institutional multi-day order-flow breakouts while filtering
//!   out choppy ranges using a macro EMA(200) filter and minimum Kaufman Efficiency Ratio.
//! - Uses a wide `2.5 * ATR(14)` Stop-Loss so spread + commission drag stays < 3% of R.
//! - Exits via opposite `exit_period` channel break or `2.4R` TP (no premature BE stop-out).

use pg_core::Direction;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, donchian_high_prior, donchian_low_prior, efficiency_ratio, ema};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`DonchianTrendStrategy`].
#[derive(Debug, Clone)]
pub struct DonchianTrendStrategy {
    /// Breakout entry channel lookback bars (prior completed bars).
    pub entry_period: usize,
    /// Opposite-channel exit lookback bars.
    pub exit_period: usize,
    /// Macro trend EMA filter period.
    pub trend_ema_period: usize,
    /// ATR period for stop sizing.
    pub atr_period: usize,
    /// Stop-loss distance multiplier in ATR units.
    pub sl_atr_mult: Decimal,
    /// Take-profit R multiple (`None` = uncapped trend-following channel exit).
    pub reward_to_risk: Option<Decimal>,
    /// Minimum Kaufman ER over `er_period` to filter flat chop.
    pub min_efficiency_ratio: Decimal,
    /// Efficiency ratio lookback bars.
    pub er_period: usize,
    /// Minimum cooldown bars after closing a trade.
    pub cooldown_bars: usize,
    /// Minimum breakout bar body/range ratio (`0.0` = disabled).
    pub min_body_ratio: Decimal,
    /// Require short ATR(14) > long ATR(50) volatility expansion.
    pub require_atr_expansion: bool,
    bars_since_signal: usize,
}

impl Default for DonchianTrendStrategy {
    fn default() -> Self {
        Self {
            entry_period: 55,
            exit_period: 20,
            trend_ema_period: 200,
            atr_period: 14,
            sl_atr_mult: dec!(2.5),
            reward_to_risk: Some(dec!(2.4)),
            min_efficiency_ratio: dec!(0.22),
            er_period: 20,
            cooldown_bars: 6,
            min_body_ratio: Decimal::ZERO,
            require_atr_expansion: false,
            bars_since_signal: 100,
        }
    }
}

impl DonchianTrendStrategy {
    /// Variant A: Uncapped trend-following exit (opposite Donchian channel only, no TP cap).
    #[must_use]
    pub fn uncapped() -> Self {
        Self {
            reward_to_risk: None,
            ..Self::default()
        }
    }

    /// Variant B: Quality breakout (body ratio >= 0.45, ATR expansion, 3.0R TP, tighter exit).
    #[must_use]
    pub fn quality_breakout() -> Self {
        Self {
            exit_period: 15,
            sl_atr_mult: dec!(2.0),
            reward_to_risk: Some(dec!(3.0)),
            min_body_ratio: dec!(0.45),
            require_atr_expansion: true,
            ..Self::default()
        }
    }
}

impl Strategy for DonchianTrendStrategy {
    fn id(&self) -> &'static str {
        "donchian_trend"
    }

    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}

    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision {
        self.bars_since_signal = self.bars_since_signal.saturating_add(1);
        let Some(curr) = ctx.ltf_bars.last() else {
            return StrategyDecision::Hold;
        };

        if let Some(pos) = ctx.open_position {
            match pos.direction {
                Direction::Long => {
                    if let Some(exit_low) = donchian_low_prior(ctx.ltf_bars, self.exit_period) {
                        if curr.close < exit_low {
                            self.bars_since_signal = 0;
                            return StrategyDecision::Exit(
                                StrategyExitReason::SignalInvalidation {
                                    reason: "closed below exit Donchian low".to_owned(),
                                },
                            );
                        }
                    }
                }
                Direction::Short => {
                    if let Some(exit_high) = donchian_high_prior(ctx.ltf_bars, self.exit_period) {
                        if curr.close > exit_high {
                            self.bars_since_signal = 0;
                            return StrategyDecision::Exit(
                                StrategyExitReason::SignalInvalidation {
                                    reason: "closed above exit Donchian high".to_owned(),
                                },
                            );
                        }
                    }
                }
            }
            return StrategyDecision::Hold;
        }

        if self.bars_since_signal < self.cooldown_bars {
            return StrategyDecision::Hold;
        }
        let min_bars = self
            .entry_period
            .max(self.trend_ema_period)
            .max(self.atr_period)
            .max(self.er_period)
            + 2;
        if ctx.ltf_bars.len() < min_bars {
            return StrategyDecision::Hold;
        }

        let ema_win = ctx.ltf_bars.len().saturating_sub(self.trend_ema_period * 4);
        let Some(trend_ema) = ema(&ctx.ltf_bars[ema_win..], self.trend_ema_period) else {
            return StrategyDecision::Hold;
        };
        let Some(hi) = donchian_high_prior(ctx.ltf_bars, self.entry_period) else {
            return StrategyDecision::Hold;
        };
        let Some(lo) = donchian_low_prior(ctx.ltf_bars, self.entry_period) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        let Some(er) = efficiency_ratio(ctx.ltf_bars, self.er_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO || er < self.min_efficiency_ratio {
            return StrategyDecision::Hold;
        }
        if self.require_atr_expansion {
            let Some(slow_atr) = atr(ctx.ltf_bars, 50) else {
                return StrategyDecision::Hold;
            };
            if bar_atr <= slow_atr {
                return StrategyDecision::Hold;
            }
        }
        if self.min_body_ratio > Decimal::ZERO {
            let bar_range = curr.high - curr.low;
            let bar_body = (curr.close - curr.open).abs();
            if bar_range <= Decimal::ZERO || bar_body < bar_range * self.min_body_ratio {
                return StrategyDecision::Hold;
            }
        }

        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(12));
        let digits = u32::from(ctx.instrument.digits);

        if curr.close > hi && curr.close > trend_ema {
            self.bars_since_signal = 0;
            let sl = (curr.close - sl_dist).round_dp(digits);
            let tp = self
                .reward_to_risk
                .map(|r| (curr.close + sl_dist * r).round_dp(digits));
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "Donchian breakout long aligned with EMA200 & ER".to_owned(),
            });
        }

        if curr.close < lo && curr.close < trend_ema {
            self.bars_since_signal = 0;
            let sl = (curr.close + sl_dist).round_dp(digits);
            let tp = self
                .reward_to_risk
                .map(|r| (curr.close - sl_dist * r).round_dp(digits));
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "Donchian breakout short aligned with EMA200 & ER".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
