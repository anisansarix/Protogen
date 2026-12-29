//! Restart/reconnect reconciliation ensuring broker state is verified before evaluating any bar.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::protocol::{BrokerDeal, BrokerPosition};

/// Broker state payload returned by `reconcile_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconciliationSnapshot {
    /// Broker balance in account currency.
    pub balance: Decimal,
    /// Broker floating equity in account currency.
    pub equity: Decimal,
    /// All open broker positions (including manual `magic_number == 0`).
    pub positions: Vec<BrokerPosition>,
    /// Closed deals in lookback window (including commission & swap).
    pub deals: Vec<BrokerDeal>,
    /// Raw broker server timestamp.
    pub server_time_raw: String,
}

/// Actionable reconciliation summary produced on startup or reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconciliationReport {
    /// Open positions managed by ProtoGen (`magic_number > 0`).
    pub managed_positions: Vec<BrokerPosition>,
    /// Manual open positions (`magic_number == 0`) excluded from automated management.
    pub manual_positions: Vec<BrokerPosition>,
    /// Open positions missing a broker-side Stop-Loss (safety alert!).
    pub unprotected_tickets: Vec<u64>,
    /// Net realized PnL across lookback deals (`profit + commission + swap`).
    pub net_realized_deal_pnl: Decimal,
    /// Total commissions observed in lookback deals.
    pub total_commission: Decimal,
    /// Total swaps observed in lookback deals.
    pub total_swap: Decimal,
    /// True once reconciliation completes cleanly with zero unprotected managed positions.
    pub safe_to_resume_entries: bool,
}

/// Reconciles live broker state against ProtoGen's safety invariants.
///
/// Any managed position lacking a broker-side Stop-Loss marks `safe_to_resume_entries = false`
/// so the engine halts new entries until the operator or emergency guard resolves it.
#[must_use]
pub fn reconcile_startup_state(snapshot: &ReconciliationSnapshot) -> ReconciliationReport {
    let mut managed_positions = Vec::new();
    let mut manual_positions = Vec::new();
    let mut unprotected_tickets = Vec::new();

    for pos in &snapshot.positions {
        if pos.magic_number == 0 {
            manual_positions.push(pos.clone());
            continue;
        }
        if pos.stop_loss <= Decimal::ZERO {
            unprotected_tickets.push(pos.ticket);
        }
        managed_positions.push(pos.clone());
    }

    let mut total_profit = Decimal::ZERO;
    let mut total_commission = Decimal::ZERO;
    let mut total_swap = Decimal::ZERO;
    for deal in &snapshot.deals {
        total_profit += deal.profit;
        total_commission += deal.commission;
        total_swap += deal.swap;
    }

    let safe_to_resume_entries = unprotected_tickets.is_empty();

    ReconciliationReport {
        managed_positions,
        manual_positions,
        unprotected_tickets,
        net_realized_deal_pnl: total_profit + total_commission + total_swap,
        total_commission,
        total_swap,
        safe_to_resume_entries,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use pg_core::Direction;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn flags_unprotected_managed_position_and_sums_comm_swap() {
        let snap = ReconciliationSnapshot {
            balance: dec!(25100.00),
            equity: dec!(25080.00),
            positions: vec![
                BrokerPosition {
                    ticket: 101,
                    symbol: "EURUSD".to_owned(),
                    direction: Direction::Long,
                    magic_number: 555,
                    volume: dec!(0.30),
                    open_price: dec!(1.08500),
                    stop_loss: Decimal::ZERO, // missing SL!
                    take_profit: dec!(1.08800),
                    profit: dec!(-20.00),
                    swap: dec!(0.00),
                },
                BrokerPosition {
                    ticket: 102,
                    symbol: "GBPUSD".to_owned(),
                    direction: Direction::Short,
                    magic_number: 0, // manual trade
                    volume: dec!(0.10),
                    open_price: dec!(1.27000),
                    stop_loss: Decimal::ZERO,
                    take_profit: Decimal::ZERO,
                    profit: dec!(0.00),
                    swap: dec!(0.00),
                },
            ],
            deals: vec![BrokerDeal {
                deal_ticket: 9001,
                position_id: 77,
                symbol: "EURUSD".to_owned(),
                magic_number: 555,
                volume: dec!(0.30),
                price: dec!(1.08700),
                profit: dec!(120.00),
                commission: dec!(-1.50),
                swap: dec!(-2.25),
                broker_time_raw: "2026-06-15T10:00:00".to_owned(),
            }],
            server_time_raw: "2026-06-15T12:00:00".to_owned(),
        };

        let report = reconcile_startup_state(&snap);
        assert_eq!(report.managed_positions.len(), 1);
        assert_eq!(report.manual_positions.len(), 1);
        assert_eq!(report.unprotected_tickets, vec![101]);
        assert_eq!(report.net_realized_deal_pnl, dec!(116.25));
        assert_eq!(report.total_commission, dec!(-1.50));
        assert_eq!(report.total_swap, dec!(-2.25));
        assert!(!report.safe_to_resume_entries);
    }
}
