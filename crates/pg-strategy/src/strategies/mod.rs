//! Baseline Instant-Funding Forex strategy family definitions.

pub mod asian_sweep;
pub mod donchian_trend;
pub mod london_orb_trend;
pub mod london_pullback;
pub mod mean_reversion_bb;
pub mod swing_ema_pullback;
pub mod tsmom;

pub use asian_sweep::AsianSweepStrategy;
pub use donchian_trend::DonchianTrendStrategy;
pub use london_orb_trend::LondonOrbTrendStrategy;
pub use london_pullback::LondonPullbackStrategy;
pub use mean_reversion_bb::MeanReversionBbStrategy;
pub use swing_ema_pullback::SwingEmaPullbackStrategy;
pub use tsmom::TsmomStrategy;
