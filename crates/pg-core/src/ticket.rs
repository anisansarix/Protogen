//! Execution tickets and open-position snapshots.
//!
//! `SignalTicket` structurally derives `actual_risk_usd` from `final_lot_size * loss_per_lot`
//! so a floored or zero-lot ticket can never advertise overstated target risk.

use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::decimal::{checked_div, checked_mul, round_money};
use crate::error::CoreError;
use crate::types::{CorrelationGroup, Currency, Direction};

/// Actionable trade ticket produced after sizing, risk, and compliance checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalTicket {
    /// Target account identifier.
    pub account_id: String,
    /// Originating strategy identifier.
    pub strategy_id: String,
    /// Broker symbol.
    pub symbol: String,
    /// Trade direction.
    pub direction: Direction,
    /// Deterministic MT5 magic number scoped to `(account_id, strategy_id, symbol)`.
    pub magic_number: u64,
    /// Intended entry price.
    pub entry_price: Decimal,
    /// Mandatory broker-side Stop-Loss price.
    pub stop_loss: Decimal,
    /// Optional Take-Profit price.
    pub take_profit: Option<Decimal>,
    /// Final floored lot size (`0` when trade was skipped due to `volume_min` or blocks).
    pub final_lot_size: Decimal,
    /// Exact dollar loss per 1.00 lot at Stop-Loss distance in account currency.
    pub loss_per_lot_usd: Decimal,
    /// Actual dollar risk derived strictly from `final_lot_size * loss_per_lot_usd`.
    pub actual_risk_usd: Decimal,
    /// Actual risk as a fraction of effective equity (`0` when `final_lot_size == 0`).
    pub actual_risk_pct: Decimal,
    /// UTC timestamp when the ticket was generated.
    pub created_at_utc: DateTime<Utc>,
    /// Optional correlation group for futures/multi-asset exposure and anti-hedging.
    #[serde(default)]
    pub correlation_group: Option<CorrelationGroup>,
    /// Estimated round-trip commission + exchange + NFA fees in USD (`0.00` for FX default).
    #[serde(default)]
    pub estimated_rt_fees_usd: Decimal,
}

impl SignalTicket {
    /// Constructs a `SignalTicket`, computing `actual_risk_usd` strictly from the
    /// final floored lot size and loss per lot (`0.00` whenever `final_lot_size == 0`).
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        account_id: String,
        strategy_id: String,
        symbol: String,
        direction: Direction,
        magic_number: u64,
        entry_price: Decimal,
        stop_loss: Decimal,
        take_profit: Option<Decimal>,
        final_lot_size: Decimal,
        loss_per_lot_usd: Decimal,
        effective_equity: Decimal,
        created_at_utc: DateTime<Utc>,
    ) -> Result<Self, CoreError> {
        let actual_risk_usd = if final_lot_size <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            round_money(checked_mul(
                final_lot_size,
                loss_per_lot_usd,
                "ticket_actual_risk_usd",
            )?)
        };

        let actual_risk_pct =
            if final_lot_size <= Decimal::ZERO || effective_equity <= Decimal::ZERO {
                Decimal::ZERO
            } else {
                let num = checked_mul(final_lot_size, loss_per_lot_usd, "ticket_risk_num")?;
                checked_div(num, effective_equity, "ticket_actual_risk_pct")?
            };

        Ok(Self {
            account_id,
            strategy_id,
            symbol,
            direction,
            magic_number,
            entry_price,
            stop_loss,
            take_profit,
            final_lot_size,
            loss_per_lot_usd,
            actual_risk_usd,
            actual_risk_pct,
            created_at_utc,
            correlation_group: None,
            estimated_rt_fees_usd: Decimal::ZERO,
        })
    }

    /// Returns `final_lot_size` as an exact `u32` contract count when it is a non-negative integer.
    #[must_use]
    pub fn contracts_u32(&self) -> Option<u32> {
        if self.final_lot_size < Decimal::ZERO || !self.final_lot_size.fract().is_zero() {
            return None;
        }
        self.final_lot_size.to_u32()
    }
}

/// Snapshot of an open or pending position used by portfolio currency-exposure checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPosition {
    /// Instrument symbol.
    pub symbol: String,
    /// Base currency leg.
    pub base_currency: Currency,
    /// Quote currency leg.
    pub quote_currency: Currency,
    /// Position direction.
    pub direction: Direction,
    /// Stop-loss risk allocated to this position as a fraction of equity (e.g., `0.0025`).
    pub risk_pct: Decimal,
    /// Optional correlation group for futures / multi-asset anti-hedging enforcement.
    #[serde(default)]
    pub correlation_group: Option<CorrelationGroup>,
    /// Scaling-plan micro-equivalent contract count (`0` for FX; populated for futures).
    #[serde(default)]
    pub micro_equivalent_count: u32,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn zero_lot_ticket_always_reports_zero_actual_risk() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let ticket = SignalTicket::build(
            "fp1".to_owned(),
            "strat".to_owned(),
            "EURUSD".to_owned(),
            Direction::Long,
            42,
            dec!(1.08500),
            dec!(1.08300),
            Some(dec!(1.08800)),
            Decimal::ZERO,
            dec!(200.00),
            dec!(25000.00),
            now,
        )
        .unwrap();

        assert_eq!(ticket.actual_risk_usd, dec!(0));
        assert_eq!(ticket.actual_risk_pct, dec!(0));
    }

    #[test]
    fn nonzero_ticket_derives_actual_risk_from_floored_lot() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let ticket = SignalTicket::build(
            "fp1".to_owned(),
            "strat".to_owned(),
            "EURUSD".to_owned(),
            Direction::Long,
            42,
            dec!(1.08500),
            dec!(1.08300),
            Some(dec!(1.08800)),
            dec!(0.31),
            dec!(200.00),
            dec!(25000.00),
            now,
        )
        .unwrap();

        assert_eq!(ticket.actual_risk_usd, dec!(62.00));
        assert_eq!(ticket.actual_risk_pct, dec!(0.00248));
        assert_eq!(ticket.contracts_u32(), None);
        assert_eq!(ticket.estimated_rt_fees_usd, Decimal::ZERO);
        assert_eq!(ticket.correlation_group, None);
    }

    #[test]
    fn contracts_u32_accepts_non_negative_integers_only() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let make = |qty| {
            SignalTicket::build(
                "lucid1".to_owned(),
                "ny_orb_trend".to_owned(),
                "MES".to_owned(),
                Direction::Long,
                7,
                dec!(5500.00),
                dec!(5495.00),
                None,
                qty,
                dec!(26.24),
                dec!(50000.00),
                now,
            )
            .unwrap()
        };
        assert_eq!(make(dec!(0)).contracts_u32(), Some(0));
        assert_eq!(make(dec!(3)).contracts_u32(), Some(3));
        assert_eq!(make(dec!(3.00)).contracts_u32(), Some(3));
        assert_eq!(make(dec!(3.50)).contracts_u32(), None);
        assert_eq!(make(dec!(-1)).contracts_u32(), None);
    }

    #[test]
    fn open_position_deserializes_legacy_toml_with_defaults() {
        let legacy = r#"
symbol = "EURUSD"
base_currency = "EUR"
quote_currency = "USD"
direction = "long"
risk_pct = "0.0025"
"#;
        let pos: OpenPosition = toml::from_str(legacy).unwrap();
        assert_eq!(pos.correlation_group, None);
        assert_eq!(pos.micro_equivalent_count, 0);
    }
}
