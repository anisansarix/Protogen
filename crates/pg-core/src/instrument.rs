//! Instrument template definitions and live broker specification overrides.

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::types::{AssetClass, Currency};

/// Static instrument template loaded from `config/instruments/<SYMBOL>.toml`.
///
/// Live broker specs from `ProtoGenBridge.mq5` (`LiveSymbolSpec`) take precedence
/// during demo/live execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentConfig {
    /// Broker-canonical symbol name (e.g., `"EURUSD"`, `"XAUUSD"`).
    pub symbol: String,
    /// Base currency leg (long exposure on `Long` trades).
    pub base_currency: Currency,
    /// Quote currency leg (short exposure on `Long` trades).
    pub quote_currency: Currency,
    /// Forex pair or precious metal.
    pub asset_class: AssetClass,
    /// Liquidity/priority tier (`1` majors, `2` crosses, `3` metals).
    pub tier: u8,
    /// Price decimal digits (`5` FX, `3` JPY, `2` metals).
    pub digits: u8,
    /// Minimum price increment.
    pub tick_size: Decimal,
    /// Standard pip size.
    pub pip_size: Decimal,
    /// Contract size per 1.00 lot.
    pub contract_size: Decimal,
    /// Minimum tradeable volume in lots.
    pub volume_min: Decimal,
    /// Maximum tradeable volume in lots.
    pub volume_max: Decimal,
    /// Broker lot increment step.
    pub volume_step: Decimal,
    /// Instrument-specific risk multiplier (e.g., `0.75` for `XAUUSD`).
    pub default_risk_factor: Decimal,
    /// Optional per-day trade cap (e.g., `Some(1)` for `XAUUSD`).
    pub max_trades_per_day: Option<u32>,
    /// Typical spread in pips used for research templates.
    pub typical_spread_pips: Decimal,
    /// Round-trip commission per lot in USD.
    pub commission_per_lot_rt_usd: Decimal,
    /// Daily long swap in USD per lot.
    pub swap_long_usd_per_lot: Decimal,
    /// Daily short swap in USD per lot.
    pub swap_short_usd_per_lot: Decimal,
    /// Weekday on which triple swap is charged (typically `"Wednesday"`).
    pub triple_swap_weekday: String,
}

impl InstrumentConfig {
    /// Loads and validates an instrument template from a TOML file.
    pub fn from_toml_file(path: &Path) -> Result<Self, CoreError> {
        let raw = fs::read_to_string(path).map_err(|err| CoreError::ConfigParse {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        let cfg: Self = toml::from_str(&raw).map_err(|err| CoreError::ConfigParse {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates positive sizing/tick invariants.
    pub fn validate(&self) -> Result<(), CoreError> {
        let invalid = |reason: &str| CoreError::InvalidConfig {
            context: self.symbol.clone(),
            reason: reason.to_owned(),
        };

        if self.symbol.trim().is_empty() {
            return Err(invalid("symbol must not be empty"));
        }
        if self.base_currency == self.quote_currency {
            return Err(invalid("base_currency and quote_currency must differ"));
        }
        if self.tick_size <= Decimal::ZERO {
            return Err(invalid("tick_size must be positive"));
        }
        if self.pip_size <= Decimal::ZERO {
            return Err(invalid("pip_size must be positive"));
        }
        if self.contract_size <= Decimal::ZERO {
            return Err(invalid("contract_size must be positive"));
        }
        if self.volume_min <= Decimal::ZERO || self.volume_max < self.volume_min {
            return Err(invalid(
                "volume bounds must satisfy 0 < volume_min <= volume_max",
            ));
        }
        if self.volume_step <= Decimal::ZERO {
            return Err(invalid("volume_step must be positive"));
        }
        if self.default_risk_factor <= Decimal::ZERO || self.default_risk_factor > Decimal::ONE {
            return Err(invalid("default_risk_factor must be in (0, 1]"));
        }
        Ok(())
    }

    /// Returns `true` when either leg matches `currency`.
    #[must_use]
    pub fn involves_currency(&self, currency: Currency) -> bool {
        self.base_currency == currency || self.quote_currency == currency
    }
}

/// Live broker symbol specification reported by `ProtoGenBridge.mq5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSymbolSpec {
    /// Broker symbol name.
    pub symbol: String,
    /// Minimum price tick increment.
    pub tick_size: Decimal,
    /// Value of one `tick_size` move per 1.00 lot in the account currency.
    pub tick_value: Decimal,
    /// Contract size per 1.00 lot.
    pub contract_size: Decimal,
    /// Minimum allowed lot size.
    pub volume_min: Decimal,
    /// Maximum allowed lot size.
    pub volume_max: Decimal,
    /// Exact lot step increment.
    pub volume_step: Decimal,
    /// Minimum broker stop distance in points.
    pub stops_level_points: u32,
    /// Price precision digits.
    pub digits: u8,
    /// Current bid quote.
    pub bid: Decimal,
    /// Current ask quote.
    pub ask: Decimal,
    /// UTC timestamp when this spec snapshot was captured.
    pub updated_at_utc: DateTime<Utc>,
}

impl LiveSymbolSpec {
    /// Validates live broker values before permitting lot sizing or order routing.
    pub fn validate(&self) -> Result<(), CoreError> {
        let invalid = |reason: &str| CoreError::InvalidConfig {
            context: self.symbol.clone(),
            reason: reason.to_owned(),
        };

        if self.tick_size <= Decimal::ZERO || self.tick_value <= Decimal::ZERO {
            return Err(invalid("tick_size and tick_value must be positive"));
        }
        if self.volume_min <= Decimal::ZERO || self.volume_max < self.volume_min {
            return Err(invalid(
                "volume bounds must satisfy 0 < volume_min <= volume_max",
            ));
        }
        if self.volume_step <= Decimal::ZERO {
            return Err(invalid("volume_step must be positive"));
        }
        if self.bid <= Decimal::ZERO || self.ask < self.bid {
            return Err(invalid("quotes must satisfy 0 < bid <= ask"));
        }
        Ok(())
    }

    /// Returns the live spread in price units (`ask - bid`).
    #[must_use]
    pub fn spread(&self) -> Decimal {
        self.ask - self.bid
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn loads_all_bundled_instrument_templates() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments");
        let expected = [
            "EURUSD", "GBPUSD", "USDJPY", "USDCAD", "AUDUSD", "USDCHF", "EURGBP", "EURJPY",
            "GBPJPY", "AUDNZD", "XAUUSD",
        ];

        for sym in expected {
            let path = dir.join(format!("{sym}.toml"));
            let cfg = InstrumentConfig::from_toml_file(&path).unwrap();
            assert_eq!(cfg.symbol, sym);
        }
    }
}
