//! Unified `Strategy` trait, exact `Decimal` technical indicators, and baseline
//! Instant-Funding Forex strategies shared identically between backtest, demo, and live.

pub mod indicators;
pub mod strategies;
pub mod traits;

pub use indicators::{atr, ema, sma};
pub use strategies::{AsianSweepStrategy, LondonPullbackStrategy};
pub use traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};
