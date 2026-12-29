//! Futures Strategy 2: Session VWAP / Prior-Day High-Low Fade (`MES`, `MGC`).
//!
//! Thesis:
//! - Skips the opening 15-minute cash impulse (`09:30–09:45 ET`).
//! - Evaluates mean-reversion fades between `09:45–14:30 America/New_York` when price
//!   stretches beyond session VWAP (ATR exhaustion filter) or sweeps PDH/PDL and rejects
//!   with a decisive wick back inside range.
//! - Mandatory ATR-based Stop-Loss beyond rejection extreme, capped daily attempts,
//!   flat by `16:15 ET`.

use pg_core::{cme_trading_date, Direction};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::futures::{
    ceil_to_tick, closed_bars_prefix, floor_to_tick, in_ny_window, is_flat_cutoff_or_closed,
    prev_cme_day_high_low, rth_session_vwap, DailyTradeCounter,
};
use crate::futures_traits::{FuturesStrategy, FuturesStrategyContext};
use crate::indicators::atr;
use crate::traits::{PositionSyncState, StrategyDecision, StrategyEntryIntent, StrategyExitReason};

const ENTRY_START_MINS: u32 = 9 * 60 + 45;
const ENTRY_END_MINS: u32 = 14 * 60 + 30;

/// Parameters & hydrated state for [`VwapPrevDayFadeStrategy`].
#[derive(Debug, Clone)]
pub struct VwapPrevDayFadeStrategy {
    /// ATR lookback period on LTF bars.
    pub atr_period: usize,
    /// Minimum bars required in prior CME trading day to establish PDH/PDL.
    pub min_prev_day_bars: usize,
    /// Minimum price stretch from session VWAP in ATR multiples (exhaustion filter).
    pub min_vwap_ext_atr: Decimal,
    /// Minimum rejection wick ratio relative to total bar range.
    pub min_wick_ratio: Decimal,
    /// Extra stop-loss buffer beyond bar high/low in ATR multiples.
    pub sl_atr_buffer: Decimal,
    /// Minimum stop-loss distance in ATR multiples.
    pub min_sl_atr_mult: Decimal,
    /// Minimum stop-loss distance in ticks.
    pub min_sl_ticks: u32,
    /// Minimum reward-to-risk accepted when targeting session VWAP.
    pub min_reward_to_risk: Decimal,
    /// Fallback reward-to-risk multiple when VWAP target is too close.
    pub default_reward_to_risk: Decimal,
    /// Maximum fade attempts per CME trading day.
    pub max_trades_per_day: u32,
    daily_trades: DailyTradeCounter,
}

impl Default for VwapPrevDayFadeStrategy {
    fn default() -> Self {
        Self {
            atr_period: 14,
            min_prev_day_bars: 4,
            min_vwap_ext_atr: dec!(1.2),
            min_wick_ratio: dec!(0.30),
            sl_atr_buffer: dec!(0.4),
            min_sl_atr_mult: dec!(1.2),
            min_sl_ticks: 8,
            min_reward_to_risk: dec!(1.2),
            default_reward_to_risk: dec!(1.5),
            max_trades_per_day: 2,
            daily_trades: DailyTradeCounter::default(),
        }
    }
}

impl FuturesStrategy for VwapPrevDayFadeStrategy {
    fn id(&self) -> &'static str {
        "vwap_prevday_fade"
    }

    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>) {
        if let Some(p) = pos {
            self.daily_trades.sync_from_open_time(p.opened_at_utc);
        }
    }

    fn on_closed_bar(&mut self, ctx: &FuturesStrategyContext<'_>) -> StrategyDecision {
        // Always check flat cutoff on wall clock first (never block exits!).
        if ctx.open_position.is_some() {
            if is_flat_cutoff_or_closed(ctx.now_utc) {
                return StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat);
            }
            return StrategyDecision::Hold;
        }

        if is_flat_cutoff_or_closed(ctx.now_utc) {
            return StrategyDecision::Hold;
        }

        let closed_ltf = closed_bars_prefix(ctx.ltf_bars, ctx.now_utc);
        if closed_ltf.len() < self.atr_period + 1 {
            return StrategyDecision::Hold;
        }
        let curr = &closed_ltf[closed_ltf.len() - 1];

        // Skip first 15m impulse (09:30–09:45 ET); halt new entries at 14:30 ET.
        if !in_ny_window(curr.open_time_utc, ENTRY_START_MINS, ENTRY_END_MINS) {
            return StrategyDecision::Hold;
        }

        let today = cme_trading_date(curr.open_time_utc);
        if !self.daily_trades.can_enter(today, self.max_trades_per_day) {
            return StrategyDecision::Hold;
        }

        let Some(session_vwap) = rth_session_vwap(closed_ltf, today) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(closed_ltf, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        let range = curr.high - curr.low;
        if bar_atr <= Decimal::ZERO || range <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let prev_hl = prev_cme_day_high_low(
            &closed_ltf[..closed_ltf.len() - 1],
            today,
            self.min_prev_day_bars,
        );
        let tick = ctx.instrument.tick_size;
        let digits = ctx.instrument.digits;
        let min_sl_dist =
            (bar_atr * self.min_sl_atr_mult).max(tick * Decimal::from(self.min_sl_ticks));
        let ext_threshold = bar_atr * self.min_vwap_ext_atr;
        let buffer = bar_atr * self.sl_atr_buffer;

        // Short fade: exhausted above VWAP with upper rejection wick (either PDH sweep or pure VWAP stretch).
        let upper_wick = curr.high - curr.open.max(curr.close);
        let short_pdh_sweep = matches!(
            prev_hl,
            Some((pdh, pdl)) if curr.high > pdh && curr.close < pdh && curr.close > pdl
        );
        let short_vwap_ext = curr.high - session_vwap >= ext_threshold
            && curr.close < curr.open
            && curr.close > session_vwap;
        if (short_pdh_sweep || short_vwap_ext)
            && curr.high - session_vwap >= ext_threshold
            && upper_wick >= range * self.min_wick_ratio
        {
            let sl_dist = ((curr.high + buffer) - curr.close).max(min_sl_dist);
            let Some(sl) = ceil_to_tick(curr.close + sl_dist, tick, digits) else {
                return StrategyDecision::Hold;
            };
            if sl <= curr.close {
                return StrategyDecision::Hold;
            }
            let actual_risk = sl - curr.close;
            let raw_tp = if curr.close - session_vwap >= actual_risk * self.min_reward_to_risk {
                session_vwap
            } else {
                curr.close - actual_risk * self.default_reward_to_risk
            };
            let tp =
                ceil_to_tick(raw_tp, tick, digits).filter(|&t| t > Decimal::ZERO && t < curr.close);
            self.daily_trades.record_entry(today);
            let reason = if short_pdh_sweep {
                "PDH sweep rejected back inside range above session VWAP"
            } else {
                "Session VWAP upside ATR exhaustion rejection short"
            };
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: reason.to_owned(),
            });
        }

        // Long fade: exhausted below VWAP with lower rejection wick (either PDL sweep or pure VWAP stretch).
        let lower_wick = curr.open.min(curr.close) - curr.low;
        let long_pdl_sweep = matches!(
            prev_hl,
            Some((pdh, pdl)) if curr.low < pdl && curr.close > pdl && curr.close < pdh
        );
        let long_vwap_ext = session_vwap - curr.low >= ext_threshold
            && curr.close > curr.open
            && curr.close < session_vwap;
        if (long_pdl_sweep || long_vwap_ext)
            && session_vwap - curr.low >= ext_threshold
            && lower_wick >= range * self.min_wick_ratio
        {
            let sl_dist = (curr.close - (curr.low - buffer)).max(min_sl_dist);
            let Some(sl) = floor_to_tick(curr.close - sl_dist, tick, digits) else {
                return StrategyDecision::Hold;
            };
            if sl <= Decimal::ZERO || sl >= curr.close {
                return StrategyDecision::Hold;
            }
            let actual_risk = curr.close - sl;
            let raw_tp = if session_vwap - curr.close >= actual_risk * self.min_reward_to_risk {
                session_vwap
            } else {
                curr.close + actual_risk * self.default_reward_to_risk
            };
            let tp = floor_to_tick(raw_tp, tick, digits).filter(|&t| t > curr.close);
            self.daily_trades.record_entry(today);
            let reason = if long_pdl_sweep {
                "PDL sweep reclaimed back inside range below session VWAP"
            } else {
                "Session VWAP downside ATR exhaustion rejection long"
            };
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: reason.to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
