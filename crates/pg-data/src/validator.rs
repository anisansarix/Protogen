//! Structural and temporal data-quality validator for multi-pair UTC bar datasets.

use chrono::{DateTime, Datelike, Utc, Weekday};
use pg_core::cme_session_at;
use pg_core::CmeSession;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bar::UtcBar;

/// Specific integrity anomaly found while validating a bar sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "issue", rename_all = "snake_case")]
pub enum DataIssue {
    /// Timestamp order moved backward relative to the previous bar.
    OutOfOrder {
        /// Bar index in slice.
        index: usize,
        /// Timestamp of the previous bar.
        prev_utc: DateTime<Utc>,
        /// Timestamp of the offending bar.
        curr_utc: DateTime<Utc>,
    },
    /// Duplicate open timestamp found.
    DuplicateTimestamp {
        /// Bar index in slice.
        index: usize,
        /// Duplicated UTC timestamp.
        timestamp_utc: DateTime<Utc>,
    },
    /// OHLC prices violate `low <= min(open, close) <= max(open, close) <= high` or `<= 0`.
    InvalidOhlc {
        /// Bar index in slice.
        index: usize,
        /// UTC timestamp of the offending bar.
        timestamp_utc: DateTime<Utc>,
    },
    /// Negative spread reported.
    NegativeSpread {
        /// Bar index in slice.
        index: usize,
        /// Negative spread value.
        spread_points: i64,
    },
    /// Unexpected intraday gap outside FX weekend market closure.
    UnexpectedGap {
        /// Bar index after the gap.
        index: usize,
        /// Gap start timestamp (UTC).
        from_utc: DateTime<Utc>,
        /// Gap end timestamp (UTC).
        to_utc: DateTime<Utc>,
        /// Elapsed gap duration in seconds.
        gap_seconds: i64,
    },
}

/// Summary report produced by [`validate_bars`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataQualityReport {
    /// Total bars inspected.
    pub total_bars: usize,
    /// Structural integrity errors (must be empty before backtesting or live trading).
    pub critical_issues: Vec<DataIssue>,
    /// Non-weekend gaps flagged for operator inspection.
    pub gap_warnings: Vec<DataIssue>,
    /// `true` strictly when `critical_issues` is empty and `total_bars > 0`.
    pub is_valid: bool,
}

/// Validates ordering, uniqueness, OHLC geometry, positive prices, spreads,
/// and non-weekend gaps across a slice of UTC bars.
#[must_use]
pub fn validate_bars(bars: &[UtcBar]) -> DataQualityReport {
    validate_bars_with_gap_filter(bars, is_fx_weekend_gap)
}

/// Validates CME futures UTC bars, treating daily `17:00..18:00 ET` maintenance breaks
/// and Friday-to-Sunday CME weekend closures as expected market closures.
#[must_use]
pub fn validate_futures_bars(bars: &[UtcBar]) -> DataQualityReport {
    validate_bars_with_gap_filter(bars, is_cme_expected_gap)
}

fn validate_bars_with_gap_filter(
    bars: &[UtcBar],
    expected_gap: fn(DateTime<Utc>, DateTime<Utc>) -> bool,
) -> DataQualityReport {
    let mut critical_issues = Vec::new();
    let mut gap_warnings = Vec::new();

    for (i, bar) in bars.iter().enumerate() {
        let min_body = bar.open.min(bar.close);
        let max_body = bar.open.max(bar.close);
        let valid_ohlc = bar.open > Decimal::ZERO
            && bar.high > Decimal::ZERO
            && bar.low > Decimal::ZERO
            && bar.close > Decimal::ZERO
            && bar.low <= min_body
            && bar.high >= max_body
            && bar.low <= bar.high;
        if !valid_ohlc {
            critical_issues.push(DataIssue::InvalidOhlc {
                index: i,
                timestamp_utc: bar.open_time_utc,
            });
        }
        if bar.spread_points < 0 {
            critical_issues.push(DataIssue::NegativeSpread {
                index: i,
                spread_points: bar.spread_points,
            });
        }

        if i > 0 {
            let prev = &bars[i - 1];
            if bar.open_time_utc < prev.open_time_utc {
                critical_issues.push(DataIssue::OutOfOrder {
                    index: i,
                    prev_utc: prev.open_time_utc,
                    curr_utc: bar.open_time_utc,
                });
            } else if bar.open_time_utc == prev.open_time_utc {
                critical_issues.push(DataIssue::DuplicateTimestamp {
                    index: i,
                    timestamp_utc: bar.open_time_utc,
                });
            } else {
                let expected = bar.timeframe.duration_seconds();
                let gap = (bar.open_time_utc - prev.open_time_utc).num_seconds();
                if gap > expected && !expected_gap(prev.open_time_utc, bar.open_time_utc) {
                    gap_warnings.push(DataIssue::UnexpectedGap {
                        index: i,
                        from_utc: prev.open_time_utc,
                        to_utc: bar.open_time_utc,
                        gap_seconds: gap,
                    });
                }
            }
        }
    }

    let is_valid = !bars.is_empty() && critical_issues.is_empty();
    DataQualityReport {
        total_bars: bars.len(),
        critical_issues,
        gap_warnings,
        is_valid,
    }
}

/// Returns `true` for standard Friday-to-Sunday FX market closure gaps.
fn is_fx_weekend_gap(from_utc: DateTime<Utc>, to_utc: DateTime<Utc>) -> bool {
    let gap_hours = (to_utc - from_utc).num_hours();
    (24..=60).contains(&gap_hours)
        && matches!(from_utc.weekday(), Weekday::Fri)
        && matches!(to_utc.weekday(), Weekday::Sun | Weekday::Mon)
}

/// Returns `true` for CME daily maintenance breaks (`17:00..18:00 ET`) and weekend closures.
fn is_cme_expected_gap(from_utc: DateTime<Utc>, to_utc: DateTime<Utc>) -> bool {
    let gap_secs = (to_utc - from_utc).num_seconds();
    if is_fx_weekend_gap(from_utc, to_utc) {
        return true;
    }
    // Daily CME maintenance break (17:00..18:00 ET, ~60-75 min when accounting for Lucid 16:45 flat).
    if (3_600..=5_400).contains(&gap_secs) {
        let mid = from_utc + chrono::Duration::seconds(gap_secs / 2);
        return matches!(cme_session_at(mid), CmeSession::MaintenanceBreak);
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;
    use crate::bar::Timeframe;

    fn mk_bar(ts: DateTime<Utc>, o: Decimal, h: Decimal, l: Decimal, c: Decimal) -> UtcBar {
        UtcBar::new("EURUSD".to_owned(), Timeframe::H1, ts, o, h, l, c, 100, 4)
    }

    #[test]
    fn accepts_clean_series_and_ignores_fx_weekend_gap() {
        let fri = Utc.with_ymd_and_hms(2026, 6, 12, 20, 0, 0).unwrap();
        let sun = Utc.with_ymd_and_hms(2026, 6, 14, 21, 0, 0).unwrap();
        let bars = vec![
            mk_bar(fri, dec!(1.080), dec!(1.082), dec!(1.079), dec!(1.081)),
            mk_bar(sun, dec!(1.081), dec!(1.083), dec!(1.080), dec!(1.082)),
        ];
        let report = validate_bars(&bars);
        assert!(report.is_valid);
        assert!(report.critical_issues.is_empty());
        assert!(report.gap_warnings.is_empty());
    }

    #[test]
    fn flags_duplicate_out_of_order_and_bad_ohlc() {
        let t1 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let t2 = Utc.with_ymd_and_hms(2026, 6, 15, 7, 0, 0).unwrap();
        let bars = vec![
            mk_bar(t1, dec!(1.080), dec!(1.079), dec!(1.078), dec!(1.081)), // bad high
            mk_bar(t1, dec!(1.080), dec!(1.082), dec!(1.079), dec!(1.081)), // duplicate
            mk_bar(t2, dec!(1.080), dec!(1.082), dec!(1.079), dec!(1.081)), // out of order
        ];
        let report = validate_bars(&bars);
        assert!(!report.is_valid);
        assert_eq!(report.critical_issues.len(), 3);
    }

    #[test]
    fn futures_validator_ignores_cme_daily_maintenance_break() {
        // Mon 2026-06-15 16:59 EDT (20:59 UTC) -> 18:00 EDT (22:00 UTC)
        let before = Utc.with_ymd_and_hms(2026, 6, 15, 20, 59, 0).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 6, 15, 22, 0, 0).unwrap();
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M1,
                before,
                dec!(5500.00),
                dec!(5500.50),
                dec!(5499.75),
                dec!(5500.25),
                50,
                0,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M1,
                after,
                dec!(5500.25),
                dec!(5500.75),
                dec!(5500.00),
                dec!(5500.50),
                40,
                0,
            ),
        ];
        let report = validate_futures_bars(&bars);
        assert!(report.is_valid);
        assert!(report.gap_warnings.is_empty());
    }
}
