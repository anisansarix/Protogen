//! Instrument template definitions and live broker specification overrides.

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::decimal::checked_div;
use crate::error::CoreError;
use crate::types::{AssetClass, CorrelationGroup, Currency};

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

/// Static futures contract specification loaded from `config/futures/<ROOT>.toml`.
///
/// Futures do not model synthetic FX base/quote currencies; exposure and anti-hedging
/// are grouped via [`CorrelationGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesInstrumentConfig {
    /// Root contract symbol (e.g., `"MES"`, `"MNQ"`, `"MGC"`).
    pub symbol: String,
    /// Listing exchange code (e.g., `"CME"`, `"COMEX"`).
    pub exchange: String,
    /// Portfolio correlation & anti-hedging group.
    pub correlation_group: CorrelationGroup,
    /// Price display decimal digits (`2` for MES/MNQ, `1` for MGC).
    pub digits: u8,
    /// Minimum price tick increment.
    pub tick_size: Decimal,
    /// Dollar value of a one-tick move per contract.
    pub tick_value_usd: Decimal,
    /// Dollar value of a 1.0 point move per contract (`tick_value_usd / tick_size`).
    pub point_value_usd: Decimal,
    /// Minimum tradeable contracts (integer `>= 1`).
    pub volume_min: Decimal,
    /// Maximum tradeable contracts (integer `>= volume_min`).
    pub volume_max: Decimal,
    /// Contract increment step (validated integer `>= 1`).
    pub volume_step: Decimal,
    /// Scaling-plan micro-equivalent weight (`1` for micro, `10` for mini).
    pub micro_equivalent_weight: u32,
    /// Broker commission charged per contract per side in USD.
    pub commission_per_side_usd: Decimal,
    /// Exchange/clearing fee charged per contract per side in USD.
    pub exchange_fee_per_side_usd: Decimal,
    /// NFA regulatory fee charged per contract per side in USD.
    pub nfa_fee_per_side_usd: Decimal,
    /// Intraday margin requirement per contract in USD.
    pub intraday_margin_usd: Decimal,
    /// Instrument-specific risk scaling factor in `(0, 1]`.
    pub default_risk_factor: Decimal,
    /// Optional per-day trade cap for this contract.
    pub max_trades_per_day: Option<u32>,
    /// Default assumed spread in ticks when live/historical TBBO is unavailable.
    pub default_spread_ticks: u32,
    /// Active quarterly/bi-monthly contract month codes (e.g., `["H","M","U","Z"]`).
    pub contract_months: Vec<String>,
}

impl FuturesInstrumentConfig {
    /// Loads and validates a futures instrument template from a TOML file.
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

    /// Validates tick/point consistency, integer contract steps, non-negative fees, and bounds.
    pub fn validate(&self) -> Result<(), CoreError> {
        let invalid = |reason: &str| CoreError::InvalidConfig {
            context: self.symbol.clone(),
            reason: reason.to_owned(),
        };

        if self.symbol.trim().is_empty() {
            return Err(invalid("symbol must not be empty"));
        }
        if self.exchange.trim().is_empty() {
            return Err(invalid("exchange must not be empty"));
        }
        if self.tick_size <= Decimal::ZERO {
            return Err(invalid("tick_size must be positive"));
        }
        if self.tick_value_usd <= Decimal::ZERO {
            return Err(invalid("tick_value_usd must be positive"));
        }
        if self.point_value_usd <= Decimal::ZERO {
            return Err(invalid("point_value_usd must be positive"));
        }
        let expected_point_value = checked_div(
            self.tick_value_usd,
            self.tick_size,
            "futures_point_value_validation",
        )?;
        if expected_point_value != self.point_value_usd {
            return Err(invalid(
                "point_value_usd must equal tick_value_usd / tick_size",
            ));
        }
        if self.volume_step < Decimal::ONE || !self.volume_step.fract().is_zero() {
            return Err(invalid("volume_step must be an integer >= 1"));
        }
        if self.volume_min < Decimal::ONE || !self.volume_min.fract().is_zero() {
            return Err(invalid("volume_min must be an integer >= 1"));
        }
        if self.volume_max < self.volume_min || !self.volume_max.fract().is_zero() {
            return Err(invalid("volume_max must be an integer >= volume_min"));
        }
        if self.micro_equivalent_weight == 0 {
            return Err(invalid("micro_equivalent_weight must be >= 1"));
        }
        if self.commission_per_side_usd < Decimal::ZERO
            || self.exchange_fee_per_side_usd < Decimal::ZERO
            || self.nfa_fee_per_side_usd < Decimal::ZERO
        {
            return Err(invalid("per-side fees must be non-negative"));
        }
        if self.intraday_margin_usd <= Decimal::ZERO {
            return Err(invalid("intraday_margin_usd must be positive"));
        }
        if self.default_risk_factor <= Decimal::ZERO || self.default_risk_factor > Decimal::ONE {
            return Err(invalid("default_risk_factor must be in (0, 1]"));
        }
        if self.contract_months.is_empty()
            || self.contract_months.iter().any(|m| m.trim().is_empty())
        {
            return Err(invalid("contract_months must be non-empty valid codes"));
        }
        Ok(())
    }

    /// Returns total round-trip fees per contract in USD (`2 * (commission + exchange + NFA)`).
    #[must_use]
    pub fn round_trip_fees_per_contract_usd(&self) -> Decimal {
        let per_side = self
            .commission_per_side_usd
            .saturating_add(self.exchange_fee_per_side_usd)
            .saturating_add(self.nfa_fee_per_side_usd);
        per_side.saturating_mul(Decimal::from(2))
    }
}

/// Tagged instrument specification covering both spot FX/metals and CME futures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstrumentSpec {
    /// Spot FX pair or spot precious metal CFD.
    Fx(InstrumentConfig),
    /// Exchange-traded futures contract.
    Futures(FuturesInstrumentConfig),
}

impl InstrumentSpec {
    /// Returns the canonical instrument symbol or futures root.
    #[must_use]
    pub fn symbol(&self) -> &str {
        match self {
            Self::Fx(cfg) => &cfg.symbol,
            Self::Futures(cfg) => &cfg.symbol,
        }
    }

    /// Returns the asset class.
    #[must_use]
    pub fn asset_class(&self) -> AssetClass {
        match self {
            Self::Fx(cfg) => cfg.asset_class,
            Self::Futures(_) => AssetClass::Futures,
        }
    }

    /// Maps the instrument to its [`CorrelationGroup`].
    ///
    /// Spot FX pairs containing `XAU` or `XAG` map to [`CorrelationGroup::Metals`];
    /// all other FX pairs map to [`CorrelationGroup::FxG10`].
    #[must_use]
    pub fn correlation_group(&self) -> CorrelationGroup {
        match self {
            Self::Fx(cfg) => {
                if cfg.involves_currency(Currency::XAU) || cfg.involves_currency(Currency::XAG) {
                    CorrelationGroup::Metals
                } else {
                    CorrelationGroup::FxG10
                }
            }
            Self::Futures(cfg) => cfg.correlation_group,
        }
    }

    /// Returns the instrument risk-scaling factor in `(0, 1]`.
    #[must_use]
    pub fn default_risk_factor(&self) -> Decimal {
        match self {
            Self::Fx(cfg) => cfg.default_risk_factor,
            Self::Futures(cfg) => cfg.default_risk_factor,
        }
    }

    /// Returns the optional maximum trades per trading day.
    #[must_use]
    pub fn max_trades_per_day(&self) -> Option<u32> {
        match self {
            Self::Fx(cfg) => cfg.max_trades_per_day,
            Self::Futures(cfg) => cfg.max_trades_per_day,
        }
    }

    /// Returns the minimum price increment.
    #[must_use]
    pub fn tick_size(&self) -> Decimal {
        match self {
            Self::Fx(cfg) => cfg.tick_size,
            Self::Futures(cfg) => cfg.tick_size,
        }
    }

    /// Returns the lot / contract volume increment step.
    #[must_use]
    pub fn volume_step(&self) -> Decimal {
        match self {
            Self::Fx(cfg) => cfg.volume_step,
            Self::Futures(cfg) => cfg.volume_step,
        }
    }

    /// Returns the scaling-plan micro-equivalent weight for futures, or `None` for FX.
    #[must_use]
    pub fn micro_equivalent_weight(&self) -> Option<u32> {
        match self {
            Self::Fx(_) => None,
            Self::Futures(cfg) => Some(cfg.micro_equivalent_weight),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use rust_decimal_macros::dec;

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

    #[test]
    fn loads_all_bundled_futures_templates() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures");

        let mes = FuturesInstrumentConfig::from_toml_file(&dir.join("MES.toml")).unwrap();
        assert_eq!(mes.symbol, "MES");
        assert_eq!(mes.exchange, "CME");
        assert_eq!(mes.correlation_group, CorrelationGroup::UsEquityIndex);
        assert_eq!(mes.tick_size, dec!(0.25));
        assert_eq!(mes.tick_value_usd, dec!(1.25));
        assert_eq!(mes.point_value_usd, dec!(5.00));
        assert_eq!(mes.volume_step, dec!(1));
        assert_eq!(mes.micro_equivalent_weight, 1);
        assert_eq!(mes.default_spread_ticks, 1);
        assert_eq!(mes.round_trip_fees_per_contract_usd(), dec!(1.00));

        let mnq = FuturesInstrumentConfig::from_toml_file(&dir.join("MNQ.toml")).unwrap();
        assert_eq!(mnq.symbol, "MNQ");
        assert_eq!(mnq.correlation_group, CorrelationGroup::UsEquityIndex);
        assert_eq!(mnq.point_value_usd, dec!(2.00));
        assert_eq!(mnq.default_risk_factor, dec!(0.75));
        assert_eq!(mnq.round_trip_fees_per_contract_usd(), dec!(1.00));

        let mgc = FuturesInstrumentConfig::from_toml_file(&dir.join("MGC.toml")).unwrap();
        assert_eq!(mgc.symbol, "MGC");
        assert_eq!(mgc.exchange, "COMEX");
        assert_eq!(mgc.correlation_group, CorrelationGroup::Metals);
        assert_eq!(mgc.digits, 1);
        assert_eq!(mgc.point_value_usd, dec!(10.00));
        assert_eq!(mgc.default_spread_ticks, 2);
        assert_eq!(mgc.round_trip_fees_per_contract_usd(), dec!(1.60));
    }

    #[test]
    fn futures_validation_rejects_mismatched_point_value_and_fractional_step() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures");
        let base = FuturesInstrumentConfig::from_toml_file(&dir.join("MES.toml")).unwrap();

        let mut bad_point = base.clone();
        bad_point.point_value_usd = dec!(6.00);
        assert!(bad_point.validate().is_err());

        let mut bad_step = base.clone();
        bad_step.volume_step = dec!(0.5);
        assert!(bad_step.validate().is_err());

        let mut zero_step = base.clone();
        zero_step.volume_step = dec!(0);
        assert!(zero_step.validate().is_err());

        let mut neg_fee = base.clone();
        neg_fee.commission_per_side_usd = dec!(-0.10);
        assert!(neg_fee.validate().is_err());

        let mut zero_weight = base;
        zero_weight.micro_equivalent_weight = 0;
        assert!(zero_weight.validate().is_err());
    }

    #[test]
    fn instrument_spec_maps_fx_and_futures_without_fake_currencies() {
        let fx_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments");
        let fut_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures");

        let eurusd = InstrumentSpec::Fx(
            InstrumentConfig::from_toml_file(&fx_dir.join("EURUSD.toml")).unwrap(),
        );
        assert_eq!(eurusd.symbol(), "EURUSD");
        assert_eq!(eurusd.asset_class(), AssetClass::Forex);
        assert_eq!(eurusd.correlation_group(), CorrelationGroup::FxG10);
        assert_eq!(eurusd.micro_equivalent_weight(), None);

        let xauusd = InstrumentSpec::Fx(
            InstrumentConfig::from_toml_file(&fx_dir.join("XAUUSD.toml")).unwrap(),
        );
        assert_eq!(xauusd.correlation_group(), CorrelationGroup::Metals);

        let mes = InstrumentSpec::Futures(
            FuturesInstrumentConfig::from_toml_file(&fut_dir.join("MES.toml")).unwrap(),
        );
        assert_eq!(mes.symbol(), "MES");
        assert_eq!(mes.asset_class(), AssetClass::Futures);
        assert_eq!(mes.correlation_group(), CorrelationGroup::UsEquityIndex);
        assert_eq!(mes.volume_step(), dec!(1));
        assert_eq!(mes.tick_size(), dec!(0.25));
        assert_eq!(mes.micro_equivalent_weight(), Some(1));
        assert_eq!(mes.max_trades_per_day(), Some(2));
        assert_eq!(mes.default_risk_factor(), dec!(1.00));
    }
}
