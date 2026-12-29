//! Typed error definitions for `pg-data`.

use thiserror::Error;

/// Errors returned by bar storage or validation operations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DataError {
    /// Timeframe string was not recognized.
    #[error("unsupported timeframe '{tf}'")]
    InvalidTimeframe {
        /// Rejected timeframe label.
        tf: String,
    },

    /// Bar batch failed mandatory structural validation.
    #[error("invalid bar dataset for {symbol} {timeframe}: {reason}")]
    InvalidDataset {
        /// Instrument symbol.
        symbol: String,
        /// Timeframe label.
        timeframe: String,
        /// Failure summary.
        reason: String,
    },
}
