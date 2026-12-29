//! Prop-firm rule profile definitions loaded from `config/prop_firms/*.toml`.

use std::fs;
use std::path::Path;

use chrono_tz::Tz;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::clock::parse_tz;
use crate::error::CoreError;
use crate::types::{Currency, ProgramType};

/// Complete, validated prop-firm rule and risk-budget configuration for an account profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropFirmProfile {
    /// Unique profile identifier (e.g., `"fundingpips_zero_25k"`).
    pub id: String,
    /// Human-readable profile name.
    pub name: String,
    /// Firm name.
    pub firm: String,
    /// Instant, 1-step, or 2-step program type.
    pub program_type: ProgramType,
    /// Account denomination currency.
    pub account_currency: Currency,
    /// Starting account balance.
    pub initial_balance: Decimal,
    /// IANA timezone defining the daily reset boundary (e.g., `"Etc/GMT-3"`).
    pub reset_timezone: String,

    /// Firm daily loss breach limit as a fraction of SOD equity/balance (e.g., `0.03`).
    pub daily_loss_limit_pct: Decimal,
    /// Daily loss fraction at which trade risk is halved (e.g., `0.012`).
    pub daily_loss_half_risk_pct: Decimal,
    /// Daily loss fraction at which new entries halt (e.g., `0.02`).
    pub daily_loss_entry_halt_pct: Decimal,
    /// Optional daily loss fraction triggering emergency flatten (e.g., `0.026`).
    pub daily_loss_flatten_pct: Decimal,

    /// Firm maximum overall drawdown limit fraction (e.g., `0.05`).
    pub max_overall_loss_pct: Decimal,
    /// Overall DD used fraction at which trade risk is halved (e.g., `0.025`).
    pub overall_dd_half_risk_pct: Decimal,
    /// Overall DD used fraction at which new entries halt (e.g., `0.04`).
    pub overall_dd_entry_halt_pct: Decimal,
    /// When `true`, trailing DD floor locks permanently at `initial_balance`.
    pub trailing_lock_at_initial: bool,

    /// Maximum single-day share of total profit allowed for payout (e.g., `0.15`).
    pub max_day_share_pct: Decimal,
    /// Target payout-window profit fraction used to size the Daily Profit Lock (e.g., `0.06`).
    pub target_payout_profit_pct: Decimal,
    /// Enables automatic daily entry pause once the consistency-safe daily profit cap is hit.
    pub daily_profit_lock_enabled: bool,

    /// Minimum number of qualifying profitable days per payout window (e.g., `7`).
    pub min_qualifying_days: u32,
    /// Minimum daily profit fraction required to count as a qualifying day (e.g., `0.0025`).
    pub min_day_profit_pct: Decimal,

    /// News blackout buffer in minutes before and after restricted high-impact events.
    pub news_buffer_minutes: i64,

    /// Default per-trade risk fraction before dynamic scaling (e.g., `0.0025`).
    pub default_risk_per_trade_pct: Decimal,
    /// Hard maximum per-trade risk fraction (e.g., `0.0035`).
    pub max_risk_per_trade_pct: Decimal,
    /// Maximum absolute net risk fraction per single currency (e.g., `0.006`).
    pub max_currency_exposure_pct: Decimal,
    /// Maximum total open risk fraction across all positions (e.g., `0.01`).
    pub max_total_open_risk_pct: Decimal,
    /// Maximum simultaneous open positions per account.
    pub max_open_positions: usize,
}

impl PropFirmProfile {
    /// Loads and validates a prop-firm profile from a TOML file.
    pub fn from_toml_file(path: &Path) -> Result<Self, CoreError> {
        let raw = fs::read_to_string(path).map_err(|err| CoreError::ConfigParse {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        let profile: Self = toml::from_str(&raw).map_err(|err| CoreError::ConfigParse {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        profile.validate()?;
        Ok(profile)
    }

    /// Parses and returns the configured reset IANA timezone.
    pub fn reset_tz(&self) -> Result<Tz, CoreError> {
        parse_tz(&self.reset_timezone)
    }

    /// Validates all drawdown ordering, risk caps, and timezone invariants.
    pub fn validate(&self) -> Result<(), CoreError> {
        let invalid = |reason: &str| CoreError::InvalidConfig {
            context: self.id.clone(),
            reason: reason.to_owned(),
        };

        if self.id.trim().is_empty() {
            return Err(invalid("id must not be empty"));
        }
        if self.initial_balance <= Decimal::ZERO {
            return Err(invalid("initial_balance must be positive"));
        }
        let _ = self.reset_tz()?;

        if !(Decimal::ZERO < self.daily_loss_half_risk_pct
            && self.daily_loss_half_risk_pct < self.daily_loss_entry_halt_pct
            && self.daily_loss_entry_halt_pct < self.daily_loss_flatten_pct
            && self.daily_loss_flatten_pct < self.daily_loss_limit_pct
            && self.daily_loss_limit_pct < Decimal::ONE)
        {
            return Err(invalid(
                "daily loss thresholds must satisfy 0 < half < halt < flatten < limit < 1",
            ));
        }
        if !(Decimal::ZERO < self.overall_dd_half_risk_pct
            && self.overall_dd_half_risk_pct < self.overall_dd_entry_halt_pct
            && self.overall_dd_entry_halt_pct < self.max_overall_loss_pct
            && self.max_overall_loss_pct < Decimal::ONE)
        {
            return Err(invalid(
                "overall DD thresholds must satisfy 0 < half < halt < max_overall < 1",
            ));
        }
        if self.max_day_share_pct <= Decimal::ZERO || self.max_day_share_pct > Decimal::ONE {
            return Err(invalid("max_day_share_pct must be in (0, 1]"));
        }
        if self.target_payout_profit_pct <= Decimal::ZERO {
            return Err(invalid("target_payout_profit_pct must be positive"));
        }
        if self.min_day_profit_pct <= Decimal::ZERO {
            return Err(invalid("min_day_profit_pct must be positive"));
        }
        if self.news_buffer_minutes < 0 {
            return Err(invalid("news_buffer_minutes must be non-negative"));
        }
        if !(Decimal::ZERO < self.default_risk_per_trade_pct
            && self.default_risk_per_trade_pct <= self.max_risk_per_trade_pct
            && self.max_risk_per_trade_pct <= self.max_currency_exposure_pct
            && self.max_currency_exposure_pct <= self.max_total_open_risk_pct)
        {
            return Err(invalid(
                "risk caps must satisfy 0 < default <= max_trade <= max_currency <= max_total",
            ));
        }
        if self.max_open_positions == 0 {
            return Err(invalid("max_open_positions must be at least 1"));
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn loads_fundingpips_zero_25k_profile() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        let profile = PropFirmProfile::from_toml_file(&path).unwrap();

        assert_eq!(profile.id, "fundingpips_zero_25k");
        assert_eq!(profile.initial_balance, dec!(25000.00));
        assert_eq!(profile.reset_timezone, "Etc/GMT-3");
        assert_eq!(profile.daily_loss_limit_pct, dec!(0.0300));
        assert_eq!(profile.max_overall_loss_pct, dec!(0.0500));
        assert_eq!(profile.max_day_share_pct, dec!(0.1500));
        assert_eq!(profile.min_qualifying_days, 7);
        assert_eq!(profile.min_day_profit_pct, dec!(0.0025));
        assert!(profile.trailing_lock_at_initial);
        assert!(profile.daily_profit_lock_enabled);
    }
}
