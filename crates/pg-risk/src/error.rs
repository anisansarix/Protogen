//! Typed error definitions for `pg-risk`.

use pg_core::CoreError;
use thiserror::Error;

/// Errors returned during lot sizing, currency-exposure decomposition, or risk checks.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RiskError {
    /// Underlying core validation or decimal error.
    #[error(transparent)]
    Core(#[from] CoreError),

    /// Stop-loss is missing or placed on the wrong side of entry price.
    #[error("invalid stop-loss {stop_loss} for {direction} entry {entry_price}")]
    InvalidStopLoss {
        /// Trade direction label.
        direction: &'static str,
        /// Entry price.
        entry_price: String,
        /// Rejected stop-loss price.
        stop_loss: String,
    },

    /// Stop-loss distance violates broker `stops_level`.
    #[error("stop-loss distance {distance} is below broker minimum {min_distance}")]
    StopTooClose {
        /// Proposed SL distance in price units.
        distance: String,
        /// Minimum broker distance (`stops_level_points * tick_size`).
        min_distance: String,
    },

    /// Equity or risk percentage input was invalid.
    #[error("invalid risk input '{field}': {reason}")]
    InvalidInput {
        /// Input field name.
        field: &'static str,
        /// Explanation.
        reason: String,
    },
}
