//! Intraday Strategy B: PDH/PDL Failed-Breakout Liquidity Sweep Reversal ("Turtle Soup").
//!
//! Thesis:
//! - Anti-breakout complement to `prev_day_breakout`!
//! - When price sweeps past yesterday's High/Low during `London`/`NewYork` and decisively
//!   rejects back inside with a strong rejection wick (>= 35% of bar range), fade back
//!   inside the prior day's range (`1.6R` TP, EOD flat before rollover).

use chrono::NaiveDate;
use pg_core::{Direction, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::indicators::atr;
use crate::strategies::prev_day_breakout::prev_day_high_low;
use crate::traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};

/// Parameters for [`OpeningFadeReversionStrategy`].
#[derive(Debug, Clone)]
pub struct OpeningFadeReversionStrategy {
    /// ATR period.
    pub atr_period: usize,
    /// Minimum wick fraction confirming liquidity rejection.
    pub min_wick_ratio: Decimal,
    /// Take-profit R multiple.
    pub reward_to_risk: Decimal,
    last_traded_date: Option<NaiveDate>,
}

impl Default for OpeningFadeReversionStrategy {
    fn default() -> Self {
        Self {
            atr_period: 14,
            min_wick_ratio: dec!(0.35),
            reward_to_risk: dec!(1.6),
            last_traded_date: None,
        }
    }
}

impl Strategy for OpeningFadeReversionStrategy {
    fn id(&self) -> &'static str {
        "opening_fade_reversion"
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
        if self.last_traded_date == Some(today) || ctx.ltf_bars.len() < 30 {
            return StrategyDecision::Hold;
        }
        let Some((pdh, pdl)) = prev_day_high_low(&ctx.ltf_bars[..ctx.ltf_bars.len() - 1], today)
        else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(ctx.ltf_bars, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        let range = curr.high - curr.low;
        if bar_atr <= Decimal::ZERO || range <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let min_sl = ctx.instrument.pip_size * dec!(15);
        let buffer = bar_atr * dec!(0.5);
        let digits = u32::from(ctx.instrument.digits);

        // Bearish sweep-and-reclaim above PDH.
        let upper_wick = curr.high - curr.open.max(curr.close);
        if curr.high > pdh
            && curr.close < pdh
            && curr.close > pdl
            && upper_wick >= range * self.min_wick_ratio
        {
            self.last_traded_date = Some(today);
            let sl_dist = ((curr.high + buffer) - curr.close).max(min_sl);
            let sl = (curr.close + sl_dist).round_dp(digits);
            let tp = (curr.close - sl_dist * self.reward_to_risk).round_dp(digits);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "PDH sweep rejected back inside prior-day range".to_owned(),
            });
        }

        // Bullish sweep-and-reclaim below PDL.
        let lower_wick = curr.open.min(curr.close) - curr.low;
        if curr.low < pdl
            && curr.close > pdl
            && curr.close < pdh
            && lower_wick >= range * self.min_wick_ratio
        {
            self.last_traded_date = Some(today);
            let sl_dist = (curr.close - (curr.low - buffer)).max(min_sl);
            let sl = (curr.close - sl_dist).round_dp(digits);
            let tp = (curr.close + sl_dist * self.reward_to_risk).round_dp(digits);
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: Some(tp),
                reason: "PDL sweep reclaimed back inside prior-day range".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
