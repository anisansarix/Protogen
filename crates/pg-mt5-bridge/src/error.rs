//! Typed error definitions for `pg-mt5-bridge`.

use pg_core::CoreError;
use thiserror::Error;

/// Errors returned by MT5 bridge framing, safety checks, timestamp conversion, or reconciliation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BridgeError {
    /// Underlying core error (e.g., invalid timezone or DST gap/ambiguity).
    #[error(transparent)]
    Core(#[from] CoreError),

    /// Rejected non-loopback IPC host binding.
    #[error("IPC host must be loopback 127.0.0.1, got '{host}'")]
    NonLoopbackHost {
        /// Rejected host string.
        host: String,
    },

    /// Wire frame exceeded [`crate::protocol::MAX_FRAME_BYTES`].
    #[error("frame size {len} exceeds maximum {max} bytes")]
    FrameTooLarge {
        /// Observed byte length.
        len: usize,
        /// Hard limit.
        max: usize,
    },

    /// Wire frame was empty or contained invalid JSON.
    #[error("invalid bridge JSON frame: {reason}")]
    InvalidFrame {
        /// Parse or framing error description.
        reason: String,
    },

    /// Protocol schema version mismatch.
    #[error("unsupported schema_version {got}, expected {expected}")]
    SchemaMismatch {
        /// Received schema version.
        got: u32,
        /// Expected schema version.
        expected: u32,
    },

    /// Handshake failed demo interlock or account login/server binding.
    #[error("handshake rejected: {reason}")]
    HandshakeRejected {
        /// Specific mismatch reason.
        reason: String,
    },

    /// Order entry request failed mandatory safety checks.
    #[error("order entry rejected: {reason}")]
    OrderRejected {
        /// Specific safety violation.
        reason: String,
    },

    /// Broker-local timestamp string could not be parsed cleanly.
    #[error("invalid broker timestamp '{raw}': {reason}")]
    InvalidBrokerTimestamp {
        /// Original timestamp string.
        raw: String,
        /// Parse error message.
        reason: String,
    },

    /// Startup reconciliation detected an unresolvable conflict.
    #[error("reconciliation failed: {reason}")]
    ReconciliationFailed {
        /// Conflict explanation.
        reason: String,
    },
}
