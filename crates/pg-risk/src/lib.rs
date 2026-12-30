//! Portfolio-first Forex & Metals risk engine: exact `rust_decimal` floor lot sizing,
//! signed net currency-exposure matrix across `USD/EUR/GBP/JPY/AUD/CAD/CHF/NZD/XAU/XAG`,
//! and fail-closed `RiskGuard` entry approval.

pub mod error;
pub mod exposure;
pub mod guard;
pub mod sizing;

pub use error::RiskError;
pub use exposure::{
    check_anti_hedging, CorrelationExposureMatrix, CurrencyExposureMatrix, GroupExposureEntry,
    SiblingAccountExposure,
};
pub use guard::{
    resolve_scaling_cap_micros, FuturesRiskGuardContext, FuturesRiskGuardOutcome, RiskGuard,
    RiskGuardContext, RiskGuardOutcome,
};
pub use sizing::{
    compute_futures_contracts, compute_lot_size, compute_open_position_risk_pct,
    FuturesSizingInput, SizingInput, SizingResult,
};
