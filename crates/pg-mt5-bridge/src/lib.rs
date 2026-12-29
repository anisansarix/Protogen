//! Local loopback TCP (`127.0.0.1`) framed newline-delimited JSON IPC protocol,
//! safety guards, per-bar UTC timestamp conversion, and startup reconciliation for
//! `mql5/ProtoGenBridge.mq5` (native MQL5 sockets, zero DLLs).

pub mod client;
pub mod error;
pub mod guard;
pub mod protocol;
pub mod reconcile;
pub mod server;

pub use client::BridgeClient;
pub use error::BridgeError;
pub use guard::{
    convert_broker_bars_to_utc, parse_broker_naive, validate_entry_request,
    validate_favorable_sltp_ratchet, verify_handshake_binding, verify_loopback_host,
    ConvertedUtcBar, HandshakePolicy,
};
pub use protocol::{
    decode_frame, decode_incoming_frame, encode_frame, BridgeCommand, BridgeEvent,
    BridgeEventEnvelope, BridgeFrame, BridgeRequest, BridgeResponse, BrokerDeal, BrokerPosition,
    HandshakeAck, RawBrokerBar, MAX_FRAME_BYTES, SCHEMA_VERSION,
};
pub use reconcile::{reconcile_startup_state, ReconciliationReport, ReconciliationSnapshot};
pub use server::{TcpBridgeServer, TcpBridgeSession};

/// IPC transport protocol identifier.
pub const IPC_PROTOCOL: &str = "tcp_127_0_0_1_newline_json";
