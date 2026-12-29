//! Intraday Strategy C: London-NY Overlap Momentum Expansion (EOD Flat).
//!
//! Thesis:
//! - Measures the completed `London` morning range prior to `NewYork` open.
//! - During `NewYork` session (peak global FX/Gold volume), takes the first decisive
//!   breakout close aligned with H1 `EMA(50)` trend, body >= 45%, min `15`-pip SL floor.
//! - Exits flat before rollover (zero overnight / 3x Wednesday swap).

use chrono::NaiveDate;
use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::{atr, ema};
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`NyMomentumStrategy`].
#[derive(Debug, Clone)]
pub struct NyMomentumStrategy {
    /// Trend EMA period.
    pub trend_ema_period: usize,
    /// ATR period.
    pub atr_period: usize,
    /// SL multiplier in ATR units.
    pub sl_atr_mult: Decimal,
    /// TP R multiple.
    pub reward_to_risk: Decimal,
    /// Minimum body/range ratio.
    pub min_body_ratio: Decimal,
    last_traded_date: Option<NaiveDate>,
}

impl Default for NyMomentumStrategy {
    fn default() -> Self {
        Self {
            trend_ema_period: 50,
            atr_period: 14,
            sl_atr_mult: dec!(2.0),
            reward_to_risk: dec!(1.7),
            min_body_ratio: dec!(0.45),
            last_traded_date: None,
        }
    }
}

impl Strategy for NyMomentumStrategy {
    fn id(&self) -> &'static str {
        "ny_momentum"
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
        if curr.session != TradingSession::NewYork {
            return StrategyDecision::Hold;
        }
        let today = curr.open_time_utc.date_naive();
        if self.last_traded_date == Some(today) || ctx.ltf_bars.len() < self.trend_ema_period + 2 {
            return StrategyDecision::Hold;
        }

        // Measure today's completed London morning bars.
        let mut lon_count = 0usize;
        let mut hi = Decimal::ZERO;
        let mut lo = Decimal::MAX;
        for b in ctx.ltf_bars[..ctx.ltf_bars.len() - 1].iter().rev() {
            if b.open_time_utc.date_naive() != today {
                break;
            }
            if b.session == TradingSession::London {
                if lon_count == 0 {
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
                lon_count += 1;
            }
        }
        if lon_count < 3 || hi <= lo {
            return StrategyDecision::Hold;
        }

        let ema_win = ctx.ltf_bars.len().saturating_sub(self.trend_ema_period * 4);
        let Some(trend_ema) = ema(&ctx.ltf_bars[ema_win..], self.trend_ema_period) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        let range = curr.high - curr.low;
        let body = (curr.close - curr.open).abs();
        if bar_atr <= Decimal::ZERO || range <= Decimal::ZERO || body < range * self.min_body_ratio
        {
            return StrategyDecision::Hold;
        }

        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(15));
        let digits = u32::from(ctx.instrument.digits);

        if curr.close > hi && curr.close > trend_ema && curr.close > curr.open {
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
                reason: "NY overlap breakout above London range w/ EMA50".to_owned(),
            });
        }

        if curr.close < lo && curr.close < trend_ema && curr.close < curr.open {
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
                reason: "NY overlap breakdown below London range w/ EMA50".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
