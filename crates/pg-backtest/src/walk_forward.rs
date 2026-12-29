//! Chronological walk-forward fold splitter with mandatory purge/embargo bars.

use serde::{Deserialize, Serialize};

/// Configuration for rolling chronological walk-forward validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalkForwardConfig {
    /// Number of bars in each training window.
    pub train_bars: usize,
    /// Number of embargo/purge bars skipped between train and test (prevents leakage).
    pub purge_bars: usize,
    /// Number of untouched out-of-sample bars in each test window.
    pub test_bars: usize,
}

/// Half-open index ranges `[start, end)` for a single walk-forward fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalkForwardFold {
    /// Zero-based fold number.
    pub fold_index: usize,
    /// Training window start index (inclusive).
    pub train_start: usize,
    /// Training window end index (exclusive).
    pub train_end: usize,
    /// Out-of-sample test start index (inclusive, strictly `>= train_end + purge_bars`).
    pub test_start: usize,
    /// Out-of-sample test end index (exclusive).
    pub test_end: usize,
}

/// Builds non-overlapping OOS chronological walk-forward folds with purge gaps.
#[must_use]
pub fn build_walk_forward_folds(total_bars: usize, cfg: WalkForwardConfig) -> Vec<WalkForwardFold> {
    if cfg.train_bars == 0 || cfg.test_bars == 0 {
        return Vec::new();
    }
    let mut folds = Vec::new();
    let mut train_start = 0usize;
    let mut fold_index = 0usize;

    while let Some(train_end) = train_start.checked_add(cfg.train_bars) {
        let Some(test_start) = train_end.checked_add(cfg.purge_bars) else {
            break;
        };
        let Some(test_end) = test_start.checked_add(cfg.test_bars) else {
            break;
        };
        if test_end > total_bars {
            break;
        }
        folds.push(WalkForwardFold {
            fold_index,
            train_start,
            train_end,
            test_start,
            test_end,
        });
        let Some(next_start) = train_start.checked_add(cfg.test_bars) else {
            break;
        };
        train_start = next_start;
        fold_index += 1;
    }

    folds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_enforce_purge_gap_and_non_overlapping_oos() {
        let folds = build_walk_forward_folds(
            500,
            WalkForwardConfig {
                train_bars: 200,
                purge_bars: 20,
                test_bars: 100,
            },
        );
        assert_eq!(folds.len(), 2);
        assert_eq!(folds[0].train_end + 20, folds[0].test_start);
        assert_eq!(folds[0].test_end, folds[1].test_start);
    }
}
