//! Local JSON economic calendar loader, staleness evaluator, and atomic writer.
//!
//! Fails closed: missing, uninitialized (`updated_at_utc: null`), or corrupted
//! files return [`NewsCalendarStatus::Unavailable`]; outdated files return
//! [`NewsCalendarStatus::Stale`].

use std::fs;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::ComplianceError;
use crate::news::{NewsCalendarStatus, NewsEvent};

/// Default maximum allowed calendar age (hours) before entries fail closed as stale.
pub const DEFAULT_MAX_NEWS_AGE_HOURS: i64 = 24;

/// On-disk JSON representation of `config/news/calendar.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsCalendarFile {
    /// File schema version (currently `1`).
    pub schema_version: u32,
    /// UTC timestamp when events were last verified/refreshed (`None` = uninitialized).
    pub updated_at_utc: Option<DateTime<Utc>>,
    /// Source descriptor (e.g., `"operator_manual"`, `"forexfactory_export"`).
    #[serde(default)]
    pub source: String,
    /// Scheduled economic calendar events.
    #[serde(default)]
    pub events: Vec<NewsEvent>,
}

/// Reads and parses a [`NewsCalendarFile`] from disk.
pub fn load_news_calendar_file(path: &Path) -> Result<NewsCalendarFile, ComplianceError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        ComplianceError::NewsCalendar(format!("failed to read '{}': {err}", path.display()))
    })?;
    serde_json::from_str::<NewsCalendarFile>(&raw).map_err(|err| {
        ComplianceError::NewsCalendar(format!("failed to parse '{}': {err}", path.display()))
    })
}

/// Evaluates calendar freshness at `now_utc`, failing closed on any error.
#[must_use]
pub fn load_news_status(
    path: &Path,
    now_utc: DateTime<Utc>,
    max_age_hours: i64,
) -> NewsCalendarStatus {
    let Ok(file) = load_news_calendar_file(path) else {
        return NewsCalendarStatus::Unavailable;
    };
    let Some(updated_at) = file.updated_at_utc else {
        return NewsCalendarStatus::Unavailable;
    };
    if updated_at > now_utc + Duration::minutes(5) {
        return NewsCalendarStatus::Unavailable;
    }
    let max_age = Duration::hours(max_age_hours.max(0));
    if now_utc.signed_duration_since(updated_at) > max_age {
        return NewsCalendarStatus::Stale {
            last_updated_utc: Some(updated_at),
        };
    }
    NewsCalendarStatus::Fresh {
        events: file.events,
        updated_at_utc: updated_at,
    }
}

/// Atomically writes a [`NewsCalendarFile`] to disk via temp file + rename.
pub fn save_news_calendar(
    path: &Path,
    events: &[NewsEvent],
    updated_at_utc: DateTime<Utc>,
    source: &str,
) -> Result<(), ComplianceError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| {
                ComplianceError::NewsCalendar(format!(
                    "failed to create dir '{}': {err}",
                    parent.display()
                ))
            })?;
        }
    }
    let payload = NewsCalendarFile {
        schema_version: 1,
        updated_at_utc: Some(updated_at_utc),
        source: source.to_owned(),
        events: events.to_vec(),
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|err| ComplianceError::NewsCalendar(format!("serialize failed: {err}")))?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, json).map_err(|err| {
        ComplianceError::NewsCalendar(format!("failed to write '{}': {err}", tmp_path.display()))
    })?;
    fs::rename(&tmp_path, path).map_err(|err| {
        ComplianceError::NewsCalendar(format!("failed to rename '{}': {err}", path.display()))
    })?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use pg_core::Currency;

    use super::*;
    use crate::news::NewsImpact;

    #[test]
    fn loads_fresh_stale_and_unavailable_news_states_fail_closed() {
        let dir = std::env::temp_dir().join("protogen_news_file_test");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("calendar.json");
        let _ = fs::remove_file(&path);

        let now = Utc.with_ymd_and_hms(2026, 6, 17, 10, 0, 0).unwrap();
        assert_eq!(
            load_news_status(&path, now, 24),
            NewsCalendarStatus::Unavailable
        );

        let ev = NewsEvent {
            id: "us_cpi".to_owned(),
            title: "US CPI".to_owned(),
            currency: Currency::USD,
            impact: NewsImpact::High,
            event_time_utc: now + Duration::hours(2),
        };
        save_news_calendar(&path, &[ev], now - Duration::hours(2), "operator_manual").unwrap();
        assert!(matches!(
            load_news_status(&path, now, 24),
            NewsCalendarStatus::Fresh { events, .. } if events.len() == 1
        ));

        assert!(matches!(
            load_news_status(&path, now + Duration::hours(30), 24),
            NewsCalendarStatus::Stale { .. }
        ));

        fs::write(&path, "{broken json").unwrap();
        assert_eq!(
            load_news_status(&path, now, 24),
            NewsCalendarStatus::Unavailable
        );

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninitialized_repo_calendar_fails_closed_as_unavailable() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/news/calendar.json");
        let now = Utc.with_ymd_and_hms(2026, 12, 30, 0, 0, 0).unwrap();
        assert_eq!(
            load_news_status(&path, now, 24),
            NewsCalendarStatus::Unavailable
        );
    }
}
