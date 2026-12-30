//! UTC-internal, DST-aware IANA clock utilities.
//!
//! All internal timestamps are `DateTime<Utc>`. Broker timestamps must be converted
//! per bar using an explicit IANA timezone (never a single live tick offset).

use std::str::FromStr;

use chrono::{
    DateTime, Datelike, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc, Weekday,
};
use chrono_tz::{America, Asia, Europe, Tz};

use crate::error::CoreError;
use crate::prop_firm::SessionFlatWindow;
use crate::types::{CmeSession, TradingSession};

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

/// Parses a strict `HH:MM` 24-hour local clock string.
#[must_use]
pub fn parse_hhmm(raw: &str) -> Option<(u32, u32)> {
    let bytes = raw.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    let h = raw[0..2].parse::<u32>().ok()?;
    let m = raw[3..5].parse::<u32>().ok()?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

/// Classifies `utc_now` into a CME Globex / Lucid intraday session in `America/New_York`.
///
/// Precedence:
/// 1. `WeekendClosed`: Fri `17:00` – Sun `18:00 ET`
/// 2. `MaintenanceBreak`: Mon–Thu `17:00` – `18:00 ET`
/// 3. `LucidFlatWindow`: Mon–Fri `16:40` – `17:00 ET`
/// 4. `Rth`: Mon–Fri `09:30` – `16:00 ET`
/// 5. `Globex`: all remaining open hours
#[must_use]
pub fn cme_session_at(utc_now: DateTime<Utc>) -> CmeSession {
    let ny = utc_now.with_timezone(&America::New_York);
    let mins = ny.hour() * 60 + ny.minute();
    let wd = ny.weekday();

    if wd == Weekday::Sat
        || (wd == Weekday::Fri && mins >= 17 * 60)
        || (wd == Weekday::Sun && mins < 18 * 60)
    {
        return CmeSession::WeekendClosed;
    }
    if matches!(
        wd,
        Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu
    ) && (17 * 60..18 * 60).contains(&mins)
    {
        return CmeSession::MaintenanceBreak;
    }
    if matches!(
        wd,
        Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu | Weekday::Fri
    ) {
        if (16 * 60 + 40..17 * 60).contains(&mins) {
            return CmeSession::LucidFlatWindow;
        }
        if (9 * 60 + 30..16 * 60).contains(&mins) {
            return CmeSession::Rth;
        }
    }
    CmeSession::Globex
}

/// Returns the CME trading date for `utc_now` in `America/New_York`.
///
/// Timestamps at or after `18:00:00 ET` roll to the next calendar date so Sunday `18:00 ET`
/// Globex open belongs to Monday's trading day.
#[must_use]
pub fn cme_trading_date(utc_now: DateTime<Utc>) -> NaiveDate {
    let ny = utc_now.with_timezone(&America::New_York);
    let date = ny.date_naive();
    if ny.hour() >= 18 {
        date.succ_opt().unwrap_or(date)
    } else {
        date
    }
}

/// Evaluates whether `utc_now` falls inside the configured `(entry_halt, force_flat)` window.
///
/// Fails closed `(true, false)` if the timezone or any `HH:MM` field cannot be parsed.
#[must_use]
pub fn is_in_flat_window(utc_now: DateTime<Utc>, win: &SessionFlatWindow) -> (bool, bool) {
    let Ok(tz) = parse_tz(&win.timezone) else {
        return (true, false);
    };
    let (Some((hh, hm)), Some((fh, fm)), Some((ch, cm)), Some((rh, rm))) = (
        parse_hhmm(&win.entry_halt_local),
        parse_hhmm(&win.force_flat_local),
        parse_hhmm(&win.firm_cutoff_local),
        parse_hhmm(&win.reopen_local),
    ) else {
        return (true, false);
    };

    let halt_mins = hh * 60 + hm;
    let force_mins = fh * 60 + fm;
    let cutoff_mins = ch * 60 + cm;
    let reopen_mins = rh * 60 + rm;
    let close_mins = (17 * 60_u32).max(cutoff_mins).min(reopen_mins);

    let local = utc_now.with_timezone(&tz);
    let mins = local.hour() * 60 + local.minute();
    let wd = local.weekday();

    if wd == Weekday::Sat
        || (wd == Weekday::Fri && mins >= close_mins)
        || (wd == Weekday::Sun && mins < reopen_mins)
    {
        return (true, false);
    }
    if wd == Weekday::Sun {
        return (false, false);
    }
    if win.weekend_only && wd != Weekday::Fri {
        return (false, false);
    }
    if (halt_mins..force_mins).contains(&mins) {
        return (true, false);
    }
    if (force_mins..close_mins).contains(&mins) {
        return (true, true);
    }
    if (close_mins..reopen_mins).contains(&mins) {
        return (true, false);
    }
    (false, false)
}

/// Returns seconds remaining until the next `firm_cutoff_local` on a trading day (`Mon..=Fri`,
/// or strictly Friday when `win.weekend_only == true`).
///
/// Returns `Some(0)` when already between `firm_cutoff_local` and the daily session close.
/// Returns `None` if `win.timezone` or `win.firm_cutoff_local` fails to parse.
#[must_use]
pub fn seconds_until_cutoff(utc_now: DateTime<Utc>, win: &SessionFlatWindow) -> Option<i64> {
    let tz = parse_tz(&win.timezone).ok()?;
    let (ch, cm) = parse_hhmm(&win.firm_cutoff_local)?;
    let (rh, rm) = parse_hhmm(&win.reopen_local)?;

    let cutoff_mins = ch * 60 + cm;
    let reopen_mins = rh * 60 + rm;
    let close_mins = (17 * 60_u32).max(cutoff_mins).min(reopen_mins);

    let local = utc_now.with_timezone(&tz);
    let mins = local.hour() * 60 + local.minute();
    let wd = local.weekday();
    let is_cutoff_day = if win.weekend_only {
        wd == Weekday::Fri
    } else {
        matches!(
            wd,
            Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu | Weekday::Fri
        )
    };

    if is_cutoff_day && (cutoff_mins..close_mins).contains(&mins) {
        return Some(0);
    }

    let mut target_date = local.date_naive();
    if is_cutoff_day && mins >= close_mins {
        target_date = target_date.succ_opt()?;
    }
    if win.weekend_only {
        while target_date.weekday() != Weekday::Fri {
            target_date = target_date.succ_opt()?;
        }
    } else {
        while matches!(target_date.weekday(), Weekday::Sat | Weekday::Sun) {
            target_date = target_date.succ_opt()?;
        }
    }

    let naive_cutoff = target_date.and_hms_opt(ch, cm, 0)?;
    let cutoff_utc = tz
        .from_local_datetime(&naive_cutoff)
        .earliest()?
        .with_timezone(&Utc);
    let secs = (cutoff_utc - utc_now).num_seconds();
    Some(secs.max(0))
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

    fn lucid_window() -> SessionFlatWindow {
        SessionFlatWindow {
            timezone: "America/New_York".to_owned(),
            entry_halt_local: "16:30".to_owned(),
            force_flat_local: "16:40".to_owned(),
            firm_cutoff_local: "16:45".to_owned(),
            reopen_local: "18:00".to_owned(),
            reopen_weekday_start: "Sun".to_owned(),
            cutoff_weekday_end: "Fri".to_owned(),
            weekend_only: false,
        }
    }

    #[test]
    fn cme_clock_handles_spring_forward_dst_sunday_reopen() {
        // 2026-03-08 US spring-forward (EST UTC-5 -> EDT UTC-4 at 02:00 local).
        // Sunday 17:59 EDT == 21:59 UTC (closed, still Sunday date).
        let before_reopen = Utc.with_ymd_and_hms(2026, 3, 8, 21, 59, 59).unwrap();
        assert_eq!(cme_session_at(before_reopen), CmeSession::WeekendClosed);
        assert_eq!(
            cme_trading_date(before_reopen),
            NaiveDate::from_ymd_opt(2026, 3, 8).unwrap()
        );
        assert_eq!(
            is_in_flat_window(before_reopen, &lucid_window()),
            (true, false)
        );

        // Sunday 18:00 EDT == 22:00 UTC (Globex open, Monday trading date).
        let at_reopen = Utc.with_ymd_and_hms(2026, 3, 8, 22, 0, 0).unwrap();
        assert_eq!(cme_session_at(at_reopen), CmeSession::Globex);
        assert_eq!(
            cme_trading_date(at_reopen),
            NaiveDate::from_ymd_opt(2026, 3, 9).unwrap()
        );
        assert_eq!(
            is_in_flat_window(at_reopen, &lucid_window()),
            (false, false)
        );

        // Monday 16:45 EDT == 20:45 UTC -> 22h 45m after Sunday 18:00 EDT.
        assert_eq!(
            seconds_until_cutoff(at_reopen, &lucid_window()),
            Some(22 * 3600 + 45 * 60)
        );
    }

    #[test]
    fn cme_clock_handles_fall_back_dst_sunday_reopen() {
        // 2026-11-01 US fall-back (EDT UTC-4 -> EST UTC-5 at 02:00 local).
        // Sunday 17:59 EST == 22:59 UTC (closed).
        let before_reopen = Utc.with_ymd_and_hms(2026, 11, 1, 22, 59, 59).unwrap();
        assert_eq!(cme_session_at(before_reopen), CmeSession::WeekendClosed);
        assert_eq!(
            cme_trading_date(before_reopen),
            NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
        );

        // Sunday 18:00 EST == 23:00 UTC (Globex open, Monday trading date).
        let at_reopen = Utc.with_ymd_and_hms(2026, 11, 1, 23, 0, 0).unwrap();
        assert_eq!(cme_session_at(at_reopen), CmeSession::Globex);
        assert_eq!(
            cme_trading_date(at_reopen),
            NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()
        );
        assert_eq!(
            is_in_flat_window(at_reopen, &lucid_window()),
            (false, false)
        );
    }

    #[test]
    fn cme_clock_enforces_entry_halt_force_flat_cutoff_and_weekend() {
        let win = lucid_window();
        // Friday 2026-06-19 is EDT (UTC-4).
        let rth = Utc.with_ymd_and_hms(2026, 6, 19, 13, 30, 0).unwrap(); // 09:30 EDT
        assert_eq!(cme_session_at(rth), CmeSession::Rth);
        assert_eq!(is_in_flat_window(rth, &win), (false, false));

        let before_halt = Utc.with_ymd_and_hms(2026, 6, 19, 20, 29, 59).unwrap(); // 16:29:59 EDT
        assert_eq!(cme_session_at(before_halt), CmeSession::Globex);
        assert_eq!(is_in_flat_window(before_halt, &win), (false, false));

        let at_halt = Utc.with_ymd_and_hms(2026, 6, 19, 20, 30, 0).unwrap(); // 16:30 EDT
        assert_eq!(is_in_flat_window(at_halt, &win), (true, false));
        assert_eq!(seconds_until_cutoff(at_halt, &win), Some(15 * 60));

        let at_force = Utc.with_ymd_and_hms(2026, 6, 19, 20, 40, 0).unwrap(); // 16:40 EDT
        assert_eq!(cme_session_at(at_force), CmeSession::LucidFlatWindow);
        assert_eq!(is_in_flat_window(at_force, &win), (true, true));
        assert_eq!(seconds_until_cutoff(at_force, &win), Some(5 * 60));

        let at_cutoff = Utc.with_ymd_and_hms(2026, 6, 19, 20, 45, 0).unwrap(); // 16:45 EDT
        assert_eq!(cme_session_at(at_cutoff), CmeSession::LucidFlatWindow);
        assert_eq!(is_in_flat_window(at_cutoff, &win), (true, true));
        assert_eq!(seconds_until_cutoff(at_cutoff, &win), Some(0));

        let fri_close = Utc.with_ymd_and_hms(2026, 6, 19, 21, 0, 0).unwrap(); // 17:00 EDT
        assert_eq!(cme_session_at(fri_close), CmeSession::WeekendClosed);
        assert_eq!(is_in_flat_window(fri_close, &win), (true, false));

        // Monday 2026-06-22 17:30 EDT == 21:30 UTC (MaintenanceBreak)
        let maint = Utc.with_ymd_and_hms(2026, 6, 22, 21, 30, 0).unwrap();
        assert_eq!(cme_session_at(maint), CmeSession::MaintenanceBreak);
        assert_eq!(is_in_flat_window(maint, &win), (true, false));
    }

    #[test]
    fn parse_hhmm_validates_strictly() {
        assert_eq!(parse_hhmm("00:00"), Some((0, 0)));
        assert_eq!(parse_hhmm("16:45"), Some((16, 45)));
        assert_eq!(parse_hhmm("23:59"), Some((23, 59)));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("16:60"), None);
        assert_eq!(parse_hhmm("9:30"), None);
        assert_eq!(parse_hhmm("16:45:00"), None);
    }

    proptest::proptest! {
        #[test]
        fn prop_force_flat_always_implies_entry_halt_and_non_negative_cutoff(
            day_offset in 0i64..400,
            secs_in_day in 0i64..86400,
        ) {
            let base = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
            let ts = base + chrono::Duration::days(day_offset) + chrono::Duration::seconds(secs_in_day);
            let win = lucid_window();
            let (halt, force) = is_in_flat_window(ts, &win);
            if force {
                proptest::prop_assert!(halt);
            }
            let secs = seconds_until_cutoff(ts, &win).unwrap();
            proptest::prop_assert!(secs >= 0);
            // Trading date is always either local NY date or local NY date + 1 day.
            let ny_date = ts.with_timezone(&America::New_York).date_naive();
            let td = cme_trading_date(ts);
            proptest::prop_assert!(td == ny_date || td == ny_date.succ_opt().unwrap());
        }
    }
}
