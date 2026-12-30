//! Bar storage trait, in-memory reference implementation, and deterministic
//! Parquet/DuckDB partition path convention.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use crate::bar::{Timeframe, UtcBar};
use crate::error::DataError;
use crate::validator::validate_bars;

/// Abstract multi-pair UTC bar store (implemented in-memory now; Parquet/DuckDB in Phase 2).
pub trait BarStore {
    /// Validates and appends/upserts a slice of UTC bars for a single `(symbol, timeframe)`.
    fn upsert_bars(&mut self, bars: &[UtcBar]) -> Result<usize, DataError>;

    /// Loads bars whose `open_time_utc` lies within `[start_utc, end_utc]`, sorted ascending.
    fn load_range(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        start_utc: DateTime<Utc>,
        end_utc: DateTime<Utc>,
    ) -> Vec<UtcBar>;

    /// Loads only fully closed HTF bars visible at `as_of_utc` (zero lookahead guarantee).
    fn load_closed_as_of(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        as_of_utc: DateTime<Utc>,
    ) -> Vec<UtcBar>;
}

/// Deterministic Parquet partition layout:
/// `<root>/<SYMBOL>/<TIMEFRAME>/<YYYY>/<MM>.parquet`.
#[must_use]
pub fn parquet_partition_path(
    root: &Path,
    symbol: &str,
    timeframe: Timeframe,
    year: i32,
    month: u32,
) -> PathBuf {
    root.join(symbol.to_ascii_uppercase())
        .join(timeframe.as_str())
        .join(format!("{year:04}"))
        .join(format!("{month:02}.parquet"))
}

/// Reference in-memory [`BarStore`] keyed by `(symbol, timeframe, open_time_utc)`.
#[derive(Debug, Default, Clone)]
pub struct InMemoryBarStore {
    series: BTreeMap<(String, Timeframe), BTreeMap<DateTime<Utc>, UtcBar>>,
}

impl InMemoryBarStore {
    /// Creates an empty in-memory bar store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl BarStore for InMemoryBarStore {
    fn upsert_bars(&mut self, bars: &[UtcBar]) -> Result<usize, DataError> {
        if bars.is_empty() {
            return Ok(0);
        }
        let report = validate_bars(bars);
        if !report.is_valid {
            return Err(DataError::InvalidDataset {
                symbol: bars[0].symbol.clone(),
                timeframe: bars[0].timeframe.as_str().to_owned(),
                reason: format!(
                    "{} critical integrity issue(s)",
                    report.critical_issues.len()
                ),
            });
        }

        let mut inserted = 0usize;
        for bar in bars {
            let key = (bar.symbol.to_ascii_uppercase(), bar.timeframe);
            let bucket = self.series.entry(key).or_default();
            if bucket.insert(bar.open_time_utc, bar.clone()).is_none() {
                inserted += 1;
            }
        }
        Ok(inserted)
    }

    fn load_range(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        start_utc: DateTime<Utc>,
        end_utc: DateTime<Utc>,
    ) -> Vec<UtcBar> {
        if start_utc > end_utc {
            return Vec::new();
        }
        let key = (symbol.to_ascii_uppercase(), timeframe);
        let Some(bucket) = self.series.get(&key) else {
            return Vec::new();
        };
        bucket
            .range(start_utc..=end_utc)
            .map(|(_, bar)| bar.clone())
            .collect()
    }

    fn load_closed_as_of(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        as_of_utc: DateTime<Utc>,
    ) -> Vec<UtcBar> {
        let key = (symbol.to_ascii_uppercase(), timeframe);
        let Some(bucket) = self.series.get(&key) else {
            return Vec::new();
        };
        bucket
            .values()
            .filter(|bar| bar.is_closed_at(as_of_utc))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn partition_path_is_deterministic() {
        let p = parquet_partition_path(
            Path::new("data/processed"),
            "eurusd",
            Timeframe::M15,
            2026,
            6,
        );
        assert_eq!(
            p,
            PathBuf::from("data/processed")
                .join("EURUSD")
                .join("M15")
                .join("2026")
                .join("06.parquet")
        );
    }

    #[test]
    fn closed_as_of_filters_forming_htf_bar() {
        let mut store = InMemoryBarStore::new();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let bars = vec![
            UtcBar::new(
                "EURUSD".to_owned(),
                Timeframe::H1,
                t0,
                dec!(1.080),
                dec!(1.082),
                dec!(1.079),
                dec!(1.081),
                100,
                4,
            ),
            UtcBar::new(
                "EURUSD".to_owned(),
                Timeframe::H1,
                t1,
                dec!(1.081),
                dec!(1.083),
                dec!(1.080),
                dec!(1.082),
                120,
                4,
            ),
        ];

        assert_eq!(store.upsert_bars(&bars).unwrap(), 2);
        let as_of = Utc.with_ymd_and_hms(2026, 6, 15, 9, 30, 0).unwrap();
        let closed = store.load_closed_as_of("eurusd", Timeframe::H1, as_of);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].open_time_utc, t0);
    }
}
