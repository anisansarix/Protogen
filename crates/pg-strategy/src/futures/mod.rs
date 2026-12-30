//! Shared DST-aware helpers and RTH-bounded M5/M15 futures strategy candidates.
//!
//! All strategies enforce:
//! - Closed-bar visibility only (zero lookahead bias).
//! - Mandatory ATR-based Stop-Loss aligned strictly to `tick_size`.
//! - Strategy flat cutoff at `16:15 America/New_York` (strictly ahead of `16:40` engine
//!   force-flat and `16:45` Lucid cutoff).
//! - Low daily turnover capped per CME trading day.

pub mod gold_ny_pullback;
pub mod ny_orb_trend;
pub mod vwap_prevday_fade;

pub use gold_ny_pullback::GoldNyPullbackStrategy;
pub use ny_orb_trend::NyOrbTrendStrategy;
pub use vwap_prevday_fade::VwapPrevDayFadeStrategy;

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc, Weekday};
use pg_core::decimal::{checked_div, checked_mul};
use pg_core::{cme_session_at, cme_trading_date, parse_tz, CmeSession};
use pg_data::UtcBar;
use rust_decimal::Decimal;

use crate::indicators::vwap;

/// Strategy flat cutoff in `America/New_York` minutes past midnight (`16:15 ET`).
pub(crate) const FLAT_CUTOFF_MINS: u32 = 16 * 60 + 15;

/// Regular Trading Hours open in `America/New_York` minutes past midnight (`09:30 ET`).
pub(crate) const RTH_OPEN_MINS: u32 = 9 * 60 + 30;

/// Returns `(ny_local_date, minutes_past_midnight, weekday)` in DST-aware `America/New_York`.
#[must_use]
pub(crate) fn ny_local(utc: DateTime<Utc>) -> Option<(NaiveDate, u32, Weekday)> {
    let tz = parse_tz("America/New_York").ok()?;
    let ny = utc.with_timezone(&tz);
    Some((ny.date_naive(), ny.hour() * 60 + ny.minute(), ny.weekday()))
}

/// Returns `(ny_local_date, minutes_past_midnight)` in DST-aware `America/New_York`.
#[must_use]
pub(crate) fn ny_date_and_mins(utc: DateTime<Utc>) -> Option<(NaiveDate, u32)> {
    let (d, mins, _) = ny_local(utc)?;
    Some((d, mins))
}

/// Returns `true` when `utc` is at/after the `16:15 ET` strategy flat cutoff on a weekday,
/// or inside CME/Lucid flat, maintenance, or weekend closed hours (fails closed on TZ error).
#[must_use]
pub(crate) fn is_flat_cutoff_or_closed(utc: DateTime<Utc>) -> bool {
    if matches!(
        cme_session_at(utc),
        CmeSession::LucidFlatWindow | CmeSession::MaintenanceBreak | CmeSession::WeekendClosed
    ) {
        return true;
    }
    let Some((_, mins, wd)) = ny_local(utc) else {
        return true;
    };
    if matches!(
        wd,
        Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu | Weekday::Fri
    ) {
        return mins >= FLAT_CUTOFF_MINS;
    }
    false
}

/// Returns `true` when `utc` is on a weekday with `start_mins <= local_mins < end_mins` ET.
#[must_use]
pub(crate) fn in_ny_window(utc: DateTime<Utc>, start_mins: u32, end_mins: u32) -> bool {
    let Some((_, mins, wd)) = ny_local(utc) else {
        return false;
    };
    if !matches!(
        wd,
        Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu | Weekday::Fri
    ) {
        return false;
    }
    mins >= start_mins && mins < end_mins
}

/// Returns the contiguous prefix of bars strictly closed by `now_utc`.
///
/// Guarantees zero lookahead even if a caller passes a trailing forming bar.
#[must_use]
pub(crate) fn closed_bars_prefix(bars: &[UtcBar], now_utc: DateTime<Utc>) -> &[UtcBar] {
    let mut end = bars.len();
    while end > 0 && !bars[end - 1].is_closed_at(now_utc) {
        end -= 1;
    }
    &bars[..end]
}

/// Floors `price` down to the nearest exact multiple of `tick_size`.
#[must_use]
pub(crate) fn floor_to_tick(price: Decimal, tick_size: Decimal, digits: u8) -> Option<Decimal> {
    if tick_size <= Decimal::ZERO {
        return None;
    }
    let steps = checked_div(price, tick_size, "floor_tick_div")
        .ok()?
        .floor();
    let rounded = checked_mul(steps, tick_size, "floor_tick_mul").ok()?;
    Some(rounded.round_dp(u32::from(digits)))
}

/// Ceils `price` up to the nearest exact multiple of `tick_size`.
#[must_use]
pub(crate) fn ceil_to_tick(price: Decimal, tick_size: Decimal, digits: u8) -> Option<Decimal> {
    if tick_size <= Decimal::ZERO {
        return None;
    }
    let steps = checked_div(price, tick_size, "ceil_tick_div").ok()?.ceil();
    let rounded = checked_mul(steps, tick_size, "ceil_tick_mul").ok()?;
    Some(rounded.round_dp(u32::from(digits)))
}

/// Tracks per-CME-trading-day entry count cleanly across session rollovers and restarts.
#[derive(Debug, Clone, Default)]
pub(crate) struct DailyTradeCounter {
    session_date: Option<NaiveDate>,
    count: u32,
}

impl DailyTradeCounter {
    /// Returns `true` if fewer than `cap` entries have been emitted on `session_date`.
    #[must_use]
    pub(crate) fn can_enter(&self, session_date: NaiveDate, cap: u32) -> bool {
        if self.session_date != Some(session_date) {
            return cap > 0;
        }
        self.count < cap
    }

    /// Records one entry on `session_date` (resetting count when the date changes).
    pub(crate) fn record_entry(&mut self, session_date: NaiveDate) {
        if self.session_date != Some(session_date) {
            self.session_date = Some(session_date);
            self.count = 1;
        } else {
            self.count = self.count.saturating_add(1);
        }
    }

    /// Hydrates at least one trade on the active position's CME trading date after restart.
    pub(crate) fn sync_from_open_time(&mut self, opened_at_utc: DateTime<Utc>) {
        let session_date = cme_trading_date(opened_at_utc);
        if self.session_date != Some(session_date) {
            self.session_date = Some(session_date);
            self.count = 1;
        } else if self.count == 0 {
            self.count = 1;
        }
    }
}

/// Scans backwards to compute the prior CME trading day's `(High, Low)`.
#[must_use]
pub(crate) fn prev_cme_day_high_low(
    bars: &[UtcBar],
    today: NaiveDate,
    min_bars: usize,
) -> Option<(Decimal, Decimal)> {
    let mut prev_date: Option<NaiveDate> = None;
    let mut hi = Decimal::ZERO;
    let mut lo = Decimal::MAX;
    let mut count = 0usize;

    for b in bars.iter().rev() {
        let d = b.cme_trading_date();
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

    if count >= min_bars && hi > lo {
        Some((hi, lo))
    } else {
        None
    }
}

/// Computes RTH session VWAP for `today` starting from `09:30 ET` onwards.
#[must_use]
pub(crate) fn rth_session_vwap(bars: &[UtcBar], today: NaiveDate) -> Option<Decimal> {
    let start = bars.iter().rposition(|b| {
        if b.cme_trading_date() != today {
            return true;
        }
        let Some((_, mins)) = ny_date_and_mins(b.open_time_utc) else {
            return true;
        };
        mins < RTH_OPEN_MINS
    });

    let slice = match start {
        Some(idx) => &bars[idx + 1..],
        None => bars,
    };
    if slice.is_empty() || slice.iter().any(|b| b.cme_trading_date() != today) {
        return None;
    }
    vwap(slice)
}
