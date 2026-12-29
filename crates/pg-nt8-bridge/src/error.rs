//! Typed error definitions for `pg-nt8-bridge`.

use pg_core::CoreError;
use thiserror::Error;

/// Errors returned by NinjaTrader 8 bridge framing, safety guards, or reconciliation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Nt8BridgeError {
    /// Underlying core error.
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

    /// Wire frame was empty, oversized, truncated, or contained invalid JSON.
    #[error("invalid NT8 bridge JSON frame: {reason}")]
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

    /// Handshake failed SIM interlock or account-name binding.
    #[error("NT8 handshake rejected: {reason}")]
    HandshakeRejected {
        /// Specific mismatch reason.
        reason: String,
    },

    /// Order entry or SL modification failed mandatory safety checks.
    #[error("NT8 order rejected: {reason}")]
    OrderRejected {
        /// Specific safety violation.
        reason: String,
    },

    /// Bridge is not safely reconciled (e.g., before startup reconcile, after drop, or unprotected position).
    #[error("NT8 bridge is not reconciled for new entries: {reason}")]
    NotReconciled {
        /// Specific reason entries are blocked.
        reason: String,
    },

    /// Timestamp was missing timezone information or could not be parsed as RFC3339 UTC.
    #[error("invalid UTC timestamp '{raw}': {reason}")]
    InvalidTimestamp {
        /// Original timestamp string.
        raw: String,
        /// Parse error message.
        reason: String,
    },

    /// Underlying TCP transport I/O error or disconnect.
    #[error("NT8 bridge connection error: {reason}")]
    Connection {
        /// Transport failure description.
        reason: String,
    },

    /// Peer returned an error response (`ok == false`).
    #[error("NT8 remote error: {reason}")]
    RemoteError {
        /// Error message reported by the NinjaScript AddOn.
        reason: String,
    },

    /// Startup reconciliation detected invalid response data or unsafe state.
    #[error("NT8 reconciliation failed: {reason}")]
    ReconciliationFailed {
        /// Conflict explanation.
        reason: String,
    },
}
