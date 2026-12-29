//! UTC-internal, DST-aware IANA clock utilities.
//!
//! All internal timestamps are `DateTime<Utc>`. Broker timestamps must be converted
//! per bar using an explicit IANA timezone (never a single live tick offset).

use std::str::FromStr;

use chrono::{DateTime, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use chrono_tz::{America, Asia, Europe, Tz};

use crate::error::CoreError;
use crate::types::TradingSession;

/// Parses an IANA timezone name (e.g., `"Etc/GMT-3"`, `"Europe/London"`, `"America/New_York"`).
pub fn parse_tz(name: &str) -> Result<Tz, CoreError> {
    Tz::from_str(name).map_err(|_| CoreError::InvalidTimezone {
        tz: name.to_owned(),
    })
}

/// Converts a single broker-local naive timestamp to UTC using `server_tz`.
///
/// Explicitly rejects DST fallback ambiguities and spring-forward gaps instead of guessing.
pub fn broker_local_to_utc(
    naive: NaiveDateTime,
    server_tz: Tz,
) -> Result<DateTime<Utc>, CoreError> {
    match server_tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Ok(dt.with_timezone(&Utc)),
        LocalResult::Ambiguous(_, _) => Err(CoreError::AmbiguousLocalTime {
            timestamp: naive.to_string(),
            tz: server_tz.name().to_owned(),
        }),
        LocalResult::None => Err(CoreError::NonexistentLocalTime {
            timestamp: naive.to_string(),
            tz: server_tz.name().to_owned(),
        }),
    }
}

/// Returns the calendar date of `utc_now` inside the prop firm's reset timezone.
///
/// For FundingPips Zero, `reset_tz` is `Etc/GMT-3` (fixed UTC+3, no DST).
#[must_use]
pub fn trading_date_in_tz(utc_now: DateTime<Utc>, reset_tz: Tz) -> NaiveDate {
    utc_now.with_timezone(&reset_tz).date_naive()
}

/// Classifies `utc_now` into a DST-aware global trading session.
///
/// Precedence:
/// 1. Rollover: `16:55`–`18:05` `America/New_York` (low-liquidity daily swap rollover).
/// 2. New York: `08:00`–`17:00` `America/New_York` (covers London/NY overlap).
/// 3. London: `08:00`–`16:30` `Europe/London`.
/// 4. Tokyo: `09:00`–`18:00` `Asia/Tokyo` (fallback to `Rollover` in dead hours).
#[must_use]
pub fn trading_session_at(utc_now: DateTime<Utc>) -> TradingSession {
    let ny = utc_now.with_timezone(&America::New_York);
    let ny_mins = ny.hour() * 60 + ny.minute();
    if (16 * 60 + 55..18 * 60 + 5).contains(&ny_mins) {
        return TradingSession::Rollover;
    }
    if (8 * 60..17 * 60).contains(&ny_mins) {
        return TradingSession::NewYork;
    }

    let lon = utc_now.with_timezone(&Europe::London);
    let lon_mins = lon.hour() * 60 + lon.minute();
    if (8 * 60..16 * 60 + 30).contains(&lon_mins) {
        return TradingSession::London;
    }

    let tky = utc_now.with_timezone(&Asia::Tokyo);
    let tky_mins = tky.hour() * 60 + tky.minute();
    if (9 * 60..18 * 60).contains(&tky_mins) {
        return TradingSession::Tokyo;
    }

    TradingSession::Rollover
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    #[test]
    fn etc_gmt_minus_3_is_fixed_utc_plus_3() {
        let tz = parse_tz("Etc/GMT-3").unwrap();
        // 2026-06-15 20:59:59 UTC == 2026-06-15 23:59:59 UTC+3
        let before = Utc.with_ymd_and_hms(2026, 6, 15, 20, 59, 59).unwrap();
        // 2026-06-15 21:00:00 UTC == 2026-06-16 00:00:00 UTC+3
        let after = Utc.with_ymd_and_hms(2026, 6, 15, 21, 0, 0).unwrap();

        assert_eq!(
            trading_date_in_tz(before, tz),
            NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
        );
        assert_eq!(
            trading_date_in_tz(after, tz),
            NaiveDate::from_ymd_opt(2026, 6, 16).unwrap()
        );

        // Same rule in winter (no DST in Etc/GMT-3).
        let winter_after = Utc.with_ymd_and_hms(2026, 1, 15, 21, 0, 0).unwrap();
        assert_eq!(
            trading_date_in_tz(winter_after, tz),
            NaiveDate::from_ymd_opt(2026, 1, 16).unwrap()
        );
    }

    #[test]
    fn broker_local_to_utc_handles_eet_eest_dst_per_bar() {
        let eeu = parse_tz("Europe/Athens").unwrap(); // EET (UTC+2) / EEST (UTC+3)

        let winter = NaiveDate::from_ymd_opt(2026, 1, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap();
        let summer = NaiveDate::from_ymd_opt(2026, 7, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap();

        assert_eq!(
            broker_local_to_utc(winter, eeu).unwrap(),
            Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap()
        );
        assert_eq!(
            broker_local_to_utc(summer, eeu).unwrap(),
            Utc.with_ymd_and_hms(2026, 7, 15, 9, 0, 0).unwrap()
        );
    }

    #[test]
    fn broker_local_to_utc_rejects_dst_gap() {
        let eeu = parse_tz("Europe/Athens").unwrap();
        // Last Sunday of March 2026 (2026-03-29): clocks jump 03:00 -> 04:00
        let gap = NaiveDate::from_ymd_opt(2026, 3, 29)
            .unwrap()
            .and_hms_opt(3, 30, 0)
            .unwrap();
        assert!(matches!(
            broker_local_to_utc(gap, eeu),
            Err(CoreError::NonexistentLocalTime { .. })
        ));
    }

    #[test]
    fn session_classification_tracks_london_dst() {
        // 07:30 UTC in summer = 08:30 BST -> London open
        let summer_london = Utc.with_ymd_and_hms(2026, 7, 15, 7, 30, 0).unwrap();
        assert_eq!(trading_session_at(summer_london), TradingSession::London);

        // 07:30 UTC in winter = 07:30 GMT (London closed, Tokyo 16:30 JST open)
        let winter_tokyo = Utc.with_ymd_and_hms(2026, 1, 15, 7, 30, 0).unwrap();
        assert_eq!(trading_session_at(winter_tokyo), TradingSession::Tokyo);

        // 13:30 UTC in summer = 09:30 EDT -> NewYork open
        let summer_ny = Utc.with_ymd_and_hms(2026, 7, 15, 13, 30, 0).unwrap();
        assert_eq!(trading_session_at(summer_ny), TradingSession::NewYork);
    }
}
