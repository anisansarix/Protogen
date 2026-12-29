//! Local loopback TCP (`127.0.0.1`) framed newline-delimited JSON IPC protocol,
//! SIM interlock, safety guards, and startup reconciliation for
//! `ninjatrader/ProtoGenNt8Bridge.cs` (native NinjaScript AddOn, zero DLLs).

pub mod client;
pub mod error;
pub mod guard;
pub mod protocol;
pub mod reconcile;

pub use client::Nt8BridgeClient;
pub use error::Nt8BridgeError;
pub use guard::{
    parse_utc_timestamp, validate_bracket_entry, validate_contract_symbol,
    validate_favorable_sl_ratchet, verify_handshake_binding, verify_loopback_host, HandshakePolicy,
    Nt8HandshakePolicy,
};
pub use protocol::{
    decode_frame, decode_incoming_frame, encode_frame, BracketEntryRequest, ModifySlRequest,
    Nt8Bar, Nt8Command, Nt8Event, Nt8EventEnvelope, Nt8ExecutionFill, Nt8Frame, Nt8HandshakeAck,
    Nt8Position, Nt8Request, Nt8Response, Nt8SymbolSpec, MAX_FRAME_BYTES, SCHEMA_VERSION,
};
pub use reconcile::{reconcile_startup_state, Nt8ReconciliationReport, Nt8ReconciliationSnapshot};

/// IPC transport protocol identifier.
pub const IPC_PROTOCOL: &str = "tcp_127_0_0_1_newline_json";
