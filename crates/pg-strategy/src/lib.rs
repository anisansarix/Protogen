//! Unified `Strategy` trait, exact `Decimal` technical indicators, and baseline
//! Instant-Funding Forex & Lucid CME Futures strategies shared identically between
//! backtest, sim/demo, and live.

pub mod futures;
pub mod futures_traits;
pub mod indicators;
pub mod strategies;
pub mod traits;

pub use futures::{GoldNyPullbackStrategy, NyOrbTrendStrategy, VwapPrevDayFadeStrategy};
pub use futures_traits::{FuturesStrategy, FuturesStrategyContext};
pub use indicators::{
    atr, bollinger_bands, decimal_sqrt, donchian_high_prior, donchian_low_prior, efficiency_ratio,
    ema, rsi, sma, vwap,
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
