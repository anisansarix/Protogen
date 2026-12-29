//! Canonical UTC OHLC bar types and lookahead-safe close checks.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use pg_core::{cme_session_at, cme_trading_date, trading_session_at, CmeSession, TradingSession};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

use crate::error::DataError;

/// Supported canonical chart timeframes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Timeframe {
    /// 1-minute bar.
    M1,
    /// 5-minute bar.
    M5,
    /// 15-minute bar.
    M15,
    /// 30-minute bar.
    M30,
    /// 1-hour bar.
    H1,
    /// 4-hour bar.
    H4,
    /// Daily bar.
    D1,
}

impl Timeframe {
    /// Exact bar duration in seconds.
    #[must_use]
    pub const fn duration_seconds(self) -> i64 {
        match self {
            Self::M1 => 60,
            Self::M5 => 300,
            Self::M15 => 900,
            Self::M30 => 1_800,
            Self::H1 => 3_600,
            Self::H4 => 14_400,
            Self::D1 => 86_400,
        }
    }

    /// Canonical uppercase label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::M1 => "M1",
            Self::M5 => "M5",
            Self::M15 => "M15",
            Self::M30 => "M30",
            Self::H1 => "H1",
            Self::H4 => "H4",
            Self::D1 => "D1",
        }
    }
}

impl fmt::Display for Timeframe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Timeframe {
    type Err = DataError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_uppercase().as_str() {
            "M1" => Ok(Self::M1),
            "M5" => Ok(Self::M5),
            "M15" => Ok(Self::M15),
            "M30" => Ok(Self::M30),
            "H1" => Ok(Self::H1),
            "H4" => Ok(Self::H4),
            "D1" => Ok(Self::D1),
            _ => Err(DataError::InvalidTimeframe { tf: s.to_owned() }),
        }
    }
}

/// Canonical UTC-indexed OHLC bar using exact `Decimal` prices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtcBar {
    /// Instrument symbol (uppercase).
    pub symbol: String,
    /// Bar timeframe.
    pub timeframe: Timeframe,
    /// Bar open timestamp in UTC.
    pub open_time_utc: DateTime<Utc>,
    /// Open price.
    pub open: Decimal,
    /// High price.
    pub high: Decimal,
    /// Low price.
    pub low: Decimal,
    /// Close price.
    pub close: Decimal,
    /// Broker tick volume.
    pub tick_volume: u64,
    /// Observed spread in broker points.
    pub spread_points: i64,
    /// DST-aware trading session tag computed from `open_time_utc`.
    pub session: TradingSession,
}

impl UtcBar {
    /// Constructs a `UtcBar` and automatically derives its DST-aware [`TradingSession`].
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        symbol: String,
        timeframe: Timeframe,
        open_time_utc: DateTime<Utc>,
        open: Decimal,
        high: Decimal,
        low: Decimal,
        close: Decimal,
        tick_volume: u64,
        spread_points: i64,
    ) -> Self {
        let session = trading_session_at(open_time_utc);
        Self {
            symbol,
            timeframe,
            open_time_utc,
            open,
            high,
            low,
            close,
            tick_volume,
            spread_points,
            session,
        }
    }

    /// Returns the bar close timestamp in UTC (`open_time_utc + timeframe.duration_seconds()`).
    #[must_use]
    pub fn close_time_utc(&self) -> DateTime<Utc> {
        self.open_time_utc + Duration::seconds(self.timeframe.duration_seconds())
    }

    /// Returns `true` strictly when the bar has completely closed by `now_utc`.
    ///
    /// Use this check for HTF bar visibility to guarantee zero lookahead bias.
    #[must_use]
    pub fn is_closed_at(&self, now_utc: DateTime<Utc>) -> bool {
        now_utc >= self.close_time_utc()
    }

    /// Classifies `open_time_utc` into a DST-aware CME Globex / Lucid session in `America/New_York`.
    #[must_use]
    pub fn cme_session(&self) -> CmeSession {
        cme_session_at(self.open_time_utc)
    }

    /// Returns the CME trading date for `open_time_utc` (rolling to next day at `18:00 ET`).
    #[must_use]
    pub fn cme_trading_date(&self) -> NaiveDate {
        cme_trading_date(self.open_time_utc)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn htf_bar_close_check_prevents_lookahead() {
        let open = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let h1 = UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::H1,
            open,
            dec!(1.08500),
            dec!(1.08600),
            dec!(1.08450),
            dec!(1.08580),
            500,
            4,
        );

        let mid = Utc.with_ymd_and_hms(2026, 6, 15, 8, 45, 0).unwrap();
        let close = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        assert!(!h1.is_closed_at(mid));
        assert!(h1.is_closed_at(close));
    }

    #[test]
    fn bar_exposes_cme_session_and_trading_date() {
        // Sunday 2026-06-14 22:00 UTC == 18:00 EDT -> Globex open for Monday 2026-06-15.
        let sun_open = Utc.with_ymd_and_hms(2026, 6, 14, 22, 0, 0).unwrap();
        let bar = UtcBar::new(
            "MES".to_owned(),
            Timeframe::M5,
            sun_open,
            dec!(5500.00),
            dec!(5501.00),
            dec!(5499.75),
            dec!(5500.50),
            100,
            0,
        );
        assert_eq!(bar.cme_session(), CmeSession::Globex);
        assert_eq!(
            bar.cme_trading_date(),
            NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
        );
    }
}
