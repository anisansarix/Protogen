//! Schema v1 newline-delimited JSON protocol types and strict framing codec
//! for `ninjatrader/ProtoGenNt8Bridge.cs`.

use chrono::{DateTime, Utc};
use pg_core::{CorrelationGroup, Direction};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::Nt8BridgeError;

/// Current wire protocol schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Hard maximum encoded frame size (1 MiB, excluding trailing newline).
pub const MAX_FRAME_BYTES: usize = 1_048_576;

/// Outbound command envelope sent from Rust to `ProtoGenNt8Bridge.cs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8Request {
    /// Wire schema version (must equal [`SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Correlation identifier echoed in [`Nt8Response::request_id`].
    pub request_id: String,
    /// Command payload.
    pub cmd: Nt8Command,
}

/// Validated parameters for submitting a market entry with mandatory OCO bracket Stop-Loss.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BracketEntryRequest {
    /// Unique retry-safe idempotency key.
    pub idempotency_key: String,
    /// Explicit futures contract symbol (e.g., `"MESM26"`, `"MNQZ26"`, `"MGCG26"`).
    pub symbol: String,
    /// Trade direction.
    pub direction: Direction,
    /// Integer contract quantity (must be `>= 1`).
    pub quantity: u32,
    /// Reference market price used to verify Stop-Loss/Take-Profit sides and distance.
    pub reference_price: Decimal,
    /// Mandatory broker-side OCO Stop-Loss price (`> 0`).
    pub stop_loss: Decimal,
    /// Optional OCO Take-Profit price.
    pub take_profit: Option<Decimal>,
    /// Minimum required Stop-Loss distance in ticks.
    pub min_stop_ticks: u32,
    /// Instrument tick size (`> 0`).
    pub tick_size: Decimal,
    /// Strategy ownership tag attached to NT8 entry/bracket orders (must be non-empty).
    pub signal_tag: String,
    /// OCO group identifier pairing the SL and TP child orders (must be non-empty).
    pub oco_group: String,
}

/// Validated parameters for tightening a broker-side Stop-Loss favorably.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModifySlRequest {
    /// NT8 position identifier or order group ID.
    pub position_id: String,
    /// Explicit futures contract symbol (e.g., `"MESM26"`).
    pub symbol: String,
    /// Strategy ownership tag verifying managed ownership.
    pub signal_tag: String,
    /// Position direction (used to enforce favorable-only ratchet).
    pub direction: Direction,
    /// Currently active broker-side Stop-Loss price.
    pub current_stop_loss: Decimal,
    /// Proposed tightened Stop-Loss price.
    pub new_stop_loss: Decimal,
}

/// Supported commands sent to `ProtoGenNt8Bridge.cs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Nt8Command {
    /// Verify account name and SIM interlock before any data or order traffic.
    Handshake {
        /// Expected NinjaTrader 8 account name (e.g., `"Sim101"`).
        expected_account: String,
        /// Hard interlock requiring simulated/playback execution account.
        require_sim: bool,
        /// Per-install bridge authentication secret.
        #[serde(default)]
        auth_token: String,
    },
    /// Request full open-position and recent-fill snapshot for startup/reconnect reconciliation.
    ReconcileState {
        /// Execution fill history lookback window in days.
        lookback_days: u32,
    },
    /// Fetch exact live contract specification from NinjaTrader 8.
    GetSymbolSpec {
        /// Explicit futures contract symbol (e.g., `"MESM26"`).
        symbol: String,
    },
    /// Fetch closed historical bars with UTC timestamps.
    FetchBars {
        /// Explicit futures contract symbol (e.g., `"MESM26"`).
        symbol: String,
        /// Timeframe label (`"M1"`, `"M5"`, `"M15"`, `"M30"`, `"H1"`).
        timeframe: String,
        /// Number of closed bars to request.
        count: u32,
    },
    /// Submit a market entry order paired with a mandatory OCO broker-side Stop-Loss bracket.
    SubmitEntryBracket {
        /// Unique retry-safe idempotency key.
        idempotency_key: String,
        /// Explicit futures contract symbol (e.g., `"MESM26"`).
        symbol: String,
        /// Trade direction.
        direction: Direction,
        /// Integer contract quantity (`>= 1`).
        quantity: u32,
        /// Reference market price used for SL/TP side verification.
        reference_price: Decimal,
        /// Mandatory broker-side OCO Stop-Loss price.
        stop_loss: Decimal,
        /// Optional OCO Take-Profit price.
        take_profit: Option<Decimal>,
        /// Strategy ownership tag.
        signal_tag: String,
        /// OCO group pairing the protective SL and optional TP orders.
        oco_group: String,
    },
    /// Modify the protective Stop-Loss of an existing managed position (favorable ratchet only).
    ModifySl {
        /// NT8 position identifier.
        position_id: String,
        /// Explicit futures contract symbol.
        symbol: String,
        /// Strategy ownership tag.
        signal_tag: String,
        /// Position direction.
        direction: Direction,
        /// Currently active broker-side Stop-Loss.
        current_stop_loss: Decimal,
        /// Tightened Stop-Loss price.
        new_stop_loss: Decimal,
    },
    /// Close a specific open position.
    ClosePosition {
        /// NT8 position identifier.
        position_id: String,
        /// Explicit futures contract symbol.
        symbol: String,
        /// Strategy ownership tag.
        signal_tag: String,
        /// When `true`, permits emergency compliance close regardless of signal tag.
        emergency_flatten: bool,
    },
    /// Immediately flatten all open positions and cancel all working orders on the bound account.
    FlattenAll {
        /// Audit reason recorded by the AddOn (e.g., `"soft_dll_flatten"`, `"cutoff_1640_et"`).
        reason: String,
    },
}

impl Nt8Command {
    /// Constructs a [`Nt8Command::SubmitEntryBracket`] from a [`BracketEntryRequest`].
    #[must_use]
    pub fn from_bracket_entry(req: &BracketEntryRequest) -> Self {
        Self::SubmitEntryBracket {
            idempotency_key: req.idempotency_key.clone(),
            symbol: req.symbol.clone(),
            direction: req.direction,
            quantity: req.quantity,
            reference_price: req.reference_price,
            stop_loss: req.stop_loss,
            take_profit: req.take_profit,
            signal_tag: req.signal_tag.clone(),
            oco_group: req.oco_group.clone(),
        }
    }

    /// Constructs a [`Nt8Command::ModifySl`] from a [`ModifySlRequest`].
    #[must_use]
    pub fn from_modify_sl(req: &ModifySlRequest) -> Self {
        Self::ModifySl {
            position_id: req.position_id.clone(),
            symbol: req.symbol.clone(),
            signal_tag: req.signal_tag.clone(),
            direction: req.direction,
            current_stop_loss: req.current_stop_loss,
            new_stop_loss: req.new_stop_loss,
        }
    }
}

/// Correlated response envelope sent from `ProtoGenNt8Bridge.cs` to Rust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8Response {
    /// Discriminator (`"response"`).
    pub kind: String,
    /// Wire schema version (must equal [`SCHEMA_VERSION`]).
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

/// Acknowledgment payload returned by `handshake`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8HandshakeAck {
    /// Connected NinjaTrader 8 account name.
    pub account_name: String,
    /// `true` strictly when the account is simulated/playback (never live/funded).
    pub is_sim: bool,
    /// Connection provider label (e.g., `"Simulator"`, `"Rithmic"`, `"Tradovate"`).
    pub connection_name: String,
    /// Account currency code (typically `"USD"`).
    pub currency: String,
    /// Account cash balance at handshake.
    pub balance: Decimal,
    /// Account net liquidation / equity at handshake.
    pub equity: Decimal,
    /// Protocol schema version reported by the AddOn.
    pub protocol_version: u32,
    /// Current UTC timestamp reported by the AddOn.
    pub timestamp_utc: DateTime<Utc>,
    /// Echoed per-install bridge authentication secret.
    #[serde(default)]
    pub auth_token: String,
}

/// Live futures contract specification reported by `get_symbol_spec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8SymbolSpec {
    /// Explicit contract symbol (e.g., `"MESM26"`).
    pub symbol: String,
    /// Root symbol (e.g., `"MES"`).
    pub root_symbol: String,
    /// Exchange name (e.g., `"CME"`, `"COMEX"`).
    pub exchange: String,
    /// Minimum price increment.
    pub tick_size: Decimal,
    /// USD value of one tick.
    pub tick_value_usd: Decimal,
    /// USD value of one full point.
    pub point_value_usd: Decimal,
    /// Micro-equivalent weight (`1` for micro, `10` for mini).
    pub micro_equivalent_weight: u32,
    /// Current best bid price (if subscribed).
    pub bid: Decimal,
    /// Current best ask price (if subscribed).
    pub ask: Decimal,
}

/// Closed historical futures bar carrying an explicit UTC timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8Bar {
    /// Explicit contract symbol.
    pub symbol: String,
    /// Timeframe label (`"M1"`, `"M5"`, `"M15"`, etc.).
    pub timeframe: String,
    /// Bar close timestamp in UTC.
    pub timestamp_utc: DateTime<Utc>,
    /// Open price.
    pub open: Decimal,
    /// High price.
    pub high: Decimal,
    /// Low price.
    pub low: Decimal,
    /// Close price.
    pub close: Decimal,
    /// Contract volume traded during the bar.
    pub volume: u64,
}

/// Open broker position reported during NT8 reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8Position {
    /// NT8 position identifier.
    pub position_id: String,
    /// Explicit contract symbol (e.g., `"MESM26"`).
    pub symbol: String,
    /// Position direction.
    pub direction: Direction,
    /// Integer open contract quantity.
    pub quantity: u32,
    /// Average entry price.
    pub open_price: Decimal,
    /// Active broker-side Stop-Loss (`0` indicates missing SL!).
    pub stop_loss: Decimal,
    /// Optional active broker-side Take-Profit.
    pub take_profit: Option<Decimal>,
    /// UTC timestamp when the position was opened.
    pub opened_at_utc: DateTime<Utc>,
    /// Strategy ownership tag (empty for manual positions).
    pub signal_tag: String,
    /// Correlation group used for anti-hedging checks.
    #[serde(default)]
    pub correlation_group: Option<CorrelationGroup>,
    /// Micro-equivalent count (`1 * qty` for micro, `10 * qty` for mini).
    #[serde(default)]
    pub micro_equivalent_count: u32,
    /// `true` when entered manually or outside ProtoGen control.
    pub manual: bool,
    /// Current unrealized PnL in USD.
    pub unrealized_pnl_usd: Decimal,
}

impl Nt8Position {
    /// Returns `true` when this position is manual / unmanaged by ProtoGen.
    #[must_use]
    pub fn is_manual(&self) -> bool {
        self.manual || self.signal_tag.trim().is_empty()
    }
}

/// Closed execution fill reported by `ProtoGenNt8Bridge.cs` (both events and reconciliation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8ExecutionFill {
    /// Unique broker execution/fill identifier.
    pub fill_id: String,
    /// Parent NT8 position identifier.
    pub position_id: String,
    /// Explicit contract symbol.
    pub symbol: String,
    /// Strategy ownership tag.
    pub signal_tag: String,
    /// Direction of the closed position (or execution).
    pub direction: Direction,
    /// Integer contracts filled.
    pub quantity: u32,
    /// Execution fill price.
    pub price: Decimal,
    /// UTC timestamp when the position opened (if known).
    #[serde(default)]
    pub opened_at_utc: Option<DateTime<Utc>>,
    /// UTC timestamp when the fill closed.
    pub closed_at_utc: DateTime<Utc>,
    /// Position hold duration in seconds (used for Lucid `<= 5s` microscalping guard).
    pub hold_duration_secs: u64,
    /// Realized gross PnL in USD (before commissions and fees).
    pub gross_pnl_usd: Decimal,
    /// Broker commission in USD (typically negative on cost).
    pub commission_usd: Decimal,
    /// Exchange, clearing, and NFA fees in USD (typically negative on cost).
    pub fees_usd: Decimal,
}

impl Nt8ExecutionFill {
    /// Net realized PnL in USD (`gross_pnl_usd + commission_usd + fees_usd`).
    #[must_use]
    pub fn net_pnl_usd(&self) -> Decimal {
        self.gross_pnl_usd + self.commission_usd + self.fees_usd
    }
}

/// Unsolicited event pushed by `ProtoGenNt8Bridge.cs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Nt8Event {
    /// Periodic connection & account health heartbeat.
    Heartbeat {
        /// Bound account name.
        account_name: String,
        /// Account balance in USD.
        balance: Decimal,
        /// Account net liquidation / equity in USD.
        equity: Decimal,
        /// Number of open positions on the account.
        positions_count: usize,
        /// UTC timestamp of the heartbeat.
        timestamp_utc: DateTime<Utc>,
    },
    /// Streaming top-of-book quote tick.
    Tick {
        /// Explicit contract symbol.
        symbol: String,
        /// Best bid price.
        bid: Decimal,
        /// Best ask price.
        ask: Decimal,
        /// Last trade price.
        last: Decimal,
        /// Bid/ask spread measured in ticks.
        spread_ticks: i64,
        /// UTC timestamp of the tick.
        timestamp_utc: DateTime<Utc>,
    },
    /// Newly closed bar emitted on bar rollover.
    BarClosed(Nt8Bar),
    /// Completed execution fill with hold duration and fee breakdown.
    ExecutionFill(Nt8ExecutionFill),
}

/// Envelope wrapping an unsolicited [`Nt8Event`] pushed by `ProtoGenNt8Bridge.cs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8EventEnvelope {
    /// Discriminator (`"event"`).
    pub kind: String,
    /// Wire schema version (must equal [`SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Event payload.
    pub event: Nt8Event,
}

/// Unified decoded incoming frame from `ProtoGenNt8Bridge.cs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nt8Frame {
    /// Correlated command response.
    Response(Nt8Response),
    /// Unsolicited event (`heartbeat`, `tick`, `bar_closed`, or `execution_fill`).
    Event(Nt8Event),
}

/// Decodes a single incoming frame as either a correlated response or an unsolicited event,
/// validating [`SCHEMA_VERSION`] strictly.
pub fn decode_incoming_frame(frame: &[u8]) -> Result<Nt8Frame, Nt8BridgeError> {
    let val: serde_json::Value = decode_frame(frame)?;

    let raw_version = val
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| Nt8BridgeError::InvalidFrame {
            reason: "missing or invalid schema_version".to_owned(),
        })?;
    let got_version = u32::try_from(raw_version).map_err(|_| Nt8BridgeError::SchemaMismatch {
        got: u32::MAX,
        expected: SCHEMA_VERSION,
    })?;
    if got_version != SCHEMA_VERSION {
        return Err(Nt8BridgeError::SchemaMismatch {
            got: got_version,
            expected: SCHEMA_VERSION,
        });
    }

    let kind = val
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    match kind {
        "response" => {
            let resp: Nt8Response =
                serde_json::from_value(val).map_err(|err| Nt8BridgeError::InvalidFrame {
                    reason: format!("invalid response envelope: {err}"),
                })?;
            Ok(Nt8Frame::Response(resp))
        }
        "event" => {
            let env: Nt8EventEnvelope =
                serde_json::from_value(val).map_err(|err| Nt8BridgeError::InvalidFrame {
                    reason: format!("invalid event envelope: {err}"),
                })?;
            Ok(Nt8Frame::Event(env.event))
        }
        other => Err(Nt8BridgeError::InvalidFrame {
            reason: format!("unknown incoming frame kind '{other}'"),
        }),
    }
}

/// Encodes any serializable message into a single newline-terminated UTF-8 JSON frame.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, Nt8BridgeError> {
    let mut json = serde_json::to_vec(msg).map_err(|err| Nt8BridgeError::InvalidFrame {
        reason: err.to_string(),
    })?;
    if json.len() > MAX_FRAME_BYTES {
        return Err(Nt8BridgeError::FrameTooLarge {
            len: json.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    if json.contains(&b'\n') || json.contains(&b'\r') {
        return Err(Nt8BridgeError::InvalidFrame {
            reason: "encoded JSON frame contains embedded newline".to_owned(),
        });
    }
    json.push(b'\n');
    Ok(json)
}

/// Decodes a single newline-delimited UTF-8 JSON frame into `T`.
pub fn decode_frame<T: DeserializeOwned>(frame: &[u8]) -> Result<T, Nt8BridgeError> {
    let trimmed = frame.strip_suffix(b"\n").unwrap_or(frame);
    let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);

    if trimmed.is_empty() {
        return Err(Nt8BridgeError::InvalidFrame {
            reason: "empty frame".to_owned(),
        });
    }
    if trimmed.len() > MAX_FRAME_BYTES {
        return Err(Nt8BridgeError::FrameTooLarge {
            len: trimmed.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    if trimmed.contains(&b'\n') {
        return Err(Nt8BridgeError::InvalidFrame {
            reason: "multiple lines inside single frame".to_owned(),
        });
    }

    serde_json::from_slice(trimmed).map_err(|err| Nt8BridgeError::InvalidFrame {
        reason: err.to_string(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn encodes_and_decodes_bracket_entry_preserving_exact_decimals() {
        let req = Nt8Request {
            schema_version: SCHEMA_VERSION,
            request_id: "req-1".to_owned(),
            cmd: Nt8Command::SubmitEntryBracket {
                idempotency_key: "idem-001".to_owned(),
                symbol: "MESM26".to_owned(),
                direction: Direction::Long,
                quantity: 2,
                reference_price: dec!(5850.25),
                stop_loss: dec!(5840.25),
                take_profit: Some(dec!(5870.25)),
                signal_tag: "ny_orb_trend".to_owned(),
                oco_group: "oco-001".to_owned(),
            },
        };
        let encoded = encode_frame(&req).unwrap();
        assert!(encoded.ends_with(b"\n"));
        let decoded: Nt8Request = decode_frame(&encoded).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn decodes_execution_fill_event_envelope_and_net_pnl() {
        let closed = Utc.with_ymd_and_hms(2026, 6, 15, 15, 30, 12).unwrap();
        let opened = Utc.with_ymd_and_hms(2026, 6, 15, 15, 25, 0).unwrap();
        let env = Nt8EventEnvelope {
            kind: "event".to_owned(),
            schema_version: SCHEMA_VERSION,
            event: Nt8Event::ExecutionFill(Nt8ExecutionFill {
                fill_id: "fill-42".to_owned(),
                position_id: "pos-7".to_owned(),
                symbol: "MESM26".to_owned(),
                signal_tag: "ny_orb_trend".to_owned(),
                direction: Direction::Long,
                quantity: 2,
                price: dec!(5860.50),
                opened_at_utc: Some(opened),
                closed_at_utc: closed,
                hold_duration_secs: 312,
                gross_pnl_usd: dec!(102.50),
                commission_usd: dec!(-1.00),
                fees_usd: dec!(-1.48),
            }),
        };

        let bytes = encode_frame(&env).unwrap();
        let decoded = decode_incoming_frame(&bytes).unwrap();
        assert!(matches!(
            decoded,
            Nt8Frame::Event(Nt8Event::ExecutionFill(_))
        ));
        if let Nt8Frame::Event(Nt8Event::ExecutionFill(fill)) = decoded {
            assert_eq!(fill.hold_duration_secs, 312);
            assert_eq!(fill.gross_pnl_usd, dec!(102.50));
            assert_eq!(fill.commission_usd, dec!(-1.00));
            assert_eq!(fill.fees_usd, dec!(-1.48));
            assert_eq!(fill.net_pnl_usd(), dec!(100.02));
        }
    }

    #[test]
    fn rejects_schema_mismatch_empty_multiline_and_oversized_frames() {
        let bad_schema = serde_json::json!({
            "kind": "response",
            "schema_version": 99,
            "request_id": "req-1",
            "ok": true,
            "data": null,
            "error": null
        });
        let raw = format!("{bad_schema}\n");
        assert!(matches!(
            decode_incoming_frame(raw.as_bytes()),
            Err(Nt8BridgeError::SchemaMismatch {
                got: 99,
                expected: 1
            })
        ));

        assert!(matches!(
            decode_frame::<Nt8Request>(b"\n"),
            Err(Nt8BridgeError::InvalidFrame { .. })
        ));
        assert!(matches!(
            decode_frame::<Nt8Request>(b"{}\n{}\n"),
            Err(Nt8BridgeError::InvalidFrame { .. })
        ));
        let big = vec![b'a'; MAX_FRAME_BYTES + 1];
        assert!(matches!(
            decode_frame::<Nt8Request>(&big),
            Err(Nt8BridgeError::FrameTooLarge { .. })
        ));
    }
}
