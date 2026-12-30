//! Realistic execution cost model: session-aware spread, adverse slippage,
//! round-trip commission, and overnight swap including **3x Wednesday swap**.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};
use chrono_tz::America::New_York;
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

    /// Computes the FX rollover session date anchored to `17:00 America/New_York` (DST-aware).
    ///
    /// A position held across `17:00 ET` on Wednesday transitions to rollover session date
    /// Wednesday, triggering the 3x swap multiplier (NOT Tuesday->Wednesday `00:00 UTC`).
    #[must_use]
    pub fn fx_rollover_date_ny(utc: DateTime<Utc>) -> NaiveDate {
        let ny = utc.with_timezone(&New_York);
        (ny + Duration::hours(7)).date_naive() - Duration::days(1)
    }

    /// Computes overnight swap USD for an explicit closing NY rollover session date.
    /// Applies `cost_stress_mult` to negative (cost) swaps only, never inflating positive carry.
    #[must_use]
    pub fn overnight_swap_for_session_usd(
        &self,
        instrument: &InstrumentConfig,
        direction: Direction,
        lot_size: Decimal,
        rollover_session_date: NaiveDate,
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
                rollover_session_date.weekday()
            ),
            ("Wednesday", Weekday::Wed) | ("Thursday", Weekday::Thu) | ("Friday", Weekday::Fri)
        );
        let mult = if is_triple { dec!(3) } else { Decimal::ONE };
        let raw = per_lot * lot_size * mult;
        if raw < Decimal::ZERO {
            raw * self.cost_stress_mult
        } else {
            raw
        }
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
        self.overnight_swap_for_session_usd(
            instrument,
            direction,
            lot_size,
            rollover_utc.date_naive(),
        )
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

    #[test]
    fn fx_rollover_date_ny_charges_3x_wednesday_and_not_tuesday_utc_midnight() {
        let inst = load_eurusd();
        let cost = CostModel::default();
        // Tue 23:30 UTC (19:30 EDT) -> Wed 00:15 UTC (20:15 EDT): same NY rollover session (Tue).
        let tue_2330 = Utc.with_ymd_and_hms(2026, 6, 16, 23, 30, 0).unwrap();
        let wed_0015 = Utc.with_ymd_and_hms(2026, 6, 17, 0, 15, 0).unwrap();
        assert_eq!(
            CostModel::fx_rollover_date_ny(tue_2330),
            CostModel::fx_rollover_date_ny(wed_0015)
        );

        // Wed 20:00 UTC (16:00 EDT) -> Wed 22:00 UTC (18:00 EDT): crosses 17:00 ET Wednesday rollover -> 3x swap.
        let wed_2000 = Utc.with_ymd_and_hms(2026, 6, 17, 20, 0, 0).unwrap();
        let wed_2200 = Utc.with_ymd_and_hms(2026, 6, 17, 22, 0, 0).unwrap();
        let d_before = CostModel::fx_rollover_date_ny(wed_2000);
        let d_after = CostModel::fx_rollover_date_ny(wed_2200);
        assert!(d_after > d_before);
        assert_eq!(d_after.weekday(), Weekday::Wed);
        assert_eq!(
            cost.overnight_swap_for_session_usd(&inst, Direction::Long, dec!(1.00), d_after),
            cost.overnight_swap_for_session_usd(&inst, Direction::Long, dec!(1.00), d_before)
                * dec!(3)
        );
        // Stress multiplier scales negative swap cost (1.5x) without inflating positive swap.
        assert_eq!(
            cost.stressed_15x().overnight_swap_for_session_usd(
                &inst,
                Direction::Long,
                dec!(1.00),
                d_after
            ),
            dec!(-29.25)
        );
        assert_eq!(
            cost.stressed_15x().overnight_swap_for_session_usd(
                &inst,
                Direction::Short,
                dec!(1.00),
                d_before
            ),
            inst.swap_short_usd_per_lot
        );
    }
}
