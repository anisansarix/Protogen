//! Intraday Strategy A: Previous-Day High/Low (PDH/PDL) Structural Breakout (EOD Flat).
//!
//! Thesis:
//! - Institutional stops and breakout orders cluster above PDH and below PDL.
//! - Triggers during `London` or `NewYork` when an H1 bar closes decisively outside
//!   yesterday's UTC High/Low with body >= 45% of bar range and healthy ATR.
//! - Enforces a minimum `15`-pip SL floor on FX so friction stays < 4% of R, max 1 trade/day.

use chrono::NaiveDate;
use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::atr;
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`PrevDayBreakoutStrategy`].
#[derive(Debug, Clone)]
pub struct PrevDayBreakoutStrategy {
    /// ATR period.
    pub atr_period: usize,
    /// Stop-loss ATR multiplier.
    pub sl_atr_mult: Decimal,
    /// Take-profit R multiple.
    pub reward_to_risk: Decimal,
    /// Minimum candle body / range ratio confirming decisive breakout.
    pub min_body_ratio: Decimal,
    last_traded_date: Option<NaiveDate>,
}

impl Default for PrevDayBreakoutStrategy {
    fn default() -> Self {
        Self {
            atr_period: 14,
            sl_atr_mult: dec!(2.0),
            reward_to_risk: dec!(1.8),
            min_body_ratio: dec!(0.45),
            last_traded_date: None,
        }
    }
}

impl Strategy for PrevDayBreakoutStrategy {
    fn id(&self) -> &'static str {
        "prev_day_breakout"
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
        if !matches!(
            curr.session,
            TradingSession::London | TradingSession::NewYork
        ) {
            return StrategyDecision::Hold;
        }
        let today = curr.open_time_utc.date_naive();
        if self.last_traded_date == Some(today) || ctx.ltf_bars.len() < 60 {
            return StrategyDecision::Hold;
        }

        let Some((pdh, pdl)) = prev_day_high_low(&ctx.ltf_bars[..ctx.ltf_bars.len() - 1], today)
        else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        let Some(slow_atr) = atr(ctx.ltf_bars, 50) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO || bar_atr < slow_atr * dec!(0.9) {
            return StrategyDecision::Hold;
        }

        let range = curr.high - curr.low;
        let body = (curr.close - curr.open).abs();
        if range <= Decimal::ZERO || body < range * self.min_body_ratio {
            return StrategyDecision::Hold;
        }

        let prev = &ctx.ltf_bars[ctx.ltf_bars.len() - 2];
        let sl_dist = (bar_atr * self.sl_atr_mult).max(ctx.instrument.pip_size * dec!(15));
        let digits = u32::from(ctx.instrument.digits);

        if prev.close <= pdh && curr.close > pdh && curr.close > curr.open {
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
                reason: "PDH breakout close w/ body & ATR filter".to_owned(),
            });
        }

        if prev.close >= pdl && curr.close < pdl && curr.close < curr.open {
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
                reason: "PDL breakdown close w/ body & ATR filter".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}

/// Scans backwards to compute the exact prior UTC trading day's `(High, Low)`.
pub(crate) fn prev_day_high_low(
    bars: &[pg_data::UtcBar],
    today: NaiveDate,
) -> Option<(Decimal, Decimal)> {
    let mut prev_date: Option<NaiveDate> = None;
    let mut hi = Decimal::ZERO;
    let mut lo = Decimal::MAX;
    let mut count = 0usize;

    for b in bars.iter().rev() {
        let d = b.open_time_utc.date_naive();
        if d >= today {
            continue;
        }
        match prev_date {
            None => {
                prev_date = Some(d);
                hi = b.high;
                lo = b.low;
                count = 1;
            }
            Some(pd) if d == pd => {
                if b.high > hi {
                    hi = b.high;
                }
                if b.low < lo {
                    lo = b.low;
                }
                count += 1;
            }
            Some(_) => break,
        }
    }

    if count >= 6 && hi > lo {
        Some((hi, lo))
    } else {
        None
    }
}
