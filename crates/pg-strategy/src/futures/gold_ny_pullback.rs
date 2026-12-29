//! Futures Strategy 3: COMEX/NY Gold Momentum Pullback (`MGC`).
//!
//! Thesis:
//! - Adapts `LondonPullbackStrategy` to COMEX/NY Gold (`08:20–13:00 America/New_York`).
//! - Uses closed HTF EMA alignment (falling back to LTF EMAs if HTF bars are insufficient)
//!   to define directional momentum bias.
//! - Enters on pullback reclaim/rejection of the fast LTF EMA with ATR-normalized SL.
//! - Manages winners with breakeven ratchet at `+1.0R` and favorable-only ATR trailing.
//! - Low turnover (max 2 trades/day), flat by `16:15 ET`.

use pg_core::{cme_trading_date, Direction};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::futures::{
    ceil_to_tick, closed_bars_prefix, floor_to_tick, in_ny_window, is_flat_cutoff_or_closed,
    DailyTradeCounter,
};
use crate::futures_traits::{FuturesStrategy, FuturesStrategyContext};
use crate::indicators::{atr, ema};
use crate::traits::{PositionSyncState, StrategyDecision, StrategyEntryIntent, StrategyExitReason};

const ENTRY_START_MINS: u32 = 8 * 60 + 20;
const ENTRY_END_MINS: u32 = 13 * 60;

/// Parameters & hydrated state for [`GoldNyPullbackStrategy`].
#[derive(Debug, Clone)]
pub struct GoldNyPullbackStrategy {
    /// Fast EMA period for HTF momentum bias.
    pub htf_fast_ema: usize,
    /// Slow EMA period for HTF momentum bias.
    pub htf_slow_ema: usize,
    /// Pullback EMA period on LTF bars.
    pub ltf_ema: usize,
    /// ATR lookback period on LTF bars.
    pub atr_period: usize,
    /// Stop-loss distance in ATR multiples.
    pub sl_atr_mult: Decimal,
    /// Minimum stop-loss distance in ticks.
    pub min_sl_ticks: u32,
    /// Take-profit reward-to-risk ratio (`R`).
    pub reward_to_risk: Decimal,
    /// Favorable move in `R` required to move SL to breakeven.
    pub breakeven_trigger_r: Decimal,
    /// ATR trailing-stop distance applied once position is profitable.
    pub trail_atr_mult: Decimal,
    /// Maximum trades permitted per CME trading day.
    pub max_trades_per_day: u32,
    daily_trades: DailyTradeCounter,
    initial_risk_dist: Option<Decimal>,
    moved_to_be: bool,
}

impl Default for GoldNyPullbackStrategy {
    fn default() -> Self {
        Self {
            htf_fast_ema: 20,
            htf_slow_ema: 50,
            ltf_ema: 20,
            atr_period: 14,
            sl_atr_mult: dec!(1.5),
            min_sl_ticks: 8,
            reward_to_risk: dec!(1.8),
            breakeven_trigger_r: dec!(1.0),
            trail_atr_mult: dec!(1.8),
            max_trades_per_day: 2,
            daily_trades: DailyTradeCounter::default(),
            initial_risk_dist: None,
            moved_to_be: false,
        }
    }
}

impl GoldNyPullbackStrategy {
    fn manage_open_position(
        &mut self,
        pos: &PositionSyncState,
        ctx: &FuturesStrategyContext<'_>,
        closed_ltf: &[pg_data::UtcBar],
    ) -> StrategyDecision {
        let Some(curr) = closed_ltf.last() else {
            return StrategyDecision::Hold;
        };
        let tick = ctx.instrument.tick_size;
        let digits = ctx.instrument.digits;
        let risk_dist = self
            .initial_risk_dist
            .unwrap_or_else(|| (pos.entry_price - pos.stop_loss).abs());
        let favorable_move = match pos.direction {
            Direction::Long => curr.close - pos.entry_price,
            Direction::Short => pos.entry_price - curr.close,
        };

        // 1. Breakeven ratchet once favorable move >= breakeven_trigger_r * R.
        let mut best_sl: Option<Decimal> = None;
        if !self.moved_to_be
            && risk_dist > Decimal::ZERO
            && favorable_move >= risk_dist * self.breakeven_trigger_r
        {
            let be_candidate = match pos.direction {
                Direction::Long => floor_to_tick(pos.entry_price, tick, digits),
                Direction::Short => ceil_to_tick(pos.entry_price, tick, digits),
            };
            if let Some(be) = be_candidate {
                let improves = match pos.direction {
                    Direction::Long => be > pos.stop_loss && be < curr.close,
                    Direction::Short => be < pos.stop_loss && be > curr.close,
                };
                if improves {
                    best_sl = Some(be);
                }
            }
        }

        // 2. Favorable-only ATR trail once position is in profit.
        if favorable_move > Decimal::ZERO {
            if let Some(bar_atr) = atr(closed_ltf, self.atr_period) {
                if bar_atr > Decimal::ZERO {
                    let trail_dist = bar_atr * self.trail_atr_mult;
                    let candidate = match pos.direction {
                        Direction::Long => floor_to_tick(curr.close - trail_dist, tick, digits),
                        Direction::Short => ceil_to_tick(curr.close + trail_dist, tick, digits),
                    };
                    if let Some(cand) = candidate {
                        let ref_sl = best_sl.unwrap_or(pos.stop_loss);
                        let improves = match pos.direction {
                            Direction::Long => cand > ref_sl && cand < curr.close,
                            Direction::Short => cand < ref_sl && cand > curr.close,
                        };
                        if improves {
                            best_sl = Some(cand);
                        }
                    }
                }
            }
        }

        if let Some(new_stop_loss) = best_sl {
            match pos.direction {
                Direction::Long if new_stop_loss >= pos.entry_price => self.moved_to_be = true,
                Direction::Short if new_stop_loss <= pos.entry_price => self.moved_to_be = true,
                _ => {}
            }
            return StrategyDecision::TrailStopLoss { new_stop_loss };
        }

        StrategyDecision::Hold
    }
}

impl FuturesStrategy for GoldNyPullbackStrategy {
    fn id(&self) -> &'static str {
        "gold_ny_pullback"
    }

    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>) {
        match pos {
            None => {
                self.moved_to_be = false;
                self.initial_risk_dist = None;
            }
            Some(p) => {
                self.daily_trades.sync_from_open_time(p.opened_at_utc);
                self.moved_to_be = match p.direction {
                    Direction::Long => p.stop_loss >= p.entry_price,
                    Direction::Short => p.stop_loss <= p.entry_price,
                };
                if !self.moved_to_be {
                    let dist = (p.entry_price - p.stop_loss).abs();
                    self.initial_risk_dist = (dist > Decimal::ZERO).then_some(dist);
                }
            }
        }
    }

    fn on_closed_bar(&mut self, ctx: &FuturesStrategyContext<'_>) -> StrategyDecision {
        // Always check flat cutoff on wall clock first (never block exits!).
        if let Some(pos) = ctx.open_position {
            if is_flat_cutoff_or_closed(ctx.now_utc) {
                return StrategyDecision::Exit(StrategyExitReason::EndOfDayFlat);
            }
            let closed_ltf = closed_bars_prefix(ctx.ltf_bars, ctx.now_utc);
            return self.manage_open_position(pos, ctx, closed_ltf);
        }

        if is_flat_cutoff_or_closed(ctx.now_utc) {
            return StrategyDecision::Hold;
        }

        let closed_ltf = closed_bars_prefix(ctx.ltf_bars, ctx.now_utc);
        if closed_ltf.len() < self.ltf_ema.max(self.atr_period + 1) + 1 {
            return StrategyDecision::Hold;
        }
        let curr = &closed_ltf[closed_ltf.len() - 1];
        let prev = &closed_ltf[closed_ltf.len() - 2];

        // COMEX/NY momentum window: 08:20–13:00 America/New_York.
        if !in_ny_window(curr.open_time_utc, ENTRY_START_MINS, ENTRY_END_MINS) {
            return StrategyDecision::Hold;
        }

        let today = cme_trading_date(curr.open_time_utc);
        if !self.daily_trades.can_enter(today, self.max_trades_per_day) {
            return StrategyDecision::Hold;
        }

        let closed_htf = closed_bars_prefix(ctx.htf_bars, ctx.now_utc);
        let bias_src = if closed_htf.len() >= self.htf_slow_ema {
            closed_htf
        } else {
            closed_ltf
        };
        if bias_src.len() < self.htf_slow_ema {
            return StrategyDecision::Hold;
        }

        let htf_fast_win = bias_src.len().saturating_sub(self.htf_fast_ema * 8);
        let htf_slow_win = bias_src.len().saturating_sub(self.htf_slow_ema * 8);
        let ltf_win = closed_ltf.len().saturating_sub(self.ltf_ema * 8);

        let Some(htf_fast) = ema(&bias_src[htf_fast_win..], self.htf_fast_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(htf_slow) = ema(&bias_src[htf_slow_win..], self.htf_slow_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(ltf_ma) = ema(&closed_ltf[ltf_win..], self.ltf_ema) else {
            return StrategyDecision::Hold;
        };
        let Some(bar_atr) = atr(closed_ltf, self.atr_period) else {
            return StrategyDecision::Hold;
        };
        if bar_atr <= Decimal::ZERO {
            return StrategyDecision::Hold;
        }

        let tick = ctx.instrument.tick_size;
        let digits = ctx.instrument.digits;
        let sl_dist = (bar_atr * self.sl_atr_mult).max(tick * Decimal::from(self.min_sl_ticks));

        if htf_fast > htf_slow
            && prev.low <= ltf_ma
            && curr.close > ltf_ma
            && curr.close > curr.open
        {
            let Some(sl) = floor_to_tick(curr.close - sl_dist, tick, digits) else {
                return StrategyDecision::Hold;
            };
            if sl <= Decimal::ZERO || sl >= curr.close {
                return StrategyDecision::Hold;
            }
            let actual_risk = curr.close - sl;
            let tp = floor_to_tick(curr.close + actual_risk * self.reward_to_risk, tick, digits)
                .filter(|&t| t > curr.close);
            self.daily_trades.record_entry(today);
            self.initial_risk_dist = Some(actual_risk);
            self.moved_to_be = false;
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Long,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "COMEX/NY Gold bullish momentum EMA pullback reclaim".to_owned(),
            });
        }

        if htf_fast < htf_slow
            && prev.high >= ltf_ma
            && curr.close < ltf_ma
            && curr.close < curr.open
        {
            let Some(sl) = ceil_to_tick(curr.close + sl_dist, tick, digits) else {
                return StrategyDecision::Hold;
            };
            if sl <= curr.close {
                return StrategyDecision::Hold;
            }
            let actual_risk = sl - curr.close;
            let tp = ceil_to_tick(curr.close - actual_risk * self.reward_to_risk, tick, digits)
                .filter(|&t| t > Decimal::ZERO && t < curr.close);
            self.daily_trades.record_entry(today);
            self.initial_risk_dist = Some(actual_risk);
            self.moved_to_be = false;
            return StrategyDecision::Enter(StrategyEntryIntent {
                strategy_id: self.id().to_owned(),
                symbol: ctx.instrument.symbol.clone(),
                direction: Direction::Short,
                entry_price: curr.close,
                stop_loss: sl,
                take_profit: tp,
                reason: "COMEX/NY Gold bearish momentum EMA pullback rejection".to_owned(),
            });
        }

        StrategyDecision::Hold
    }
}
