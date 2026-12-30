//! Portfolio net currency-exposure matrix across
//! `USD`, `EUR`, `GBP`, `JPY`, `AUD`, `CAD`, `CHF`, `NZD`, `XAU`, and `XAG`.

use std::collections::BTreeMap;

use pg_core::{CorrelationGroup, Currency, Direction, OpenPosition};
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

/// Aggregated risk and micro-equivalent exposure within a single [`CorrelationGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GroupExposureEntry {
    /// Total absolute risk fraction allocated to long positions in this group.
    pub long_risk_pct: Decimal,
    /// Total absolute risk fraction allocated to short positions in this group.
    pub short_risk_pct: Decimal,
    /// Sum of long and short risk fractions in this group.
    pub total_risk_pct: Decimal,
    /// Total scaling-plan micro-equivalent contracts open in this group.
    pub micro_equivalents: u32,
    /// Number of open/pending positions in this group.
    pub position_count: usize,
}

/// Portfolio exposure matrix keyed by [`CorrelationGroup`] for futures and multi-asset checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrelationExposureMatrix {
    /// Exposure metrics keyed by correlation group.
    pub by_group: BTreeMap<CorrelationGroup, GroupExposureEntry>,
    /// Sum of absolute risk fractions across all open positions.
    pub total_open_risk_pct: Decimal,
    /// Sum of scaling-plan micro-equivalent contracts across all open positions.
    pub total_micro_equivalents: u32,
    /// Total number of open/pending positions included.
    pub position_count: usize,
}

impl Default for CorrelationExposureMatrix {
    fn default() -> Self {
        Self::empty()
    }
}

impl CorrelationExposureMatrix {
    /// Creates a zeroed matrix containing every supported correlation group.
    #[must_use]
    pub fn empty() -> Self {
        let mut by_group = BTreeMap::new();
        for group in CorrelationGroup::ALL {
            by_group.insert(group, GroupExposureEntry::default());
        }
        Self {
            by_group,
            total_open_risk_pct: Decimal::ZERO,
            total_micro_equivalents: 0,
            position_count: 0,
        }
    }

    /// Builds a correlation-group exposure matrix from open and pending positions.
    ///
    /// Legacy positions with `correlation_group == None` map `XAU`/`XAG` to
    /// [`CorrelationGroup::Metals`] and all other FX pairs to [`CorrelationGroup::FxG10`].
    #[must_use]
    pub fn from_positions(positions: &[OpenPosition]) -> Self {
        let mut matrix = Self::empty();
        for pos in positions {
            let group = position_correlation_group(pos);
            matrix.add_position(
                group,
                pos.direction,
                pos.risk_pct,
                pos.micro_equivalent_count,
            );
        }
        matrix
    }

    /// Returns the aggregated exposure entry for `g` (zeroed default if absent).
    #[must_use]
    pub fn group(&self, g: CorrelationGroup) -> GroupExposureEntry {
        self.by_group.get(&g).cloned().unwrap_or_default()
    }

    /// Returns `true` when the matrix holds any open risk opposing `candidate` in group `g`.
    #[must_use]
    pub fn has_opposing_direction(&self, g: CorrelationGroup, candidate: Direction) -> bool {
        let entry = self.group(g);
        match candidate {
            Direction::Long => entry.short_risk_pct > Decimal::ZERO,
            Direction::Short => entry.long_risk_pct > Decimal::ZERO,
        }
    }

    /// Computes a non-mutating post-trade exposure preview after adding one candidate position.
    #[must_use]
    pub fn with_candidate(
        &self,
        g: CorrelationGroup,
        direction: Direction,
        risk_pct: Decimal,
        micro_eq: u32,
    ) -> Self {
        let mut next = self.clone();
        next.add_position(g, direction, risk_pct, micro_eq);
        next
    }

    fn add_position(
        &mut self,
        group: CorrelationGroup,
        direction: Direction,
        risk_pct: Decimal,
        micro_eq: u32,
    ) {
        let abs_risk = risk_pct.abs();
        let entry = self.by_group.entry(group).or_default();
        match direction {
            Direction::Long => entry.long_risk_pct += abs_risk,
            Direction::Short => entry.short_risk_pct += abs_risk,
        }
        entry.total_risk_pct += abs_risk;
        entry.micro_equivalents = entry.micro_equivalents.saturating_add(micro_eq);
        entry.position_count += 1;

        self.total_open_risk_pct += abs_risk;
        self.total_micro_equivalents = self.total_micro_equivalents.saturating_add(micro_eq);
        self.position_count += 1;
    }
}

/// Snapshot of a sibling managed account's directional exposure for cross-account anti-hedging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiblingAccountExposure {
    /// Sibling account identifier.
    pub account_id: String,
    /// `false` when the sibling bridge is disconnected or stale.
    pub healthy: bool,
    /// Last-known open or pending directions keyed by correlation group.
    pub open_groups: BTreeMap<CorrelationGroup, Vec<Direction>>,
    /// Correlation groups whose live exposure state is unknown (fail-closed when unhealthy).
    pub unknown_exposure_groups: Vec<CorrelationGroup>,
}

/// Checks intra-account positions (including manual/external positions) and sibling accounts for
/// opposing or fail-closed unknown exposure within `group`.
///
/// Returns a non-empty list of violation reasons whenever the proposed entry must be rejected.
#[must_use]
pub fn check_anti_hedging(
    group: CorrelationGroup,
    candidate_direction: Direction,
    intra_positions: &[OpenPosition],
    sibling_accounts: &[SiblingAccountExposure],
) -> Vec<String> {
    let mut violations = Vec::new();
    let opposing = candidate_direction.opposite();

    for pos in intra_positions {
        let pos_group = position_correlation_group(pos);
        if pos_group == group && pos.direction == opposing {
            violations.push(format!(
                "anti-hedging violation: {candidate_direction:?} {group} opposes intra-account {:?} {}",
                pos.direction, pos.symbol
            ));
        }
    }

    for sibling in sibling_accounts {
        let last_dirs = sibling.open_groups.get(&group);
        if let Some(dirs) = last_dirs {
            if dirs.contains(&opposing) {
                violations.push(format!(
                    "anti-hedging violation: {candidate_direction:?} {group} opposes sibling account '{}' {opposing:?} position",
                    sibling.account_id
                ));
            }
        }

        if !sibling.healthy {
            let entirely_unknown =
                sibling.unknown_exposure_groups.is_empty() && sibling.open_groups.is_empty();
            if entirely_unknown || sibling.unknown_exposure_groups.contains(&group) {
                violations.push(format!(
                    "anti-hedging fail-closed: sibling account '{}' is disconnected/stale with unknown {group} exposure",
                    sibling.account_id
                ));
            } else if last_dirs.is_some_and(|dirs| !dirs.is_empty()) {
                violations.push(format!(
                    "anti-hedging fail-closed: sibling account '{}' is disconnected/stale with last-open {group} exposure",
                    sibling.account_id
                ));
            }
        }
    }

    violations
}

fn position_correlation_group(pos: &OpenPosition) -> CorrelationGroup {
    pos.correlation_group.unwrap_or_else(|| {
        if pos.base_currency == Currency::XAU
            || pos.quote_currency == Currency::XAU
            || pos.base_currency == Currency::XAG
            || pos.quote_currency == Currency::XAG
        {
            CorrelationGroup::Metals
        } else {
            CorrelationGroup::FxG10
        }
    })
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
