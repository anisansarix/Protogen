//! Unified `Strategy` trait, exact `Decimal` technical indicators, and baseline
//! Instant-Funding Forex strategies shared identically between backtest, demo, and live.

pub mod indicators;
pub mod strategies;
pub mod traits;

pub use indicators::{
    atr, bollinger_bands, decimal_sqrt, donchian_high_prior, donchian_low_prior, efficiency_ratio,
    ema, rsi, sma,
};
pub use strategies::{
    AsianSweepStrategy, DonchianTrendStrategy, LondonOrbTrendStrategy, LondonPullbackStrategy,
    MeanReversionBbStrategy, NyMomentumStrategy, OpeningFadeReversionStrategy,
    PrevDayBreakoutStrategy, SwingEmaPullbackStrategy, TsmomStrategy, VolSqueezeBreakoutStrategy,
};
pub use traits::{
    PositionSyncState, Strategy, StrategyContext, StrategyDecision, StrategyEntryIntent,
    StrategyExitReason,
};
