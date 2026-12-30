//! Defense-in-depth safety guards for `pg-mt5-bridge`.
//!
//! Mirrors every critical invariant enforced by `ProtoGenBridge.mq5`:
//! loopback-only binding, Demo interlock, per-bar broker->UTC conversion,
//! mandatory broker-side Stop-Loss, and favorable-only SLTP ratchets.

use chrono::{DateTime, NaiveDateTime, Utc};
use chrono_tz::Tz;
use pg_core::{broker_local_to_utc, parse_tz, Direction};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::BridgeError;
use crate::protocol::{HandshakeAck, RawBrokerBar};

/// Expected account binding policy enforced on handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakePolicy {
    /// Required MT5 account login.
    pub expected_login: i64,
    /// Required MT5 broker server name.
    pub expected_server: String,
    /// When `true`, rejects any non-DEMO account unconditionally.
    pub require_demo: bool,
    /// Optional per-install secret required on handshake ack (constant-time compared).
    pub auth_token: Option<String>,
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Historical bar whose broker timestamp has been individually converted to UTC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertedUtcBar {
    /// Bar open timestamp in UTC (converted strictly per bar via `MT5_SERVER_TZ`).
    pub timestamp_utc: DateTime<Utc>,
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

/// Enforces strict local loopback host (`127.0.0.1` only).
pub fn verify_loopback_host(host: &str) -> Result<(), BridgeError> {
    if host == "127.0.0.1" {
        Ok(())
    } else {
        Err(BridgeError::NonLoopbackHost {
            host: host.to_owned(),
        })
    }
}

/// Validates a handshake acknowledgment against the operator's login/server/Demo policy.
pub fn verify_handshake_binding(
    policy: &HandshakePolicy,
    ack: &HandshakeAck,
) -> Result<(), BridgeError> {
    if policy.require_demo && !ack.is_demo {
        return Err(BridgeError::HandshakeRejected {
            reason: "demo interlock active, but terminal is not a DEMO account".to_owned(),
        });
    }
    if policy.expected_login <= 0 {
        return Err(BridgeError::HandshakeRejected {
            reason: "expected_login must be explicitly configured (> 0)".to_owned(),
        });
    }
    if ack.account_login != policy.expected_login {
        return Err(BridgeError::HandshakeRejected {
            reason: format!(
                "login mismatch: expected {}, got {}",
                policy.expected_login, ack.account_login
            ),
        });
    }
    if policy.expected_server.trim().is_empty() || ack.account_server != policy.expected_server {
        return Err(BridgeError::HandshakeRejected {
            reason: format!(
                "server mismatch: expected '{}', got '{}'",
                policy.expected_server, ack.account_server
            ),
        });
    }
    if let Some(expected_tok) = &policy.auth_token {
        if expected_tok.is_empty() || !constant_time_eq(expected_tok, &ack.auth_token) {
            return Err(BridgeError::HandshakeRejected {
                reason: "bridge authentication token missing or invalid".to_owned(),
            });
        }
    }
    Ok(())
}

/// Parses an MT5 naive broker timestamp (`YYYY-MM-DDTHH:MM:SS` or `YYYY-MM-DD HH:MM:SS`).
pub fn parse_broker_naive(raw: &str) -> Result<NaiveDateTime, BridgeError> {
    let trimmed = raw.trim();
    NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S"))
        .map_err(|err| BridgeError::InvalidBrokerTimestamp {
            raw: raw.to_owned(),
            reason: err.to_string(),
        })
}

/// Converts every raw broker bar timestamp to UTC individually using `server_tz_name`.
///
/// Never applies a single live tick offset across historical bars, avoiding DST drift.
pub fn convert_broker_bars_to_utc(
    bars: &[RawBrokerBar],
    server_tz_name: &str,
) -> Result<Vec<ConvertedUtcBar>, BridgeError> {
    let tz: Tz = parse_tz(server_tz_name)?;
    let mut out = Vec::with_capacity(bars.len());
    for bar in bars {
        let naive = parse_broker_naive(&bar.broker_time_raw)?;
        let timestamp_utc = broker_local_to_utc(naive, tz)?;
        out.push(ConvertedUtcBar {
            timestamp_utc,
            open: bar.open,
            high: bar.high,
            low: bar.low,
            close: bar.close,
            tick_volume: bar.tick_volume,
            spread_points: bar.spread_points,
        });
    }
    Ok(out)
}

/// Validates an outbound market order request before sending it to MT5.
#[allow(clippy::too_many_arguments)]
pub fn validate_entry_request(
    direction: Direction,
    volume: Decimal,
    entry_price: Decimal,
    stop_loss: Decimal,
    stops_level_points: u32,
    tick_size: Decimal,
    magic_number: u64,
    idempotency_key: &str,
) -> Result<(), BridgeError> {
    if idempotency_key.trim().is_empty() {
        return Err(BridgeError::OrderRejected {
            reason: "idempotency_key must not be empty".to_owned(),
        });
    }
    if magic_number == 0 {
        return Err(BridgeError::OrderRejected {
            reason: "magic_number 0 (manual trade) is forbidden".to_owned(),
        });
    }
    if volume <= Decimal::ZERO {
        return Err(BridgeError::OrderRejected {
            reason: "order volume must be strictly positive".to_owned(),
        });
    }
    if stop_loss <= Decimal::ZERO {
        return Err(BridgeError::OrderRejected {
            reason: "mandatory broker-side stop_loss is missing".to_owned(),
        });
    }
    if tick_size <= Decimal::ZERO {
        return Err(BridgeError::OrderRejected {
            reason: "tick_size must be strictly positive".to_owned(),
        });
    }

    let valid_side = match direction {
        Direction::Long => stop_loss < entry_price,
        Direction::Short => stop_loss > entry_price,
    };
    if !valid_side {
        return Err(BridgeError::OrderRejected {
            reason: "stop_loss is on the wrong side of entry_price".to_owned(),
        });
    }

    let dist = (entry_price - stop_loss).abs();
    let min_dist = Decimal::from(stops_level_points) * tick_size;
    if dist < min_dist {
        return Err(BridgeError::OrderRejected {
            reason: format!("stop_loss distance {dist} is below stops_level {min_dist}"),
        });
    }
    Ok(())
}

/// Ensures `TRADE_ACTION_SLTP` modifications only tighten Stop-Loss favorably (never widen risk).
pub fn validate_favorable_sltp_ratchet(
    direction: Direction,
    current_sl: Decimal,
    new_sl: Decimal,
) -> Result<(), BridgeError> {
    if new_sl <= Decimal::ZERO {
        return Err(BridgeError::OrderRejected {
            reason: "removing broker-side Stop-Loss is forbidden".to_owned(),
        });
    }
    if current_sl > Decimal::ZERO {
        let widened = match direction {
            Direction::Long => new_sl < current_sl,
            Direction::Short => new_sl > current_sl,
        };
        if widened {
            return Err(BridgeError::OrderRejected {
                reason: format!(
                    "favorable-only ratchet rejected widening SL from {current_sl} to {new_sl}"
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn rejects_non_loopback_and_non_demo_handshake() {
        assert!(verify_loopback_host("127.0.0.1").is_ok());
        assert!(verify_loopback_host("0.0.0.0").is_err());

        let policy = HandshakePolicy {
            expected_login: 123456,
            expected_server: "FundingPips-Demo".to_owned(),
            require_demo: true,
            auth_token: None,
        };
        let live_ack = HandshakeAck {
            account_login: 123456,
            account_server: "FundingPips-Demo".to_owned(),
            is_demo: false,
            currency: "USD".to_owned(),
            balance: dec!(25000.00),
            equity: dec!(25000.00),
            server_time_raw: "2026-06-15T12:00:00".to_owned(),
            auth_token: String::new(),
        };
        assert!(matches!(
            verify_handshake_binding(&policy, &live_ack),
            Err(BridgeError::HandshakeRejected { .. })
        ));
    }

    #[test]
    fn converts_winter_and_summer_bars_individually_to_utc() {
        let raw = vec![
            RawBrokerBar {
                broker_time_raw: "2026-01-15T12:00:00".to_owned(), // EET UTC+2 -> 10:00 UTC
                open: dec!(1.08000),
                high: dec!(1.08100),
                low: dec!(1.07900),
                close: dec!(1.08050),
                tick_volume: 100,
                spread_points: 4,
            },
            RawBrokerBar {
                broker_time_raw: "2026-07-15T12:00:00".to_owned(), // EEST UTC+3 -> 09:00 UTC
                open: dec!(1.09000),
                high: dec!(1.09100),
                low: dec!(1.08900),
                close: dec!(1.09050),
                tick_volume: 120,
                spread_points: 4,
            },
        ];

        let converted = convert_broker_bars_to_utc(&raw, "Europe/Athens").unwrap();
        assert_eq!(
            converted[0].timestamp_utc,
            Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap()
        );
        assert_eq!(
            converted[1].timestamp_utc,
            Utc.with_ymd_and_hms(2026, 7, 15, 9, 0, 0).unwrap()
        );
    }

    #[test]
    fn sltp_ratchet_allows_favorable_and_blocks_widening() {
        assert!(
            validate_favorable_sltp_ratchet(Direction::Long, dec!(1.0800), dec!(1.0820)).is_ok()
        );
        assert!(
            validate_favorable_sltp_ratchet(Direction::Long, dec!(1.0800), dec!(1.0790)).is_err()
        );
        assert!(
            validate_favorable_sltp_ratchet(Direction::Short, dec!(1.0900), dec!(1.0880)).is_ok()
        );
        assert!(
            validate_favorable_sltp_ratchet(Direction::Short, dec!(1.0900), dec!(1.0910)).is_err()
        );
        assert!(validate_favorable_sltp_ratchet(Direction::Long, dec!(1.0800), dec!(0)).is_err());
    }
}
