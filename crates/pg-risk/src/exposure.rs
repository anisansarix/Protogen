//! Portfolio net currency-exposure matrix across
//! `USD`, `EUR`, `GBP`, `JPY`, `AUD`, `CAD`, `CHF`, `NZD`, `XAU`, and `XAG`.

use std::collections::BTreeMap;

use pg_core::{Currency, Direction, OpenPosition};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Signed net risk exposure (in equity fraction units `R`) per currency.
///
/// Example: `LONG EURUSD (0.0025)` adds `+0.0025` to `EUR` and `-0.0025` to `USD`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyExposureMatrix {
    /// Net signed exposure keyed by ISO/metal currency code.
    pub net_by_currency: BTreeMap<Currency, Decimal>,
    /// Sum of absolute per-position risk fractions across open positions.
    pub total_open_risk_pct: Decimal,
    /// Number of open/pending positions included.
    pub position_count: usize,
}

impl Default for CurrencyExposureMatrix {
    fn default() -> Self {
        Self::empty()
    }
}

impl CurrencyExposureMatrix {
    /// Creates a zeroed matrix containing every supported portfolio currency.
    #[must_use]
    pub fn empty() -> Self {
        let mut net_by_currency = BTreeMap::new();
        for currency in Currency::ALL {
            net_by_currency.insert(currency, Decimal::ZERO);
        }
        Self {
            net_by_currency,
            total_open_risk_pct: Decimal::ZERO,
            position_count: 0,
        }
    }

    /// Builds a net currency-exposure matrix from all open and pending positions.
    #[must_use]
    pub fn from_positions(positions: &[OpenPosition]) -> Self {
        let mut matrix = Self::empty();
        for pos in positions {
            matrix.add_leg(
                pos.base_currency,
                pos.quote_currency,
                pos.direction,
                pos.risk_pct,
            );
        }
        matrix
    }

    /// Returns the signed net exposure for `currency` (`0` if flat).
    #[must_use]
    pub fn net(&self, currency: Currency) -> Decimal {
        self.net_by_currency
            .get(&currency)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Computes a non-mutating post-trade exposure preview after adding one position.
    #[must_use]
    pub fn with_candidate(
        &self,
        base: Currency,
        quote: Currency,
        direction: Direction,
        risk_pct: Decimal,
    ) -> Self {
        let mut next = self.clone();
        next.add_leg(base, quote, direction, risk_pct);
        next
    }

    /// Returns the maximum absolute single-currency net exposure across all currencies.
    #[must_use]
    pub fn max_abs_currency_exposure(&self) -> Decimal {
        self.net_by_currency
            .values()
            .map(|v| v.abs())
            .fold(Decimal::ZERO, Decimal::max)
    }

    fn add_leg(
        &mut self,
        base: Currency,
        quote: Currency,
        direction: Direction,
        risk_pct: Decimal,
    ) {
        let signed = match direction {
            Direction::Long => risk_pct,
            Direction::Short => -risk_pct,
        };
        let base_entry = self.net_by_currency.entry(base).or_insert(Decimal::ZERO);
        *base_entry += signed;

        let quote_entry = self.net_by_currency.entry(quote).or_insert(Decimal::ZERO);
        *quote_entry -= signed;

        self.total_open_risk_pct += risk_pct.abs();
        self.position_count += 1;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn detects_stacked_short_usd_exposure_across_fx_and_gold() {
        let positions = vec![
            OpenPosition {
                symbol: "EURUSD".to_owned(),
                base_currency: Currency::EUR,
                quote_currency: Currency::USD,
                direction: Direction::Long,
                risk_pct: dec!(0.0025),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
            OpenPosition {
                symbol: "GBPUSD".to_owned(),
                base_currency: Currency::GBP,
                quote_currency: Currency::USD,
                direction: Direction::Long,
                risk_pct: dec!(0.0025),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
            OpenPosition {
                symbol: "XAUUSD".to_owned(),
                base_currency: Currency::XAU,
                quote_currency: Currency::USD,
                direction: Direction::Long,
                risk_pct: dec!(0.0020),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
        ];

        let matrix = CurrencyExposureMatrix::from_positions(&positions);
        assert_eq!(matrix.net(Currency::EUR), dec!(0.0025));
        assert_eq!(matrix.net(Currency::GBP), dec!(0.0025));
        assert_eq!(matrix.net(Currency::XAU), dec!(0.0020));
        assert_eq!(matrix.net(Currency::USD), dec!(-0.0070));
        assert_eq!(matrix.total_open_risk_pct, dec!(0.0070));
        assert_eq!(matrix.position_count, 3);
    }

    #[test]
    fn supports_audnzd_cross_and_silver_exposure() {
        let positions = vec![
            OpenPosition {
                symbol: "AUDNZD".to_owned(),
                base_currency: Currency::AUD,
                quote_currency: Currency::NZD,
                direction: Direction::Short,
                risk_pct: dec!(0.0025),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
            OpenPosition {
                symbol: "XAGUSD".to_owned(),
                base_currency: Currency::XAG,
                quote_currency: Currency::USD,
                direction: Direction::Long,
                risk_pct: dec!(0.0020),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
        ];

        let matrix = CurrencyExposureMatrix::from_positions(&positions);
        assert_eq!(matrix.net(Currency::AUD), dec!(-0.0025));
        assert_eq!(matrix.net(Currency::NZD), dec!(0.0025));
        assert_eq!(matrix.net(Currency::XAG), dec!(0.0020));
        assert_eq!(matrix.net(Currency::USD), dec!(-0.0020));
    }

    proptest! {
        #[test]
        fn prop_signed_currency_net_always_sums_to_zero(
            risks in prop::collection::vec(1i64..50i64, 0..12),
            dirs in prop::collection::vec(proptest::bool::ANY, 0..12),
        ) {
            let pairs = [
                (Currency::EUR, Currency::USD),
                (Currency::GBP, Currency::JPY),
                (Currency::AUD, Currency::NZD),
                (Currency::USD, Currency::CAD),
                (Currency::USD, Currency::CHF),
                (Currency::XAU, Currency::USD),
                (Currency::XAG, Currency::USD),
            ];
            let mut positions = Vec::new();
            for (idx, r) in risks.iter().enumerate() {
                let (base, quote) = pairs[idx % pairs.len()];
                let direction = if dirs.get(idx).copied().unwrap_or(true) {
                    Direction::Long
                } else {
                    Direction::Short
                };
                positions.push(OpenPosition {
                    symbol: format!("{base}{quote}"),
                    base_currency: base,
                    quote_currency: quote,
                    direction,
                    risk_pct: Decimal::new(*r, 4),
                    correlation_group: None,
                    micro_equivalent_count: 0,
                });
            }

            let matrix = CurrencyExposureMatrix::from_positions(&positions);
            let net_sum: Decimal = matrix.net_by_currency.values().copied().sum();
            prop_assert_eq!(net_sum, Decimal::ZERO);
        }
    }
}
