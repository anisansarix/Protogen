//! Unified `Strategy` trait shared identically across backtest, paper/demo, and live.
//!
//! Zero train/serve skew: strategies only observe fully closed UTC bars and return
//! explicit ATR/price intents validated afterward by `pg-compliance` and `pg-risk`.

use chrono::{DateTime, Utc};
use pg_core::{Direction, InstrumentConfig};
use pg_data::UtcBar;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Entry intent emitted by a strategy (must still pass `pg-compliance` & `pg-risk`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyEntryIntent {
    /// Strategy identifier.
    pub strategy_id: String,
    /// Target symbol.
    pub symbol: String,
    /// Proposed direction.
    pub direction: Direction,
    /// Reference entry price (last closed bar close).
    pub entry_price: Decimal,
    /// Mandatory broker-side Stop-Loss price.
    pub stop_loss: Decimal,
    /// Optional Take-Profit price.
    pub take_profit: Option<Decimal>,
    /// Human-readable rationale for audit journal.
    pub reason: String,
}

/// Reason a strategy requests exiting or ratcheting an active position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StrategyExitReason {
    /// End-of-day flat rule to avoid rollover spread spikes and 3x Wednesday swap.
    EndOfDayFlat,
    /// Strategy thesis invalidated on closed bar.
    SignalInvalidation {
        /// Rationale.
        reason: String,
    },
}

/// Output produced by [`Strategy::on_closed_bar`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StrategyDecision {
    /// Do nothing on this bar.
    Hold,
    /// Propose a new trade entry (subject to `pg-compliance` and `pg-risk`).
    Enter(StrategyEntryIntent),
    /// Request tightening Stop-Loss favorably via `TRADE_ACTION_SLTP`.
    TrailStopLoss {
        /// Proposed tighter SL (must never widen risk).
        new_stop_loss: Decimal,
    },
    /// Request closing the active managed position.
    Exit(StrategyExitReason),
}

/// Open broker position state hydrated into a strategy on restart/reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionSyncState {
    /// Symbol name.
    pub symbol: String,
    /// Position direction.
    pub direction: Direction,
    /// Entry fill price.
    pub entry_price: Decimal,
    /// Active broker-side Stop-Loss.
    pub stop_loss: Decimal,
    /// Active Take-Profit.
    pub take_profit: Option<Decimal>,
    /// UTC open timestamp.
    pub opened_at_utc: DateTime<Utc>,
}

/// Read-only context supplied on each closed bar across backtest, demo, and live.
#[derive(Debug, Clone)]
pub struct StrategyContext<'a> {
    /// Evaluation timestamp in UTC.
    pub now_utc: DateTime<Utc>,
    /// Static instrument specification.
    pub instrument: &'a InstrumentConfig,
    /// Strictly closed execution-timeframe bars (oldest -> newest).
    pub ltf_bars: &'a [UtcBar],
    /// Strictly closed higher-timeframe bars (oldest -> newest).
    pub htf_bars: &'a [UtcBar],
    /// Currently open position owned by this `(strategy, symbol)`, if any.
    pub open_position: Option<&'a PositionSyncState>,
}

/// Unified strategy interface executed identically in research and production.
pub trait Strategy: Send + Sync {
    /// Unique stable identifier used in `magic_number` scoping and attribution.
    fn id(&self) -> &'static str;

    /// Evaluates one newly closed bar and returns a deterministic decision.
    fn on_closed_bar(&mut self, ctx: &StrategyContext<'_>) -> StrategyDecision;

    /// Re-hydrates internal state from an active broker position on restart/reconnect.
    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>);
}
