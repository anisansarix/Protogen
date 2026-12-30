//! Schema v1 newline-delimited JSON protocol types and strict framing codec.

use pg_core::Direction;
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::BridgeError;

/// Current wire protocol schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Hard maximum encoded frame size (1 MiB, excluding trailing newline).
pub const MAX_FRAME_BYTES: usize = 1_048_576;

/// Outbound command envelope sent from Rust to `ProtoGenBridge.mq5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeRequest {
    /// Wire schema version (must equal [`SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Correlation identifier echoed in [`BridgeResponse::request_id`].
    pub request_id: String,
    /// Command payload.
    pub cmd: BridgeCommand,
}

/// Supported commands sent to `ProtoGenBridge.mq5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeCommand {
    /// Verify account login, server, and Demo interlock before any data/order traffic.
    Handshake {
        /// Expected MT5 account login (`0` disallowed in strict policy).
        expected_login: i64,
        /// Expected MT5 broker server name.
        expected_server: String,
        /// Hard interlock requiring `ACCOUNT_TRADE_MODE == DEMO`.
        require_demo: bool,
        /// Per-install bridge authentication secret.
        #[serde(default)]
        auth_token: String,
    },
    /// Lightweight liveness ping.
    Ping,
    /// Fetch exact live broker symbol specifications.
    GetSymbolSpec {
        /// Broker symbol name.
        symbol: String,
    },
    /// Fetch closed historical bars with raw broker-local naive timestamps.
    FetchBars {
        /// Broker symbol name.
        symbol: String,
        /// Timeframe label (`"M1"`, `"M5"`, `"M15"`, `"M30"`, `"H1"`, `"H4"`, `"D1"`).
        timeframe: String,
        /// Number of closed bars to request.
        count: u32,
    },
    /// Request full open-position and closed-deal snapshot for restart reconciliation.
    ReconcileState {
        /// Closed deal history lookback window in days.
        lookback_days: u32,
    },
    /// Submit a market order with mandatory broker-side Stop-Loss and idempotency key.
    OrderSend {
        /// Unique retry-safe idempotency key.
        idempotency_key: String,
        /// Broker symbol name.
        symbol: String,
        /// Trade direction.
        direction: Direction,
        /// Floored lot size.
        volume: Decimal,
        /// Mandatory broker-side Stop-Loss price.
        stop_loss: Decimal,
        /// Optional Take-Profit price.
        take_profit: Option<Decimal>,
        /// Deterministic scoped MT5 magic number.
        magic_number: u64,
        /// Maximum acceptable execution slippage in points.
        deviation_points: u32,
    },
    /// Modify SL/TP on an existing position (favorable-only SL ratchets enforced).
    ModifySltp {
        /// Broker position ticket.
        ticket: u64,
        /// Scoped magic number verifying ownership.
        magic_number: u64,
        /// New Stop-Loss price.
        new_stop_loss: Decimal,
        /// Optional new Take-Profit price.
        new_take_profit: Option<Decimal>,
    },
    /// Close an existing position ticket.
    ClosePosition {
        /// Broker position ticket.
        ticket: u64,
        /// Scoped magic number verifying ownership.
        magic_number: u64,
        /// When `true`, allows emergency compliance flatten regardless of magic number.
        emergency_flatten: bool,
    },
}

/// Correlated response envelope sent from `ProtoGenBridge.mq5` to Rust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeResponse {
    /// Discriminator (`"response"`).
    pub kind: String,
    /// Wire schema version.
    pub schema_version: u32,
    /// Matching request ID.
    pub request_id: String,
    /// Whether the command succeeded.
    pub ok: bool,
    /// JSON payload when `ok == true`.
    pub data: Option<serde_json::Value>,
    /// Error description when `ok == false`.
    pub error: Option<String>,
}

/// Unsolicited event pushed by `ProtoGenBridge.mq5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeEvent {
    /// Periodic connection & account health heartbeat.
    Heartbeat {
        /// Account balance.
        balance: Decimal,
        /// Account floating equity.
        equity: Decimal,
        /// Number of open broker positions.
        positions_count: usize,
        /// Raw MT5 server timestamp (`YYYY-MM-DDTHH:MM:SS`).
        server_time_raw: String,
    },
    /// Lightweight quote tick event.
    Tick {
        /// Symbol name.
        symbol: String,
        /// Bid quote.
        bid: Decimal,
        /// Ask quote.
        ask: Decimal,
        /// Spread in broker points.
        spread_points: i64,
        /// Raw MT5 server timestamp (`YYYY-MM-DDTHH:MM:SS`).
        server_time_raw: String,
    },
}

/// Acknowledgment payload returned by `handshake`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandshakeAck {
    /// Connected MT5 login.
    pub account_login: i64,
    /// Connected MT5 broker server name.
    pub account_server: String,
    /// `true` strictly when `ACCOUNT_TRADE_MODE == ACCOUNT_TRADE_MODE_DEMO`.
    pub is_demo: bool,
    /// Account currency code.
    pub currency: String,
    /// Account balance at handshake.
    pub balance: Decimal,
    /// Account equity at handshake.
    pub equity: Decimal,
    /// Raw MT5 server timestamp.
    pub server_time_raw: String,
    /// Echoed per-install bridge authentication secret.
    #[serde(default)]
    pub auth_token: String,
}

/// Raw OHLC bar carrying an unconverted broker-local naive timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawBrokerBar {
    /// Broker-local naive timestamp (`YYYY-MM-DDTHH:MM:SS`).
    pub broker_time_raw: String,
    /// Open price.
    pub open: Decimal,
    /// High price.
    pub high: Decimal,
    /// Low price.
    pub low: Decimal,
    /// Close price.
    pub close: Decimal,
    /// Tick volume.
    pub tick_volume: u64,
    /// Bar spread in points.
    pub spread_points: i64,
}

/// Open broker position reported during reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerPosition {
    /// Broker ticket ID.
    pub ticket: u64,
    /// Symbol name.
    pub symbol: String,
    /// Position direction.
    pub direction: Direction,
    /// Magic number (`0` for manual trades).
    pub magic_number: u64,
    /// Open volume in lots.
    pub volume: Decimal,
    /// Open price.
    pub open_price: Decimal,
    /// Broker-side Stop-Loss (`0` indicates missing SL!).
    pub stop_loss: Decimal,
    /// Broker-side Take-Profit.
    pub take_profit: Decimal,
    /// Floating profit/loss in account currency.
    pub profit: Decimal,
    /// Accrued swap in account currency.
    pub swap: Decimal,
}

/// Closed broker deal reported during reconciliation (includes commission & swap).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerDeal {
    /// Deal ticket ID.
    pub deal_ticket: u64,
    /// Parent position identifier.
    pub position_id: i64,
    /// Symbol name.
    pub symbol: String,
    /// Magic number.
    pub magic_number: u64,
    /// Executed volume in lots.
    pub volume: Decimal,
    /// Execution fill price.
    pub price: Decimal,
    /// Realized gross profit in account currency.
    pub profit: Decimal,
    /// Deal commission in account currency.
    pub commission: Decimal,
    /// Deal swap in account currency.
    pub swap: Decimal,
    /// Raw MT5 broker-local deal timestamp.
    pub broker_time_raw: String,
}

/// Envelope wrapping an unsolicited [`BridgeEvent`] pushed by `ProtoGenBridge.mq5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeEventEnvelope {
    /// Discriminator (`"event"`).
    pub kind: String,
    /// Wire schema version.
    pub schema_version: u32,
    /// Event payload.
    pub event: BridgeEvent,
}

/// Unified decoded incoming frame from `ProtoGenBridge.mq5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeFrame {
    /// Correlated command response.
    Response(BridgeResponse),
    /// Unsolicited event (`heartbeat` or `tick`).
    Event(BridgeEvent),
}

/// Decodes a single incoming frame as either a correlated response or an unsolicited event.
pub fn decode_incoming_frame(frame: &[u8]) -> Result<BridgeFrame, BridgeError> {
    let val: serde_json::Value = decode_frame(frame)?;
    let kind = val
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    match kind {
        "response" => {
            let resp: BridgeResponse =
                serde_json::from_value(val).map_err(|err| BridgeError::InvalidFrame {
                    reason: format!("invalid response envelope: {err}"),
                })?;
            Ok(BridgeFrame::Response(resp))
        }
        "event" => {
            let env: BridgeEventEnvelope =
                serde_json::from_value(val).map_err(|err| BridgeError::InvalidFrame {
                    reason: format!("invalid event envelope: {err}"),
                })?;
            Ok(BridgeFrame::Event(env.event))
        }
        other => Err(BridgeError::InvalidFrame {
            reason: format!("unknown incoming frame kind '{other}'"),
        }),
    }
}

/// Encodes any serializable message into a single newline-terminated UTF-8 JSON frame.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, BridgeError> {
    let mut json = serde_json::to_vec(msg).map_err(|err| BridgeError::InvalidFrame {
        reason: err.to_string(),
    })?;
    if json.len() > MAX_FRAME_BYTES {
        return Err(BridgeError::FrameTooLarge {
            len: json.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    if json.contains(&b'\n') || json.contains(&b'\r') {
        return Err(BridgeError::InvalidFrame {
            reason: "encoded JSON frame contains embedded newline".to_owned(),
        });
    }
    json.push(b'\n');
    Ok(json)
}

/// Decodes a single newline-delimited UTF-8 JSON frame into `T`.
pub fn decode_frame<T: DeserializeOwned>(frame: &[u8]) -> Result<T, BridgeError> {
    let trimmed = frame.strip_suffix(b"\n").unwrap_or(frame);
    let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);

    if trimmed.is_empty() {
        return Err(BridgeError::InvalidFrame {
            reason: "empty frame".to_owned(),
        });
    }
    if trimmed.len() > MAX_FRAME_BYTES {
        return Err(BridgeError::FrameTooLarge {
            len: trimmed.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    if trimmed.contains(&b'\n') {
        return Err(BridgeError::InvalidFrame {
            reason: "multiple lines inside single frame".to_owned(),
        });
    }

    serde_json::from_slice(trimmed).map_err(|err| BridgeError::InvalidFrame {
        reason: err.to_string(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn encodes_and_decodes_order_send_frame_preserving_exact_decimals() {
        let req = BridgeRequest {
            schema_version: SCHEMA_VERSION,
            request_id: "req-1".to_owned(),
            cmd: BridgeCommand::OrderSend {
                idempotency_key: "idem-abc".to_owned(),
                symbol: "EURUSD".to_owned(),
                direction: Direction::Long,
                volume: dec!(0.31),
                stop_loss: dec!(1.08300),
                take_profit: Some(dec!(1.08800)),
                magic_number: 123456,
                deviation_points: 20,
            },
        };
        let encoded = encode_frame(&req).unwrap();
        assert!(encoded.ends_with(b"\n"));
        let decoded: BridgeRequest = decode_frame(&encoded).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn rejects_empty_multiline_and_oversized_frames() {
        assert!(matches!(
            decode_frame::<BridgeRequest>(b"\n"),
            Err(BridgeError::InvalidFrame { .. })
        ));
        assert!(matches!(
            decode_frame::<BridgeRequest>(b"{}\n{}\n"),
            Err(BridgeError::InvalidFrame { .. })
        ));
        let big = vec![b'a'; MAX_FRAME_BYTES + 1];
        assert!(matches!(
            decode_frame::<BridgeRequest>(&big),
            Err(BridgeError::FrameTooLarge { .. })
        ));
    }
}
