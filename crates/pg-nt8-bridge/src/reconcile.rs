//! Restart/reconnect reconciliation ensuring NT8 broker state is verified before
//! evaluating any bar or permitting new automated entries.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_core::{CorrelationGroup, Direction};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::protocol::{Nt8ExecutionFill, Nt8Position};

/// Broker state payload returned by `reconcile_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8ReconciliationSnapshot {
    /// Bound account name.
    pub account_name: String,
    /// Cash balance in USD.
    pub balance: Decimal,
    /// Net liquidation / equity in USD.
    pub equity: Decimal,
    /// All open positions on the account (managed and manual).
    pub positions: Vec<Nt8Position>,
    /// Execution fills within the lookback window.
    pub fills: Vec<Nt8ExecutionFill>,
    /// Snapshot UTC timestamp.
    pub timestamp_utc: DateTime<Utc>,
}

/// Actionable reconciliation summary produced on startup or reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nt8ReconciliationReport {
    /// Account cash balance in USD reported by the broker snapshot.
    #[serde(default)]
    pub balance: Decimal,
    /// Account net liquidation / equity in USD reported by the broker snapshot.
    #[serde(default)]
    pub equity: Decimal,
    /// Open positions managed by ProtoGen (`!pos.is_manual()`).
    pub managed_positions: Vec<Nt8Position>,
    /// Manual open positions (`pos.is_manual()`) excluded from automated order edits.
    pub manual_positions: Vec<Nt8Position>,
    /// All open position IDs (managed **and** manual) missing a broker-side Stop-Loss.
    pub unprotected_ids: Vec<String>,
    /// Anti-hedging violations detected across open positions in the same correlation group.
    pub anti_hedge_violations: Vec<String>,
    /// Net realized PnL across lookback fills (`gross_pnl_usd + commission_usd + fees_usd`).
    pub net_realized_pnl_usd: Decimal,
    /// Total commissions observed across lookback fills.
    pub total_commission_usd: Decimal,
    /// Total exchange/clearing/NFA fees observed across lookback fills.
    pub total_fees_usd: Decimal,
    /// `true` strictly when there are zero unprotected positions (managed or manual)
    /// and zero anti-hedging violations.
    pub safe_to_resume_entries: bool,
}

/// Reconciles live NinjaTrader 8 state against ProtoGen's fail-closed safety invariants.
///
/// Both unprotected **managed** and unprotected **manual** positions (missing broker-side SL)
/// are flagged in `unprotected_ids` and force `safe_to_resume_entries = false`.
/// Opposing open positions within the same [`CorrelationGroup`] are also flagged.
#[must_use]
pub fn reconcile_startup_state(snapshot: &Nt8ReconciliationSnapshot) -> Nt8ReconciliationReport {
    let mut managed_positions = Vec::new();
    let mut manual_positions = Vec::new();
    let mut unprotected_ids = Vec::new();
    let mut group_dirs: BTreeMap<CorrelationGroup, (bool, bool)> = BTreeMap::new();

    for pos in &snapshot.positions {
        if pos.stop_loss <= Decimal::ZERO {
            unprotected_ids.push(pos.position_id.clone());
        }
        if let Some(group) = pos.correlation_group {
            let entry = group_dirs.entry(group).or_insert((false, false));
            match pos.direction {
                Direction::Long => entry.0 = true,
                Direction::Short => entry.1 = true,
            }
        }
        if pos.is_manual() {
            manual_positions.push(pos.clone());
        } else {
            managed_positions.push(pos.clone());
        }
    }

    let anti_hedge_violations: Vec<String> = group_dirs
        .into_iter()
        .filter_map(|(group, (has_long, has_short))| {
            if has_long && has_short {
                Some(format!(
                    "opposing open positions detected in correlation group '{}'",
                    group.as_str()
                ))
            } else {
                None
            }
        })
        .collect();

    let mut total_gross = Decimal::ZERO;
    let mut total_commission = Decimal::ZERO;
    let mut total_fees = Decimal::ZERO;
    for fill in &snapshot.fills {
        total_gross += fill.gross_pnl_usd;
        total_commission += fill.commission_usd;
        total_fees += fill.fees_usd;
    }

    let safe_to_resume_entries = unprotected_ids.is_empty() && anti_hedge_violations.is_empty();

    Nt8ReconciliationReport {
        balance: snapshot.balance,
        equity: snapshot.equity,
        managed_positions,
        manual_positions,
        unprotected_ids,
        anti_hedge_violations,
        net_realized_pnl_usd: total_gross + total_commission + total_fees,
        total_commission_usd: total_commission,
        total_fees_usd: total_fees,
        safe_to_resume_entries,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    fn ts() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap()
    }

    #[test]
    fn unprotected_manual_position_halts_entries() {
        let snap = Nt8ReconciliationSnapshot {
            account_name: "Sim101".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(49980.00),
            positions: vec![Nt8Position {
                position_id: "manual-1".to_owned(),
                symbol: "MESM26".to_owned(),
                direction: Direction::Long,
                quantity: 1,
                open_price: dec!(5850.00),
                stop_loss: Decimal::ZERO,
                take_profit: None,
                opened_at_utc: ts(),
                signal_tag: String::new(),
                correlation_group: Some(CorrelationGroup::UsEquityIndex),
                micro_equivalent_count: 1,
                manual: true,
                unrealized_pnl_usd: dec!(-20.00),
            }],
            fills: Vec::new(),
            timestamp_utc: ts(),
        };

        let report = reconcile_startup_state(&snap);
        assert!(report.managed_positions.is_empty());
        assert_eq!(report.manual_positions.len(), 1);
        assert_eq!(report.unprotected_ids, vec!["manual-1".to_owned()]);
        assert!(!report.safe_to_resume_entries);
    }

    #[test]
    fn unprotected_managed_position_and_fees_are_reconciled() {
        let snap = Nt8ReconciliationSnapshot {
            account_name: "Sim101".to_owned(),
            balance: dec!(50100.00),
            equity: dec!(50090.00),
            positions: vec![Nt8Position {
                position_id: "pos-9".to_owned(),
                symbol: "MGCG26".to_owned(),
                direction: Direction::Short,
                quantity: 1,
                open_price: dec!(2350.0),
                stop_loss: Decimal::ZERO,
                take_profit: Some(dec!(2330.0)),
                opened_at_utc: ts(),
                signal_tag: "gold_ny_pullback".to_owned(),
                correlation_group: Some(CorrelationGroup::Metals),
                micro_equivalent_count: 1,
                manual: false,
                unrealized_pnl_usd: dec!(-10.00),
            }],
            fills: vec![Nt8ExecutionFill {
                fill_id: "f-1".to_owned(),
                position_id: "pos-8".to_owned(),
                symbol: "MESM26".to_owned(),
                signal_tag: "ny_orb_trend".to_owned(),
                direction: Direction::Long,
                quantity: 2,
                price: dec!(5860.00),
                opened_at_utc: Some(ts()),
                closed_at_utc: ts(),
                hold_duration_secs: 600,
                gross_pnl_usd: dec!(100.00),
                commission_usd: dec!(-1.00),
                fees_usd: dec!(-1.48),
            }],
            timestamp_utc: ts(),
        };

        let report = reconcile_startup_state(&snap);
        assert_eq!(report.managed_positions.len(), 1);
        assert_eq!(report.unprotected_ids, vec!["pos-9".to_owned()]);
        assert_eq!(report.net_realized_pnl_usd, dec!(97.52));
        assert_eq!(report.total_commission_usd, dec!(-1.00));
        assert_eq!(report.total_fees_usd, dec!(-1.48));
        assert!(!report.safe_to_resume_entries);
    }

    #[test]
    fn opposing_positions_in_same_correlation_group_halt_entries() {
        let snap = Nt8ReconciliationSnapshot {
            account_name: "Sim101".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(50000.00),
            positions: vec![
                Nt8Position {
                    position_id: "p-1".to_owned(),
                    symbol: "MESM26".to_owned(),
                    direction: Direction::Long,
                    quantity: 1,
                    open_price: dec!(5850.00),
                    stop_loss: dec!(5840.00),
                    take_profit: None,
                    opened_at_utc: ts(),
                    signal_tag: "ny_orb_trend".to_owned(),
                    correlation_group: Some(CorrelationGroup::UsEquityIndex),
                    micro_equivalent_count: 1,
                    manual: false,
                    unrealized_pnl_usd: Decimal::ZERO,
                },
                Nt8Position {
                    position_id: "p-2".to_owned(),
                    symbol: "MNQM26".to_owned(),
                    direction: Direction::Short,
                    quantity: 1,
                    open_price: dec!(20500.00),
                    stop_loss: dec!(20540.00),
                    take_profit: None,
                    opened_at_utc: ts(),
                    signal_tag: "manual_short".to_owned(),
                    correlation_group: Some(CorrelationGroup::UsEquityIndex),
                    micro_equivalent_count: 1,
                    manual: true,
                    unrealized_pnl_usd: Decimal::ZERO,
                },
            ],
            fills: Vec::new(),
            timestamp_utc: ts(),
        };

        let report = reconcile_startup_state(&snap);
        assert!(report.unprotected_ids.is_empty());
        assert_eq!(report.anti_hedge_violations.len(), 1);
        assert!(!report.safe_to_resume_entries);
    }
}
