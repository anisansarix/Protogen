//! Defense-in-depth safety guards for `pg-nt8-bridge`.
//!
//! Mirrors every critical invariant enforced by `ninjatrader/ProtoGenNt8Bridge.cs`:
//! loopback-only binding, SIM interlock (`require_sim = true` default), explicit
//! futures contract symbol validation, strict UTC timestamps, mandatory OCO
//! broker-side Stop-Loss, and favorable-only Stop-Loss ratchets.

use chrono::{DateTime, Utc};
use pg_core::Direction;
use rust_decimal::Decimal;

use crate::error::Nt8BridgeError;
use crate::protocol::{BracketEntryRequest, Nt8HandshakeAck};

/// CME/COMEX futures delivery month codes (Jan..Dec).
const CME_MONTH_CODES: [char; 12] = ['F', 'G', 'H', 'J', 'K', 'M', 'N', 'Q', 'U', 'V', 'X', 'Z'];

/// Expected account binding policy enforced on handshake.
///
/// Defaults to [`Self::require_sim`] `= true` so live or funded routing is
/// blocked unless explicitly unlocked by a human operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakePolicy {
    /// Required NinjaTrader 8 account name (e.g., `"Sim101"`).
    pub expected_account: String,
    /// When `true` (default), rejects any non-SIM account unconditionally.
    pub require_sim: bool,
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

impl Default for HandshakePolicy {
    fn default() -> Self {
        Self {
            expected_account: String::new(),
            require_sim: true,
            auth_token: None,
        }
    }
}

impl HandshakePolicy {
    /// Constructs a strict SIM-only handshake policy bound to `expected_account`.
    #[must_use]
    pub fn sim_only(expected_account: impl Into<String>) -> Self {
        Self {
            expected_account: expected_account.into(),
            require_sim: true,
            auth_token: None,
        }
    }

    /// Attaches a per-install secret required during the NT8 handshake.
    #[must_use]
    pub fn with_auth_token(mut self, token: impl Into<String>) -> Self {
        self.auth_token = Some(token.into());
        self
    }
}

/// Alias matching the plan naming convention (`Nt8HandshakePolicy`).
pub type Nt8HandshakePolicy = HandshakePolicy;

/// Enforces strict local loopback host (`127.0.0.1` only).
pub fn verify_loopback_host(host: &str) -> Result<(), Nt8BridgeError> {
    if host == "127.0.0.1" {
        Ok(())
    } else {
        Err(Nt8BridgeError::NonLoopbackHost {
            host: host.to_owned(),
        })
    }
}

/// Validates that `symbol` is an explicit CME/COMEX futures contract ticker
/// (e.g., `"MESM26"`, `"MNQZ26"`, `"MGCG26"`, `"6EH26"`).
///
/// Rejects bare roots (`"MES"`), continuous aliases (`"MES.v.0"`), whitespace,
/// lowercase tickers, or invalid month codes.
pub fn validate_contract_symbol(symbol: &str) -> Result<(), Nt8BridgeError> {
    let invalid = |reason: &str| Nt8BridgeError::OrderRejected {
        reason: format!("invalid contract symbol '{symbol}': {reason}"),
    };

    if symbol.is_empty() || !symbol.is_ascii() {
        return Err(invalid("must be non-empty ASCII"));
    }
    let chars: Vec<char> = symbol.chars().collect();
    // Minimum: 1-char root + 1-char month code + 2-digit year = 4 chars.
    if chars.len() < 4 || chars.len() > 7 {
        return Err(invalid(
            "expected explicit contract format like 'MESM26' (4-7 chars)",
        ));
    }
    let year_tens = chars[chars.len() - 2];
    let year_ones = chars[chars.len() - 1];
    if !year_tens.is_ascii_digit() || !year_ones.is_ascii_digit() {
        return Err(invalid("must end with 2-digit contract year"));
    }
    let month_code = chars[chars.len() - 3];
    if !CME_MONTH_CODES.contains(&month_code) {
        return Err(invalid("missing valid CME delivery month code"));
    }
    let root = &chars[..chars.len() - 3];
    let valid_root = root
        .iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && root.iter().any(|c| c.is_ascii_uppercase());
    if !valid_root {
        return Err(invalid(
            "root must contain uppercase ASCII letters/digits with at least one letter",
        ));
    }
    Ok(())
}

/// Validates a handshake acknowledgment against the operator's account-name and SIM interlock policy.
pub fn verify_handshake_binding(
    policy: &HandshakePolicy,
    ack: &Nt8HandshakeAck,
) -> Result<(), Nt8BridgeError> {
    if policy.require_sim && !ack.is_sim {
        return Err(Nt8BridgeError::HandshakeRejected {
            reason: "SIM interlock active, but NT8 account is not a simulation account".to_owned(),
        });
    }
    if policy.expected_account.trim().is_empty() {
        return Err(Nt8BridgeError::HandshakeRejected {
            reason: "expected_account must be explicitly configured".to_owned(),
        });
    }
    if ack.account_name != policy.expected_account {
        return Err(Nt8BridgeError::HandshakeRejected {
            reason: format!(
                "account mismatch: expected '{}', got '{}'",
                policy.expected_account, ack.account_name
            ),
        });
    }
    if ack.protocol_version != crate::protocol::SCHEMA_VERSION {
        return Err(Nt8BridgeError::SchemaMismatch {
            got: ack.protocol_version,
            expected: crate::protocol::SCHEMA_VERSION,
        });
    }
    if let Some(expected_tok) = &policy.auth_token {
        if expected_tok.is_empty() || !constant_time_eq(expected_tok, &ack.auth_token) {
            return Err(Nt8BridgeError::HandshakeRejected {
                reason: "NT8 bridge authentication token missing or invalid".to_owned(),
            });
        }
    }
    Ok(())
}

/// Parses an RFC3339 timestamp with explicit timezone and normalizes it to UTC.
///
/// Refuses tz-naive timestamps unconditionally.
pub fn parse_utc_timestamp(raw: &str) -> Result<DateTime<Utc>, Nt8BridgeError> {
    let trimmed = raw.trim();
    DateTime::parse_from_rfc3339(trimmed)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| Nt8BridgeError::InvalidTimestamp {
            raw: raw.to_owned(),
            reason: err.to_string(),
        })
}

/// Validates an outbound market + OCO bracket entry before transmitting to NinjaTrader 8.
pub fn validate_bracket_entry(req: &BracketEntryRequest) -> Result<(), Nt8BridgeError> {
    if req.idempotency_key.trim().is_empty() {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "idempotency_key must not be empty".to_owned(),
        });
    }
    validate_contract_symbol(&req.symbol)?;
    if req.signal_tag.trim().is_empty() {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "signal_tag must not be empty".to_owned(),
        });
    }
    if req.signal_tag.eq_ignore_ascii_case("manual") {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "signal_tag 'manual' is reserved and forbidden".to_owned(),
        });
    }
    if req.oco_group.trim().is_empty() {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "oco_group must not be empty for mandatory OCO bracket".to_owned(),
        });
    }
    if req.quantity < 1 {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "contract quantity must be an integer >= 1".to_owned(),
        });
    }
    if req.reference_price <= Decimal::ZERO {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "reference_price must be strictly positive".to_owned(),
        });
    }
    if req.stop_loss <= Decimal::ZERO {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "mandatory broker-side OCO stop_loss is missing".to_owned(),
        });
    }
    if req.tick_size <= Decimal::ZERO {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "tick_size must be strictly positive".to_owned(),
        });
    }

    let valid_sl_side = match req.direction {
        Direction::Long => req.stop_loss < req.reference_price,
        Direction::Short => req.stop_loss > req.reference_price,
    };
    if !valid_sl_side {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "stop_loss is on the wrong side of reference_price".to_owned(),
        });
    }

    let dist = (req.reference_price - req.stop_loss).abs();
    let min_dist = Decimal::from(req.min_stop_ticks) * req.tick_size;
    if dist < min_dist {
        return Err(Nt8BridgeError::OrderRejected {
            reason: format!("stop_loss distance {dist} is below min_stop_ticks {min_dist}"),
        });
    }

    if let Some(tp) = req.take_profit {
        if tp <= Decimal::ZERO {
            return Err(Nt8BridgeError::OrderRejected {
                reason: "take_profit must be strictly positive when provided".to_owned(),
            });
        }
        let valid_tp_side = match req.direction {
            Direction::Long => tp > req.reference_price,
            Direction::Short => tp < req.reference_price,
        };
        if !valid_tp_side {
            return Err(Nt8BridgeError::OrderRejected {
                reason: "take_profit is on the wrong side of reference_price".to_owned(),
            });
        }
    }

    Ok(())
}

/// Ensures Stop-Loss modifications only tighten risk favorably (never widen or remove SL).
pub fn validate_favorable_sl_ratchet(
    direction: Direction,
    current_sl: Decimal,
    new_sl: Decimal,
) -> Result<(), Nt8BridgeError> {
    if new_sl <= Decimal::ZERO {
        return Err(Nt8BridgeError::OrderRejected {
            reason: "removing broker-side Stop-Loss is forbidden".to_owned(),
        });
    }
    if current_sl > Decimal::ZERO {
        let widened = match direction {
            Direction::Long => new_sl < current_sl,
            Direction::Short => new_sl > current_sl,
        };
        if widened {
            return Err(Nt8BridgeError::OrderRejected {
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
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    use super::*;

    fn sample_bracket() -> BracketEntryRequest {
        BracketEntryRequest {
            idempotency_key: "idem-1".to_owned(),
            symbol: "MESM26".to_owned(),
            direction: Direction::Long,
            quantity: 1,
            reference_price: dec!(5850.00),
            stop_loss: dec!(5840.00),
            take_profit: Some(dec!(5870.00)),
            min_stop_ticks: 4,
            tick_size: dec!(0.25),
            signal_tag: "ny_orb_trend".to_owned(),
            oco_group: "oco-1".to_owned(),
        }
    }

    #[test]
    fn default_handshake_policy_enforces_sim_interlock() {
        let default_policy = HandshakePolicy::default();
        assert!(default_policy.require_sim);

        let policy = HandshakePolicy::sim_only("Sim101");
        let live_ack = Nt8HandshakeAck {
            account_name: "Sim101".to_owned(),
            is_sim: false,
            connection_name: "Rithmic".to_owned(),
            currency: "USD".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(50000.00),
            protocol_version: 1,
            timestamp_utc: Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap(),
            auth_token: String::new(),
        };
        assert!(matches!(
            verify_handshake_binding(&policy, &live_ack),
            Err(Nt8BridgeError::HandshakeRejected { .. })
        ));

        let wrong_acct = Nt8HandshakeAck {
            account_name: "Sim102".to_owned(),
            is_sim: true,
            ..live_ack.clone()
        };
        assert!(matches!(
            verify_handshake_binding(&policy, &wrong_acct),
            Err(Nt8BridgeError::HandshakeRejected { .. })
        ));

        let ok_ack = Nt8HandshakeAck {
            is_sim: true,
            ..live_ack
        };
        assert!(verify_handshake_binding(&policy, &ok_ack).is_ok());
    }

    #[test]
    fn rejects_non_loopback_hosts() {
        assert!(verify_loopback_host("127.0.0.1").is_ok());
        assert!(verify_loopback_host("0.0.0.0").is_err());
        assert!(verify_loopback_host("localhost").is_err());
        assert!(verify_loopback_host("192.168.1.10").is_err());
    }

    #[test]
    fn validates_explicit_futures_contract_symbols() {
        for sym in ["MESM26", "MNQZ26", "MGCG26", "ESH27", "6EM26", "CLF26"] {
            assert!(
                validate_contract_symbol(sym).is_ok(),
                "expected ok for {sym}"
            );
        }
        for sym in [
            "", "MES", "MES.v.0", "mesm26", "MES M26", "MESA26", "MESM2026", "12345",
        ] {
            assert!(
                validate_contract_symbol(sym).is_err(),
                "expected err for {sym}"
            );
        }
    }

    #[test]
    fn rejects_missing_sl_zero_qty_and_wrong_sides() {
        assert!(validate_bracket_entry(&sample_bracket()).is_ok());

        let mut no_sl = sample_bracket();
        no_sl.stop_loss = Decimal::ZERO;
        assert!(validate_bracket_entry(&no_sl).is_err());

        let mut zero_qty = sample_bracket();
        zero_qty.quantity = 0;
        assert!(validate_bracket_entry(&zero_qty).is_err());

        let mut bare_root = sample_bracket();
        bare_root.symbol = "MES".to_owned();
        assert!(validate_bracket_entry(&bare_root).is_err());

        let mut bad_sl = sample_bracket();
        bad_sl.stop_loss = dec!(5855.00);
        assert!(validate_bracket_entry(&bad_sl).is_err());

        let mut bad_tp = sample_bracket();
        bad_tp.take_profit = Some(dec!(5845.00));
        assert!(validate_bracket_entry(&bad_tp).is_err());

        let mut manual_tag = sample_bracket();
        manual_tag.signal_tag = "manual".to_owned();
        assert!(validate_bracket_entry(&manual_tag).is_err());

        let mut no_oco = sample_bracket();
        no_oco.oco_group = "   ".to_owned();
        assert!(validate_bracket_entry(&no_oco).is_err());
    }

    #[test]
    fn parses_rfc3339_utc_and_refuses_tz_naive() {
        assert!(parse_utc_timestamp("2026-06-15T14:30:00Z").is_ok());
        assert!(parse_utc_timestamp("2026-06-15T10:30:00-04:00").is_ok());
        assert!(parse_utc_timestamp("2026-06-15T14:30:00").is_err());
        assert!(parse_utc_timestamp("2026-06-15 14:30:00").is_err());
    }

    proptest! {
        #[test]
        fn long_ratchet_never_allows_lowering_sl(
            current in 100i64..100_000i64,
            delta in -500i64..500i64,
        ) {
            let cur = Decimal::from(current) / dec!(4);
            let next = Decimal::from(current + delta) / dec!(4);
            let res = validate_favorable_sl_ratchet(Direction::Long, cur, next);
            if next <= Decimal::ZERO || next < cur {
                prop_assert!(res.is_err());
            } else {
                prop_assert!(res.is_ok());
            }
        }

        #[test]
        fn short_ratchet_never_allows_raising_sl(
            current in 100i64..100_000i64,
            delta in -500i64..500i64,
        ) {
            let cur = Decimal::from(current) / dec!(4);
            let next = Decimal::from(current + delta) / dec!(4);
            let res = validate_favorable_sl_ratchet(Direction::Short, cur, next);
            if next <= Decimal::ZERO || next > cur {
                prop_assert!(res.is_err());
            } else {
                prop_assert!(res.is_ok());
            }
        }
    }
}
