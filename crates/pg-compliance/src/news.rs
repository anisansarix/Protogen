//! Currency-aware high-impact news blackout gate.
//!
//! Blocks ONLY pairs exposed to the affected currency (e.g., `GBP` news blocks
//! `GBPUSD`/`EURGBP`/`GBPJPY`, not `AUDUSD`) and fails closed when calendar
//! freshness is stale or unavailable.

use chrono::{DateTime, Duration, Utc};
use pg_core::Currency;
use serde::{Deserialize, Serialize};

/// Severity classification of an economic calendar event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsImpact {
    /// Low impact (informational).
    Low,
    /// Medium impact.
    Medium,
    /// High impact (restricted by prop-firm rules).
    High,
}

/// Economic calendar event tagged with its affected ISO currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsEvent {
    /// Event identifier.
    pub id: String,
    /// Human-readable event title (e.g., `"US Non-Farm Payrolls"`).
    pub title: String,
    /// Currency directly affected by this event.
    pub currency: Currency,
    /// Event impact level.
    pub impact: NewsImpact,
    /// Scheduled release timestamp in UTC.
    pub event_time_utc: DateTime<Utc>,
}

/// Calendar freshness wrapper ensuring unknown/stale calendars fail closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NewsCalendarStatus {
    /// Calendar is fresh and safe to query.
    Fresh {
        /// Loaded calendar events.
        events: Vec<NewsEvent>,
        /// Last successful refresh timestamp in UTC.
        updated_at_utc: DateTime<Utc>,
    },
    /// Calendar is stale beyond operator threshold (blocks new entries).
    Stale {
        /// Last known refresh timestamp, if any.
        last_updated_utc: Option<DateTime<Utc>>,
    },
    /// Calendar could not be loaded (blocks new entries).
    Unavailable,
}

/// Decision returned by [`check_news_blackout`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "gate", rename_all = "snake_case")]
pub enum NewsGate {
    /// No high-impact event restricts either currency leg in the window.
    Clear,
    /// Entry blocked by a high-impact event affecting base or quote currency.
    BlockedEvent {
        /// Title of the blocking event.
        title: String,
        /// Currency leg affected.
        currency: Currency,
        /// Scheduled event timestamp in UTC.
        event_time_utc: DateTime<Utc>,
    },
    /// Fail-closed block because calendar data is stale or missing.
    BlockedUnknownCalendar,
}

/// Checks whether trading a `(base, quote)` instrument at `now_utc` is restricted
/// by a high-impact news event within `+-buffer_minutes`.
#[must_use]
pub fn check_news_blackout(
    base: Currency,
    quote: Currency,
    now_utc: DateTime<Utc>,
    buffer_minutes: i64,
    calendar: &NewsCalendarStatus,
) -> NewsGate {
    let events = match calendar {
        NewsCalendarStatus::Fresh { events, .. } => events,
        NewsCalendarStatus::Stale { .. } | NewsCalendarStatus::Unavailable => {
            return NewsGate::BlockedUnknownCalendar;
        }
    };

    let buffer = Duration::minutes(buffer_minutes.max(0));

    for event in events {
        if event.impact != NewsImpact::High {
            continue;
        }
        if event.currency != base && event.currency != quote {
            continue;
        }
        let start = event.event_time_utc - buffer;
        let end = event.event_time_utc + buffer;
        if now_utc >= start && now_utc <= end {
            return NewsGate::BlockedEvent {
                title: event.title.clone(),
                currency: event.currency,
                event_time_utc: event.event_time_utc,
            };
        }
    }

    NewsGate::Clear
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn gbp_cpi_calendar() -> NewsCalendarStatus {
        let t = Utc.with_ymd_and_hms(2026, 6, 17, 6, 0, 0).unwrap();
        NewsCalendarStatus::Fresh {
            events: vec![NewsEvent {
                id: "gbp_cpi".to_owned(),
                title: "UK CPI y/y".to_owned(),
                currency: Currency::GBP,
                impact: NewsImpact::High,
                event_time_utc: t,
            }],
            updated_at_utc: t - Duration::hours(1),
        }
    }

    #[test]
    fn gbp_news_blocks_only_gbp_pairs() {
        let cal = gbp_cpi_calendar();
        let now = Utc.with_ymd_and_hms(2026, 6, 17, 5, 55, 0).unwrap();

        assert!(matches!(
            check_news_blackout(Currency::GBP, Currency::USD, now, 10, &cal),
            NewsGate::BlockedEvent {
                currency: Currency::GBP,
                ..
            }
        ));
        assert!(matches!(
            check_news_blackout(Currency::EUR, Currency::GBP, now, 10, &cal),
            NewsGate::BlockedEvent {
                currency: Currency::GBP,
                ..
            }
        ));
        assert_eq!(
            check_news_blackout(Currency::AUD, Currency::USD, now, 10, &cal),
            NewsGate::Clear
        );
    }

    #[test]
    fn stale_or_unavailable_calendar_fails_closed() {
        let now = Utc.with_ymd_and_hms(2026, 6, 17, 5, 55, 0).unwrap();
        assert_eq!(
            check_news_blackout(
                Currency::EUR,
                Currency::USD,
                now,
                10,
                &NewsCalendarStatus::Stale {
                    last_updated_utc: None
                }
            ),
            NewsGate::BlockedUnknownCalendar
        );
        assert_eq!(
            check_news_blackout(
                Currency::EUR,
                Currency::USD,
                now,
                10,
                &NewsCalendarStatus::Unavailable
            ),
            NewsGate::BlockedUnknownCalendar
        );
    }
}
