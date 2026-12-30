//! Unified `FuturesStrategy` trait shared identically across backtest, sim, and live.
//!
//! Mirrors [`crate::Strategy`] while binding directly to [`FuturesInstrumentConfig`] so
//! futures strategies never synthesize fake FX base/quote currency pairs.

use chrono::{DateTime, Utc};
use pg_core::FuturesInstrumentConfig;
use pg_data::UtcBar;

use crate::traits::{PositionSyncState, StrategyDecision};

/// Read-only context supplied on each closed futures bar across backtest, sim, and live.
#[derive(Debug, Clone)]
pub struct FuturesStrategyContext<'a> {
    /// Evaluation timestamp in UTC.
    pub now_utc: DateTime<Utc>,
    /// Static futures contract specification.
    pub instrument: &'a FuturesInstrumentConfig,
    /// Strictly closed execution-timeframe bars (M5/M15, oldest -> newest).
    pub ltf_bars: &'a [UtcBar],
    /// Strictly closed higher-timeframe bars (oldest -> newest).
    pub htf_bars: &'a [UtcBar],
    /// Currently open position owned by this `(strategy, contract)`, if any.
    pub open_position: Option<&'a PositionSyncState>,
}

/// Unified futures strategy interface executed identically in research, sim, and live.
pub trait FuturesStrategy: Send + Sync {
    /// Unique stable identifier used in signal tags and attribution.
    fn id(&self) -> &'static str;

    /// Evaluates one newly closed bar and returns a deterministic decision.
    fn on_closed_bar(&mut self, ctx: &FuturesStrategyContext<'_>) -> StrategyDecision;

    /// Re-hydrates internal state from an active broker position on restart/reconnect.
    fn sync_from_position(&mut self, pos: Option<&PositionSyncState>);
}
