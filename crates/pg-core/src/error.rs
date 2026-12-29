//! Typed error definitions for `pg-core`.

use thiserror::Error;

/// Errors returned by core validation, decimal math, timezone conversion, and config loading.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// Decimal arithmetic overflowed or underflowed.
    #[error("decimal overflow during {op}")]
    DecimalOverflow {
        /// Operation name for diagnostics.
        op: &'static str,
    },

    /// Division by zero was attempted.
    #[error("division by zero during {op}")]
    DivisionByZero {
        /// Operation name for diagnostics.
        op: &'static str,
    },

    /// A step or divisor argument must be strictly positive.
    #[error("{name} must be strictly positive, got {value}")]
    NonPositiveValue {
        /// Parameter name.
        name: &'static str,
        /// String representation of the rejected value.
        value: String,
    },

    /// Invalid IANA timezone string.
    #[error("invalid IANA timezone '{tz}'")]
    InvalidTimezone {
        /// Rejected timezone identifier.
        tz: String,
    },

    /// A local broker timestamp fell inside a DST fallback overlap.
    #[error("ambiguous local timestamp {timestamp} in timezone '{tz}'")]
    AmbiguousLocalTime {
        /// Rejected naive timestamp string.
        timestamp: String,
        /// Timezone identifier.
        tz: String,
    },

    /// A local broker timestamp fell inside a DST spring-forward gap.
    #[error("nonexistent local timestamp {timestamp} in timezone '{tz}'")]
    NonexistentLocalTime {
        /// Rejected naive timestamp string.
        timestamp: String,
        /// Timezone identifier.
        tz: String,
    },

    /// Configuration validation failed.
    #[error("invalid configuration for {context}: {reason}")]
    InvalidConfig {
        /// Config entity name or identifier.
        context: String,
        /// Specific invariant that failed.
        reason: String,
    },

    /// TOML file could not be read or parsed.
    #[error("failed to parse TOML config '{path}': {reason}")]
    ConfigParse {
        /// Source file path or label.
        path: String,
        /// Parse or IO error description.
        reason: String,
    },
}
