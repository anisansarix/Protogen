//! Exact `Decimal` session-aware spread distribution tracker.

use std::collections::BTreeMap;

use pg_core::TradingSession;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Summary spread statistics (in broker points) for a `(symbol, session)` bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpreadStats {
    /// Sample count.
    pub count: usize,
    /// Minimum observed spread (points).
    pub min_points: i64,
    /// Median (p50) observed spread (points).
    pub p50_points: i64,
    /// 95th percentile observed spread (points).
    pub p95_points: i64,
    /// Maximum observed spread (points).
    pub max_points: i64,
    /// Arithmetic mean spread (exact `Decimal` points).
    pub mean_points: Decimal,
}

/// Tracks observed bid/ask spreads per `(symbol, session)` to calibrate both
/// realistic backtest cost models and live wide-spread guards.
#[derive(Debug, Default, Clone)]
pub struct SpreadTracker {
    samples: BTreeMap<(String, TradingSession), Vec<i64>>,
}

impl SpreadTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a single observed non-negative spread value in broker points.
    pub fn record(&mut self, symbol: &str, session: TradingSession, spread_points: i64) {
        if spread_points < 0 {
            return;
        }
        let key = (symbol.to_ascii_uppercase(), session);
        self.samples.entry(key).or_default().push(spread_points);
    }

    /// Computes exact quantile & mean statistics for `(symbol, session)`.
    #[must_use]
    pub fn stats(&self, symbol: &str, session: TradingSession) -> Option<SpreadStats> {
        let key = (symbol.to_ascii_uppercase(), session);
        let values = self.samples.get(&key)?;
        if values.is_empty() {
            return None;
        }

        let mut sorted = values.clone();
        sorted.sort_unstable();
        let n = sorted.len();
        let min_points = sorted[0];
        let max_points = sorted[n - 1];
        let p50_points = sorted[(n - 1) / 2];
        let p95_idx = ((n - 1).saturating_mul(95)) / 100;
        let p95_points = sorted[p95_idx];

        let sum: i128 = sorted.iter().map(|&v| i128::from(v)).sum();
        let mean_points = Decimal::from(sum)
            .checked_div(Decimal::from(n))
            .unwrap_or(Decimal::ZERO);

        Some(SpreadStats {
            count: n,
            min_points,
            p50_points,
            p95_points,
            max_points,
            mean_points,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn computes_session_spread_quantiles_and_mean() {
        let mut tracker = SpreadTracker::new();
        for sp in [2, 3, 4, 4, 5, 6, 8, 12, 15, 20] {
            tracker.record("eurusd", TradingSession::London, sp);
        }
        let s = tracker.stats("EURUSD", TradingSession::London).unwrap();
        assert_eq!(s.count, 10);
        assert_eq!(s.min_points, 2);
        assert_eq!(s.max_points, 20);
        assert_eq!(s.p50_points, 5);
        assert_eq!(s.mean_points, dec!(7.9));
        assert!(tracker.stats("EURUSD", TradingSession::Rollover).is_none());
    }
}
