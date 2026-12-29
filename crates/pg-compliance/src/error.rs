//! Typed error definitions for `pg-compliance`.

use pg_core::CoreError;
use thiserror::Error;

/// Errors returned during compliance state updates or rule evaluation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ComplianceError {
    /// Underlying core validation, timezone, or decimal error.
    #[error(transparent)]
    Core(#[from] CoreError),

    /// Account state was initialized with an invalid equity/balance value.
    #[error("invalid equity value for account '{account_id}': {reason}")]
    InvalidEquity {
        /// Account identifier.
        account_id: String,
        /// Validation failure explanation.
        reason: String,
    },

    /// Invalid payout request amount or state transition.
    #[error("invalid payout request for account '{account_id}': {reason}")]
    InvalidPayoutRequest {
        /// Account identifier.
        account_id: String,
        /// Validation failure explanation.
        reason: String,
    },

    /// News calendar persistence error.
    #[error("news calendar error: {0}")]
    NewsCalendar(String),
}
