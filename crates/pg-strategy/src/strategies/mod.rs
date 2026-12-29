//! Baseline Instant-Funding Forex strategy family definitions.

pub mod asian_sweep;
pub mod london_pullback;

pub use asian_sweep::AsianSweepStrategy;
pub use london_pullback::LondonPullbackStrategy;
