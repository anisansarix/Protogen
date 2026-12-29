//! Trade ledger records and exact `Decimal` backtest performance metrics.

use chrono::{DateTime, Utc};
use pg_core::decimal::{checked_div, round_money};
use pg_core::Direction;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Single closed trade recorded in the backtest ledger (zero dropped open trades).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeRecord {
    /// Instrument symbol.
    pub symbol: String,
    /// Strategy ID.
    pub strategy_id: String,
    /// Direction.
    pub direction: Direction,
    /// Executed lot size (floored).
    pub lot_size: Decimal,
    /// Entry timestamp (UTC).
    pub entry_time_utc: DateTime<Utc>,
    /// Exit timestamp (UTC).
    pub exit_time_utc: DateTime<Utc>,
    /// Effective fill price at entry (incl. spread/slippage).
    pub entry_price: Decimal,
    /// Effective fill price at exit (incl. slippage).
    pub exit_price: Decimal,
    /// Gross realized PnL before commission and swap.
    pub gross_pnl_usd: Decimal,
    /// Round-trip commission (negative cost).
    pub commission_usd: Decimal,
    /// Total accrued overnight swap (incl. 3x Wednesday).
    pub swap_usd: Decimal,
    /// Net realized PnL (`gross_pnl_usd + commission_usd + swap_usd`).
    pub net_pnl_usd: Decimal,
    /// Initial dollar risk at Stop-Loss (`actual_risk_usd`).
    pub initial_risk_usd: Decimal,
    /// Net realized R-multiple (`net_pnl_usd / initial_risk_usd`).
    pub r_multiple: Decimal,
    /// Exit reason (`stop_loss`, `take_profit`, `eod_flat`, `emergency_flatten`, `forced_eod_backtest`).
    pub exit_reason: String,
}

/// Aggregated backtest metrics computed using exact `Decimal` arithmetic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacktestMetrics {
    /// Total closed trades.
    pub total_trades: usize,
    /// Winning trade count (`net_pnl_usd > 0`).
    pub winning_trades: usize,
    /// Losing trade count (`net_pnl_usd <= 0`).
    pub losing_trades: usize,
    /// Win rate fraction (`0`..`1`).
    pub win_rate_pct: Decimal,
    /// Profit factor (`gross_wins / |gross_losses|`; `999` cap when zero losses & wins > 0).
    pub profit_factor: Decimal,
    /// Average net R-multiple per trade.
    pub expectancy_r: Decimal,
    /// Total net PnL USD after spread, slippage, commission, and swap.
    pub net_pnl_usd: Decimal,
    /// Total commissions paid USD.
    pub total_commission_usd: Decimal,
    /// Total swap accrued USD.
    pub total_swap_usd: Decimal,
    /// Peak-to-trough max trailing drawdown fraction observed.
    pub max_trailing_dd_pct: Decimal,
    /// Longest consecutive losing-trade streak.
    pub max_losing_streak: u32,
}

/// Computes exact metrics from a closed trade ledger and peak observed trailing DD.
#[must_use]
pub fn compute_metrics(trades: &[TradeRecord], max_trailing_dd_pct: Decimal) -> BacktestMetrics {
    let total_trades = trades.len();
    if total_trades == 0 {
        return BacktestMetrics {
            total_trades: 0,
            winning_trades: 0,
            losing_trades: 0,
            win_rate_pct: Decimal::ZERO,
            profit_factor: Decimal::ZERO,
            expectancy_r: Decimal::ZERO,
            net_pnl_usd: Decimal::ZERO,
            total_commission_usd: Decimal::ZERO,
            total_swap_usd: Decimal::ZERO,
            max_trailing_dd_pct,
            max_losing_streak: 0,
        };
    }

    let mut winning_trades = 0usize;
    let mut losing_trades = 0usize;
    let mut gross_wins = Decimal::ZERO;
    let mut gross_losses = Decimal::ZERO;
    let mut r_sum = Decimal::ZERO;
    let mut net_pnl_usd = Decimal::ZERO;
    let mut total_commission_usd = Decimal::ZERO;
    let mut total_swap_usd = Decimal::ZERO;
    let mut curr_streak = 0u32;
    let mut max_losing_streak = 0u32;

    for t in trades {
        net_pnl_usd += t.net_pnl_usd;
        total_commission_usd += t.commission_usd;
        total_swap_usd += t.swap_usd;
        r_sum += t.r_multiple;

        if t.net_pnl_usd > Decimal::ZERO {
            winning_trades += 1;
            gross_wins += t.net_pnl_usd;
            curr_streak = 0;
        } else {
            losing_trades += 1;
            gross_losses += t.net_pnl_usd.abs();
            curr_streak += 1;
            if curr_streak > max_losing_streak {
                max_losing_streak = curr_streak;
            }
        }
    }

    let win_rate_pct = checked_div(
        Decimal::from(winning_trades),
        Decimal::from(total_trades),
        "win_rate_pct",
    )
    .unwrap_or(Decimal::ZERO);

    let profit_factor = if gross_losses > Decimal::ZERO {
        checked_div(gross_wins, gross_losses, "profit_factor").unwrap_or(Decimal::ZERO)
    } else if gross_wins > Decimal::ZERO {
        Decimal::from(999)
    } else {
        Decimal::ZERO
    };

    let expectancy_r =
        checked_div(r_sum, Decimal::from(total_trades), "expectancy_r").unwrap_or(Decimal::ZERO);

    BacktestMetrics {
        total_trades,
        winning_trades,
        losing_trades,
        win_rate_pct: win_rate_pct.round_dp(4),
        profit_factor: profit_factor.round_dp(2),
        expectancy_r: expectancy_r.round_dp(4),
        net_pnl_usd: round_money(net_pnl_usd),
        total_commission_usd: round_money(total_commission_usd),
        total_swap_usd: round_money(total_swap_usd),
        max_trailing_dd_pct: max_trailing_dd_pct.round_dp(4),
        max_losing_streak,
    }
}
