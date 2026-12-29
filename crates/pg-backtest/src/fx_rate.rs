//! Exact `Decimal` quote-currency to USD conversion providers for FX crosses & JPY pairs.
//!
//! Fails closed with [`BacktestError::MissingFxRate`] whenever a required non-USD
//! quote currency has no valid positive conversion rate at the evaluation timestamp.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_core::{Currency, InstrumentConfig};
use pg_data::UtcBar;
use rust_decimal::Decimal;

use crate::engine::BacktestError;

/// Supplies exact quote-currency -> USD conversion multipliers (`1 quote = rate USD`).
pub trait QuoteToUsdProvider {
    /// Returns the USD value of 1 unit of `quote` currency at `at_utc`.
    fn quote_to_usd(
        &self,
        quote: Currency,
        at_utc: DateTime<Utc>,
    ) -> Result<Decimal, BacktestError>;
}

/// Static conversion rate table (useful for deterministic unit tests and approximations).
#[derive(Debug, Clone, Default)]
pub struct StaticQuoteRates {
    rates: BTreeMap<Currency, Decimal>,
}

impl StaticQuoteRates {
    /// Creates a new static table pre-seeded with `USD = 1`.
    #[must_use]
    pub fn new() -> Self {
        let mut rates = BTreeMap::new();
        rates.insert(Currency::USD, Decimal::ONE);
        Self { rates }
    }

    /// Inserts or updates a positive quote -> USD rate (`1 quote = rate USD`).
    pub fn insert(&mut self, currency: Currency, rate_to_usd: Decimal) -> &mut Self {
        self.rates.insert(currency, rate_to_usd);
        self
    }

    /// Convenience builder returning a USD-only rate table.
    #[must_use]
    pub fn usd_only() -> Self {
        Self::new()
    }
}

impl QuoteToUsdProvider for StaticQuoteRates {
    fn quote_to_usd(
        &self,
        quote: Currency,
        at_utc: DateTime<Utc>,
    ) -> Result<Decimal, BacktestError> {
        if quote == Currency::USD {
            return Ok(Decimal::ONE);
        }
        let Some(rate) = self.rates.get(&quote).copied() else {
            return Err(BacktestError::MissingFxRate {
                currency: quote,
                at_utc,
            });
        };
        if rate <= Decimal::ZERO {
            return Err(BacktestError::MissingFxRate {
                currency: quote,
                at_utc,
            });
        }
        Ok(rate)
    }
}

/// Time-series quote -> USD provider derived automatically from loaded bar closes.
///
/// For any pair `X/USD`, `quote_to_usd(X) = close`.
/// For any pair `USD/X`, `quote_to_usd(X) = 1 / close`.
#[derive(Debug, Clone, Default)]
pub struct BarSeriesQuoteRates {
    series: BTreeMap<Currency, Vec<(DateTime<Utc>, Decimal)>>,
}

impl BarSeriesQuoteRates {
    /// Creates an empty time-series rate provider.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a bar series to derive USD conversion rates whenever one leg is `USD`.
    pub fn register_pair(&mut self, instrument: &InstrumentConfig, bars: &[UtcBar]) {
        if instrument.base_currency == Currency::USD && instrument.quote_currency != Currency::USD {
            let entry = self.series.entry(instrument.quote_currency).or_default();
            for bar in bars {
                if bar.close > Decimal::ZERO {
                    entry.push((bar.close_time_utc(), Decimal::ONE / bar.close));
                }
            }
            entry.sort_by_key(|(ts, _)| *ts);
        } else if instrument.quote_currency == Currency::USD
            && instrument.base_currency != Currency::USD
        {
            let entry = self.series.entry(instrument.base_currency).or_default();
            for bar in bars {
                if bar.close > Decimal::ZERO {
                    entry.push((bar.close_time_utc(), bar.close));
                }
            }
            entry.sort_by_key(|(ts, _)| *ts);
        }
    }

    /// Registers an explicit fallback constant series for currencies without a USD pair loaded.
    pub fn register_static(&mut self, currency: Currency, at_utc: DateTime<Utc>, rate: Decimal) {
        if rate > Decimal::ZERO {
            let entry = self.series.entry(currency).or_default();
            entry.push((at_utc, rate));
            entry.sort_by_key(|(ts, _)| *ts);
        }
    }
}

impl QuoteToUsdProvider for BarSeriesQuoteRates {
    fn quote_to_usd(
        &self,
        quote: Currency,
        at_utc: DateTime<Utc>,
    ) -> Result<Decimal, BacktestError> {
        if quote == Currency::USD {
            return Ok(Decimal::ONE);
        }
        let Some(points) = self.series.get(&quote) else {
            return Err(BacktestError::MissingFxRate {
                currency: quote,
                at_utc,
            });
        };
        let idx = points.partition_point(|(ts, _)| *ts <= at_utc);
        let rate = if idx > 0 {
            points[idx - 1].1
        } else {
            return Err(BacktestError::MissingFxRate {
                currency: quote,
                at_utc,
            });
        };
        if rate <= Decimal::ZERO {
            return Err(BacktestError::MissingFxRate {
                currency: quote,
                at_utc,
            });
        }
        Ok(rate)
    }
}
