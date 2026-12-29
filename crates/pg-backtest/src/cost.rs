//! Realistic execution cost model: session-aware spread, adverse slippage,
//! round-trip commission, and overnight swap including **3x Wednesday swap**.

use chrono::{DateTime, Datelike, Utc, Weekday};
use pg_core::{Direction, InstrumentConfig, TradingSession};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

/// Cost model applied to every simulated fill and overnight hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostModel {
    /// Adverse execution slippage in pips per fill (applied against the trader).
    pub slippage_pips: Decimal,
    /// Spread multiplier during low-liquidity rollover hours.
    pub rollover_spread_mult: Decimal,
    /// Multiplier for cost stress testing (e.g., `1.0` baseline, `1.5` stress test).
    pub cost_stress_mult: Decimal,
    /// Whether overnight swap (incl. 3x Wednesday) is accrued.
    pub model_swap: bool,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            slippage_pips: dec!(0.3),
            rollover_spread_mult: dec!(2.5),
            cost_stress_mult: dec!(1.0),
            model_swap: true,
        }
    }
}

impl CostModel {
    /// Returns a `1.5x` cost-stressed copy used by the `DEMO_APPROVED` promotion gate.
    #[must_use]
    pub fn stressed_15x(&self) -> Self {
        Self {
            cost_stress_mult: dec!(1.5),
            ..self.clone()
        }
    }

    /// Computes effective spread in price units for the given bar and session.
    #[must_use]
    pub fn spread_price(
        &self,
        instrument: &InstrumentConfig,
        bar_spread_points: i64,
        session: TradingSession,
    ) -> Decimal {
        let base_spread = if bar_spread_points > 0 {
            Decimal::from(bar_spread_points) * instrument.tick_size
        } else {
            instrument.typical_spread_pips * instrument.pip_size
        };
        let session_mult = if session == TradingSession::Rollover {
            self.rollover_spread_mult
        } else {
            Decimal::ONE
        };
        base_spread * session_mult * self.cost_stress_mult
    }

    /// Computes adverse slippage in price units per side.
    #[must_use]
    pub fn slippage_price(&self, instrument: &InstrumentConfig) -> Decimal {
        self.slippage_pips * instrument.pip_size * self.cost_stress_mult
    }

    /// Computes total round-trip commission in USD for `lot_size`.
    #[must_use]
    pub fn commission_round_trip_usd(
        &self,
        instrument: &InstrumentConfig,
        lot_size: Decimal,
    ) -> Decimal {
        -(instrument.commission_per_lot_rt_usd * lot_size * self.cost_stress_mult).abs()
    }

    /// Computes overnight swap USD accrued when crossing a rollover date boundary.
    ///
    /// Applies **3x swap** on the instrument's triple-swap weekday (Wednesday by default).
    #[must_use]
    pub fn overnight_swap_usd(
        &self,
        instrument: &InstrumentConfig,
        direction: Direction,
        lot_size: Decimal,
        rollover_utc: DateTime<Utc>,
    ) -> Decimal {
        if !self.model_swap {
            return Decimal::ZERO;
        }
        let per_lot = match direction {
            Direction::Long => instrument.swap_long_usd_per_lot,
            Direction::Short => instrument.swap_short_usd_per_lot,
        };
        let is_triple = matches!(
            (
                instrument.triple_swap_weekday.as_str(),
                rollover_utc.weekday()
            ),
            ("Wednesday", Weekday::Wed) | ("Thursday", Weekday::Thu) | ("Friday", Weekday::Fri)
        );
        let mult = if is_triple { dec!(3) } else { Decimal::ONE };
        per_lot * lot_size * mult
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use std::path::PathBuf;

    use super::*;

    fn load_eurusd() -> InstrumentConfig {
        let p =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments/EURUSD.toml");
        InstrumentConfig::from_toml_file(&p).unwrap()
    }

    #[test]
    fn wednesday_applies_triple_swap_and_stress_scales_commission() {
        let inst = load_eurusd(); // swap_long = -6.50, comm_rt = 5.00
        let wed = Utc.with_ymd_and_hms(2026, 6, 17, 21, 0, 0).unwrap();
        let tue = Utc.with_ymd_and_hms(2026, 6, 16, 21, 0, 0).unwrap();
        let cost = CostModel::default();

        assert_eq!(
            cost.overnight_swap_usd(&inst, Direction::Long, dec!(1.00), tue),
            dec!(-6.50)
        );
        assert_eq!(
            cost.overnight_swap_usd(&inst, Direction::Long, dec!(1.00), wed),
            dec!(-19.50)
        );
        assert_eq!(
            cost.commission_round_trip_usd(&inst, dec!(1.00)),
            dec!(-5.00)
        );
        assert_eq!(
            cost.stressed_15x()
                .commission_round_trip_usd(&inst, dec!(1.00)),
            dec!(-7.50)
        );
    }
}
