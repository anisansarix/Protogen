//! Portfolio-first Forex & Metals risk engine: exact `rust_decimal` floor lot sizing,
//! signed net currency-exposure matrix across `USD/EUR/GBP/JPY/AUD/CAD/CHF/NZD/XAU/XAG`,
//! and fail-closed `RiskGuard` entry approval.

pub mod error;
pub mod exposure;
pub mod guard;
pub mod sizing;

pub use error::RiskError;
pub use exposure::CurrencyExposureMatrix;
pub use guard::{RiskGuard, RiskGuardContext, RiskGuardOutcome};
pub use sizing::{compute_lot_size, SizingInput, SizingResult};
