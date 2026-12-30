//! Realistic CME futures execution cost model: zero overnight swap, tick-based
//! spread (with instrument defaults when `tbbo` is absent), adverse slippage per
//! side, and per-side commission + exchange + NFA fees.

use pg_core::decimal::round_money;
use pg_core::FuturesInstrumentConfig;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

/// Cost model applied to every simulated futures fill.
///
/// CME futures carry **zero** overnight swap; fees are charged round-trip per
/// contract as `2 * (commission_per_side + exchange_fee_per_side + nfa_fee_per_side)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesCostModel {
    /// Adverse execution slippage in ticks per side (applied against the trader).
    pub slippage_ticks_per_side: Decimal,
    /// Multiplier for cost stress testing (e.g., `1.0` baseline, `1.5` stress test).
    pub cost_stress_mult: Decimal,
}

impl Default for FuturesCostModel {
    fn default() -> Self {
        Self {
            slippage_ticks_per_side: dec!(1),
            cost_stress_mult: dec!(1.0),
        }
    }
}

impl FuturesCostModel {
    /// Returns a `1.5x` cost-stressed copy used by the promotion gate.
    #[must_use]
    pub fn stressed_15x(&self) -> Self {
        Self {
            cost_stress_mult: dec!(1.5),
            ..self.clone()
        }
    }

    /// Computes effective spread in price units for `inst`.
    ///
    /// Falls back to `inst.default_spread_ticks` (`1` MES/MNQ, `2` MGC) when
    /// `observed_spread_ticks` is `None` or `0` (i.e., `tbbo` absent).
    #[must_use]
    pub fn spread_price(
        &self,
        inst: &FuturesInstrumentConfig,
        observed_spread_ticks: Option<u32>,
    ) -> Decimal {
        let ticks = observed_spread_ticks
            .filter(|&t| t > 0)
            .unwrap_or(inst.default_spread_ticks);
        Decimal::from(ticks) * inst.tick_size * self.cost_stress_mult
    }

    /// Computes adverse slippage in price units per side.
    #[must_use]
    pub fn slippage_price(&self, inst: &FuturesInstrumentConfig) -> Decimal {
        self.slippage_ticks_per_side * inst.tick_size * self.cost_stress_mult
    }

    /// Computes total round-trip commission + exchange + NFA fees in USD for `contracts`.
    ///
    /// Returned as a **negative** cost to match [`crate::CostModel::commission_round_trip_usd`]
    /// and [`crate::TradeRecord::net_pnl_usd`] (`gross + commission + swap`).
    #[must_use]
    pub fn round_trip_fees_usd(&self, inst: &FuturesInstrumentConfig, contracts: u32) -> Decimal {
        let raw = inst.round_trip_fees_per_contract_usd()
            * Decimal::from(contracts)
            * self.cost_stress_mult;
        round_money(-raw.abs())
    }

    /// Overnight swap for CME futures is strictly zero.
    #[must_use]
    pub const fn swap_usd(&self) -> Decimal {
        Decimal::ZERO
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use proptest::prelude::*;
    use std::path::PathBuf;

    use super::*;

    fn load_futures(symbol: &str) -> FuturesInstrumentConfig {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/futures/{symbol}.toml"));
        FuturesInstrumentConfig::from_toml_file(&p).unwrap()
    }

    #[test]
    fn default_spreads_slippage_fees_and_zero_swap_for_starter_contracts() {
        let mes = load_futures("MES");
        let mnq = load_futures("MNQ");
        let mgc = load_futures("MGC");
        let cost = FuturesCostModel::default();
        let stress = cost.stressed_15x();

        // Swap is strictly zero.
        assert_eq!(cost.swap_usd(), Decimal::ZERO);
        assert_eq!(stress.swap_usd(), Decimal::ZERO);

        // Default spread ticks when tbbo absent: 1 MES/MNQ, 2 MGC.
        assert_eq!(cost.spread_price(&mes, None), dec!(0.25));
        assert_eq!(cost.spread_price(&mnq, None), dec!(0.25));
        assert_eq!(cost.spread_price(&mgc, None), dec!(0.20));
        assert_eq!(cost.spread_price(&mes, Some(0)), dec!(0.25));
        assert_eq!(cost.spread_price(&mes, Some(3)), dec!(0.75));
        assert_eq!(stress.spread_price(&mgc, None), dec!(0.30));

        // 1 tick adverse slippage per side (1.5x stressed).
        assert_eq!(cost.slippage_price(&mes), dec!(0.25));
        assert_eq!(cost.slippage_price(&mgc), dec!(0.10));
        assert_eq!(stress.slippage_price(&mes), dec!(0.375));

        // Round-trip fees = 2 * (comm + exchange + nfa), negative USD cost.
        // MES: 2 * (0.50 + 0.00 + 0.00) = 1.00 / contract (verified Lucid schedule).
        assert_eq!(cost.round_trip_fees_usd(&mes, 1), dec!(-1.00));
        assert_eq!(cost.round_trip_fees_usd(&mes, 3), dec!(-3.00));
        assert_eq!(stress.round_trip_fees_usd(&mes, 1), dec!(-1.50));
        assert_eq!(cost.round_trip_fees_usd(&mes, 0), dec!(0.00));

        // MGC: 2 * (0.80 + 0.00 + 0.00) = 1.60 / contract (verified Lucid schedule).
        assert_eq!(cost.round_trip_fees_usd(&mgc, 2), dec!(-3.20));
        assert_eq!(stress.round_trip_fees_usd(&mgc, 1), dec!(-2.40));
    }

    proptest! {
        #[test]
        fn prop_fees_non_positive_and_stress_strictly_higher_for_nonzero_contracts(
            contracts in 1u32..50,
            observed_spread in proptest::option::of(0u32..10),
        ) {
            let mes = load_futures("MES");
            let base = FuturesCostModel::default();
            let stressed = base.stressed_15x();

            let f_base = base.round_trip_fees_usd(&mes, contracts);
            let f_stress = stressed.round_trip_fees_usd(&mes, contracts);
            prop_assert!(f_base < Decimal::ZERO);
            prop_assert!(f_stress < f_base);
            prop_assert_eq!(base.swap_usd(), Decimal::ZERO);

            let s_base = base.spread_price(&mes, observed_spread);
            let s_stress = stressed.spread_price(&mes, observed_spread);
            prop_assert!(s_base > Decimal::ZERO);
            prop_assert!(s_stress > s_base);
        }
    }
}
