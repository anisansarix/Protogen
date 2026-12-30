//! Exact broker-spec `rust_decimal` lot sizing that always **floors** to `volume_step`.

use pg_core::decimal::{
    checked_add, checked_div, checked_mul, checked_sub, floor_to_step, round_money,
};
use pg_core::{Direction, FuturesInstrumentConfig, LiveSymbolSpec};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::RiskError;

/// Inputs required to calculate exact floored lot size from live broker specs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizingInput<'a> {
    /// Effective account equity used as the risk base.
    pub effective_equity: Decimal,
    /// Base risk fraction per trade (e.g., `0.0025`).
    pub base_risk_pct: Decimal,
    /// Hard maximum risk fraction allowed per trade (e.g., `0.0035`).
    pub max_risk_pct: Decimal,
    /// Dynamic compliance multiplier (`1.0`, `0.5`, or `0.0`).
    pub compliance_risk_multiplier: Decimal,
    /// Instrument-specific risk factor (e.g., `1.00` FX, `0.75` XAUUSD).
    pub instrument_risk_factor: Decimal,
    /// Optional per-account maximum lot cap.
    pub max_lot_cap: Decimal,
    /// Trade direction.
    pub direction: Direction,
    /// Intended entry price.
    pub entry_price: Decimal,
    /// Mandatory broker-side Stop-Loss price.
    pub stop_loss: Decimal,
    /// Live broker symbol specification.
    pub spec: &'a LiveSymbolSpec,
}

/// Result of exact floor lot sizing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizingResult {
    /// Target dollar risk budget before flooring.
    pub target_risk_usd: Decimal,
    /// Effective target risk fraction after multipliers and caps.
    pub effective_risk_pct: Decimal,
    /// Exact dollar loss per 1.00 lot at the Stop-Loss distance.
    pub loss_per_lot_usd: Decimal,
    /// Final broker-step floored lot size (`0` if skipped).
    pub final_lot_size: Decimal,
    /// Actual dollar risk of `final_lot_size` (`0.00` when skipped).
    pub actual_risk_usd: Decimal,
    /// Actual risk fraction of `effective_equity` (`0` when skipped).
    pub actual_risk_pct: Decimal,
    /// Populated when `final_lot_size == 0` explains why the trade was skipped.
    pub skip_reason: Option<String>,
}

/// Computes exact open-position risk as a fraction of `equity` from entry, stop-loss,
/// size (lots or contracts), and broker tick value.
///
/// Fails closed (`Decimal::ONE`, 100%) when a nonzero position lacks a protective Stop-Loss
/// or carries invalid tick/equity inputs.
#[must_use]
pub fn compute_open_position_risk_pct(
    direction: Direction,
    open_price: Decimal,
    stop_loss: Decimal,
    quantity: Decimal,
    tick_size: Decimal,
    tick_value: Decimal,
    equity: Decimal,
) -> Decimal {
    if quantity <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    if stop_loss <= Decimal::ZERO
        || tick_size <= Decimal::ZERO
        || tick_value <= Decimal::ZERO
        || equity <= Decimal::ZERO
    {
        return Decimal::ONE;
    }
    let dist = match direction {
        Direction::Long => (open_price - stop_loss).max(Decimal::ZERO),
        Direction::Short => (stop_loss - open_price).max(Decimal::ZERO),
    };
    if dist == Decimal::ZERO {
        return Decimal::ZERO;
    }
    let Ok(ticks) = checked_div(dist, tick_size, "open_pos_ticks") else {
        return Decimal::ONE;
    };
    let Ok(loss_per_unit) = checked_mul(ticks, tick_value, "open_pos_loss_per_unit") else {
        return Decimal::ONE;
    };
    let Ok(risk_usd) = checked_mul(loss_per_unit, quantity, "open_pos_risk_usd") else {
        return Decimal::ONE;
    };
    checked_div(risk_usd, equity, "open_pos_risk_pct").unwrap_or(Decimal::ONE)
}

/// Computes exact floored position size using live broker `tick_size`, `tick_value`,
/// `volume_min`, `volume_max`, `volume_step`, and `stops_level_points`.
pub fn compute_lot_size(input: &SizingInput<'_>) -> Result<SizingResult, RiskError> {
    input.spec.validate()?;

    if input.effective_equity <= Decimal::ZERO {
        return Err(RiskError::InvalidInput {
            field: "effective_equity",
            reason: "must be strictly positive".to_owned(),
        });
    }
    if input.base_risk_pct < Decimal::ZERO
        || input.max_risk_pct <= Decimal::ZERO
        || input.compliance_risk_multiplier < Decimal::ZERO
        || input.instrument_risk_factor <= Decimal::ZERO
        || input.max_lot_cap <= Decimal::ZERO
    {
        return Err(RiskError::InvalidInput {
            field: "risk_params",
            reason: "risk multipliers and caps must be non-negative (max caps positive)".to_owned(),
        });
    }

    // Validate SL side strictly against direction.
    let valid_sl = match input.direction {
        Direction::Long => input.stop_loss > Decimal::ZERO && input.stop_loss < input.entry_price,
        Direction::Short => input.stop_loss > input.entry_price,
    };
    if !valid_sl {
        return Err(RiskError::InvalidStopLoss {
            direction: match input.direction {
                Direction::Long => "long",
                Direction::Short => "short",
            },
            entry_price: input.entry_price.to_string(),
            stop_loss: input.stop_loss.to_string(),
        });
    }

    let sl_distance = checked_sub(input.entry_price, input.stop_loss, "sl_distance")?.abs();
    let min_stop_distance = checked_mul(
        Decimal::from(input.spec.stops_level_points),
        input.spec.tick_size,
        "min_stop_distance",
    )?;
    if sl_distance < min_stop_distance {
        return Err(RiskError::StopTooClose {
            distance: sl_distance.to_string(),
            min_distance: min_stop_distance.to_string(),
        });
    }

    let ticks_at_risk = checked_div(sl_distance, input.spec.tick_size, "ticks_at_risk")?;
    let loss_per_lot_usd = checked_mul(ticks_at_risk, input.spec.tick_value, "loss_per_lot_usd")?;
    if loss_per_lot_usd <= Decimal::ZERO {
        return Err(RiskError::InvalidInput {
            field: "loss_per_lot_usd",
            reason: "computed loss per lot must be positive".to_owned(),
        });
    }

    let scaled_risk = checked_mul(
        checked_mul(
            input.base_risk_pct,
            input.compliance_risk_multiplier,
            "risk_after_compliance",
        )?,
        input.instrument_risk_factor,
        "risk_after_instrument",
    )?;
    let effective_risk_pct = scaled_risk.min(input.max_risk_pct);
    let target_risk_usd = round_money(checked_mul(
        input.effective_equity,
        effective_risk_pct,
        "target_risk_usd",
    )?);

    if effective_risk_pct <= Decimal::ZERO {
        return Ok(SizingResult {
            target_risk_usd: Decimal::ZERO,
            effective_risk_pct: Decimal::ZERO,
            loss_per_lot_usd,
            final_lot_size: Decimal::ZERO,
            actual_risk_usd: Decimal::ZERO,
            actual_risk_pct: Decimal::ZERO,
            skip_reason: Some("effective risk multiplier is zero".to_owned()),
        });
    }

    let raw_lots = checked_div(
        checked_mul(
            input.effective_equity,
            effective_risk_pct,
            "raw_risk_budget",
        )?,
        loss_per_lot_usd,
        "raw_lots",
    )?;
    let capped_lots = raw_lots.min(input.spec.volume_max).min(input.max_lot_cap);
    let final_lot_size = floor_to_step(capped_lots, input.spec.volume_step)?;

    if final_lot_size < input.spec.volume_min {
        return Ok(SizingResult {
            target_risk_usd,
            effective_risk_pct,
            loss_per_lot_usd,
            final_lot_size: Decimal::ZERO,
            actual_risk_usd: Decimal::ZERO,
            actual_risk_pct: Decimal::ZERO,
            skip_reason: Some(format!(
                "floored lot size {final_lot_size} is below broker volume_min {}",
                input.spec.volume_min
            )),
        });
    }

    let raw_actual_risk_usd = checked_mul(final_lot_size, loss_per_lot_usd, "actual_risk_usd")?;
    let actual_risk_usd = round_money(raw_actual_risk_usd);
    let actual_risk_pct = checked_div(
        raw_actual_risk_usd,
        input.effective_equity,
        "actual_risk_pct",
    )?;

    Ok(SizingResult {
        target_risk_usd,
        effective_risk_pct,
        loss_per_lot_usd,
        final_lot_size,
        actual_risk_usd,
        actual_risk_pct,
        skip_reason: None,
    })
}

/// Inputs required to calculate exact integer futures contracts from contract specs and RT fees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesSizingInput<'a> {
    /// Effective account equity used as the risk base.
    pub effective_equity: Decimal,
    /// Base risk fraction per trade (e.g., `0.0015`).
    pub base_risk_pct: Decimal,
    /// Hard maximum risk fraction allowed per trade (e.g., `0.0025`).
    pub max_risk_pct: Decimal,
    /// Dynamic compliance multiplier (`1.0`, `0.5`, or `0.0`).
    pub compliance_risk_multiplier: Decimal,
    /// Instrument-specific risk factor (e.g., `1.00` MES, `0.75` MNQ).
    pub instrument_risk_factor: Decimal,
    /// Maximum integer contracts allowed after account and scaling-tier caps.
    pub max_contracts_cap: u32,
    /// Optional remaining daily loss limit buffer in USD.
    pub remaining_dll_room_usd: Option<Decimal>,
    /// Optional remaining overall MLL buffer in USD.
    pub remaining_mll_room_usd: Option<Decimal>,
    /// Trade direction.
    pub direction: Direction,
    /// Intended entry price.
    pub entry_price: Decimal,
    /// Mandatory broker-side Stop-Loss price.
    pub stop_loss: Decimal,
    /// Futures contract template specification (including RT fee schedule).
    pub instrument: &'a FuturesInstrumentConfig,
    /// Minimum broker stop distance in ticks.
    pub stops_level_ticks: u32,
}

/// Computes exact floored integer futures contracts including round-trip commission, exchange,
/// and NFA fees in `loss_per_lot_usd` and capping the dollar risk budget by remaining DLL/MLL room.
pub fn compute_futures_contracts(
    input: &FuturesSizingInput<'_>,
) -> Result<SizingResult, RiskError> {
    input.instrument.validate()?;

    if input.effective_equity <= Decimal::ZERO {
        return Err(RiskError::InvalidInput {
            field: "effective_equity",
            reason: "must be strictly positive".to_owned(),
        });
    }
    if input.base_risk_pct < Decimal::ZERO
        || input.max_risk_pct <= Decimal::ZERO
        || input.compliance_risk_multiplier < Decimal::ZERO
        || input.instrument_risk_factor <= Decimal::ZERO
    {
        return Err(RiskError::InvalidInput {
            field: "risk_params",
            reason: "risk multipliers and caps must be non-negative (max_risk_pct positive)"
                .to_owned(),
        });
    }

    let valid_sl = match input.direction {
        Direction::Long => input.stop_loss > Decimal::ZERO && input.stop_loss < input.entry_price,
        Direction::Short => input.stop_loss > input.entry_price,
    };
    if !valid_sl {
        return Err(RiskError::InvalidStopLoss {
            direction: match input.direction {
                Direction::Long => "long",
                Direction::Short => "short",
            },
            entry_price: input.entry_price.to_string(),
            stop_loss: input.stop_loss.to_string(),
        });
    }

    let sl_distance = checked_sub(input.entry_price, input.stop_loss, "sl_distance")?.abs();
    let min_stop_distance = checked_mul(
        Decimal::from(input.stops_level_ticks),
        input.instrument.tick_size,
        "min_stop_distance",
    )?;
    if sl_distance < min_stop_distance {
        return Err(RiskError::StopTooClose {
            distance: sl_distance.to_string(),
            min_distance: min_stop_distance.to_string(),
        });
    }

    let ticks_at_risk = checked_div(sl_distance, input.instrument.tick_size, "ticks_at_risk")?;
    let sl_loss_per_contract = checked_mul(
        ticks_at_risk,
        input.instrument.tick_value_usd,
        "sl_loss_per_contract_usd",
    )?;
    let rt_fees = input.instrument.round_trip_fees_per_contract_usd();
    let loss_per_contract_usd =
        checked_add(sl_loss_per_contract, rt_fees, "loss_per_contract_usd")?;
    if loss_per_contract_usd <= Decimal::ZERO {
        return Err(RiskError::InvalidInput {
            field: "loss_per_contract_usd",
            reason: "computed loss per contract must be positive".to_owned(),
        });
    }

    let scaled_risk = checked_mul(
        checked_mul(
            input.base_risk_pct,
            input.compliance_risk_multiplier,
            "risk_after_compliance",
        )?,
        input.instrument_risk_factor,
        "risk_after_instrument",
    )?;
    let effective_risk_pct = scaled_risk.min(input.max_risk_pct);

    if effective_risk_pct <= Decimal::ZERO {
        return Ok(skipped_result(
            Decimal::ZERO,
            Decimal::ZERO,
            loss_per_contract_usd,
            "effective risk multiplier is zero".to_owned(),
        ));
    }

    let mut raw_budget = checked_mul(
        input.effective_equity,
        effective_risk_pct,
        "raw_risk_budget",
    )?;
    if let Some(dll_room) = input.remaining_dll_room_usd {
        raw_budget = raw_budget.min(dll_room.max(Decimal::ZERO));
    }
    if let Some(mll_room) = input.remaining_mll_room_usd {
        raw_budget = raw_budget.min(mll_room.max(Decimal::ZERO));
    }
    let target_risk_usd = round_money(raw_budget);

    if raw_budget <= Decimal::ZERO {
        return Ok(skipped_result(
            Decimal::ZERO,
            effective_risk_pct,
            loss_per_contract_usd,
            "remaining DLL/MLL risk room is zero".to_owned(),
        ));
    }

    if input.max_contracts_cap == 0 {
        return Ok(skipped_result(
            target_risk_usd,
            effective_risk_pct,
            loss_per_contract_usd,
            "max_contracts_cap is zero".to_owned(),
        ));
    }

    let raw_contracts = checked_div(raw_budget, loss_per_contract_usd, "raw_contracts")?;
    let capped_contracts = raw_contracts
        .min(input.instrument.volume_max)
        .min(Decimal::from(input.max_contracts_cap));
    let final_lot_size = floor_to_step(capped_contracts, input.instrument.volume_step)?;

    if final_lot_size < input.instrument.volume_min {
        return Ok(skipped_result(
            target_risk_usd,
            effective_risk_pct,
            loss_per_contract_usd,
            format!(
                "floored contract count {final_lot_size} is below volume_min {}",
                input.instrument.volume_min
            ),
        ));
    }

    let raw_actual_risk_usd =
        checked_mul(final_lot_size, loss_per_contract_usd, "actual_risk_usd")?;
    let actual_risk_usd = round_money(raw_actual_risk_usd);
    let actual_risk_pct = checked_div(
        raw_actual_risk_usd,
        input.effective_equity,
        "actual_risk_pct",
    )?;

    Ok(SizingResult {
        target_risk_usd,
        effective_risk_pct,
        loss_per_lot_usd: loss_per_contract_usd,
        final_lot_size,
        actual_risk_usd,
        actual_risk_pct,
        skip_reason: None,
    })
}

fn skipped_result(
    target_risk_usd: Decimal,
    effective_risk_pct: Decimal,
    loss_per_lot_usd: Decimal,
    reason: String,
) -> SizingResult {
    SizingResult {
        target_risk_usd,
        effective_risk_pct,
        loss_per_lot_usd,
        final_lot_size: Decimal::ZERO,
        actual_risk_usd: Decimal::ZERO,
        actual_risk_pct: Decimal::ZERO,
        skip_reason: Some(reason),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::{TimeZone, Utc};
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    use super::*;

    fn eurusd_spec() -> LiveSymbolSpec {
        LiveSymbolSpec {
            symbol: "EURUSD".to_owned(),
            tick_size: dec!(0.00001),
            tick_value: dec!(1.00),
            contract_size: dec!(100000),
            volume_min: dec!(0.01),
            volume_max: dec!(100.00),
            volume_step: dec!(0.01),
            stops_level_points: 20,
            digits: 5,
            bid: dec!(1.08500),
            ask: dec!(1.08504),
            updated_at_utc: Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap(),
        }
    }

    #[test]
    fn floors_eurusd_lot_size_and_reports_exact_actual_risk() {
        let spec = eurusd_spec();
        // Risk budget: $25,000 * 0.0025 = $62.50
        // SL distance: 0.00200 (20 pips = 200 ticks * $1 = $200/lot)
        // Raw lots: 62.50 / 200 = 0.3125 -> floor to 0.31 lots -> actual risk $62.00
        let res = compute_lot_size(&SizingInput {
            effective_equity: dec!(25000.00),
            base_risk_pct: dec!(0.0025),
            max_risk_pct: dec!(0.0035),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: dec!(1),
            max_lot_cap: dec!(10.00),
            direction: Direction::Long,
            entry_price: dec!(1.08500),
            stop_loss: dec!(1.08300),
            spec: &spec,
        })
        .unwrap();

        assert_eq!(res.final_lot_size, dec!(0.31));
        assert_eq!(res.loss_per_lot_usd, dec!(200.00));
        assert_eq!(res.actual_risk_usd, dec!(62.00));
        assert_eq!(res.actual_risk_pct, dec!(0.00248));
        assert!(res.skip_reason.is_none());
    }

    #[test]
    fn skips_trade_with_zero_risk_when_below_volume_min() {
        let spec = eurusd_spec();
        // Huge SL (2.00000 = $200,000/lot) -> raw lot 0.00031 -> floored 0.00 < 0.01
        let res = compute_lot_size(&SizingInput {
            effective_equity: dec!(25000.00),
            base_risk_pct: dec!(0.0025),
            max_risk_pct: dec!(0.0035),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: dec!(1),
            max_lot_cap: dec!(10.00),
            direction: Direction::Long,
            entry_price: dec!(1.08500),
            stop_loss: dec!(0.08500),
            spec: &spec,
        })
        .unwrap();

        assert_eq!(res.final_lot_size, Decimal::ZERO);
        assert_eq!(res.actual_risk_usd, Decimal::ZERO);
        assert!(res.skip_reason.is_some());
    }

    #[test]
    fn rejects_wrong_side_or_too_close_sl() {
        let spec = eurusd_spec();
        assert!(matches!(
            compute_lot_size(&SizingInput {
                effective_equity: dec!(25000.00),
                base_risk_pct: dec!(0.0025),
                max_risk_pct: dec!(0.0035),
                compliance_risk_multiplier: dec!(1),
                instrument_risk_factor: dec!(1),
                max_lot_cap: dec!(10.00),
                direction: Direction::Long,
                entry_price: dec!(1.08500),
                stop_loss: dec!(1.08600),
                spec: &spec,
            }),
            Err(RiskError::InvalidStopLoss { .. })
        ));

        assert!(matches!(
            compute_lot_size(&SizingInput {
                effective_equity: dec!(25000.00),
                base_risk_pct: dec!(0.0025),
                max_risk_pct: dec!(0.0035),
                compliance_risk_multiplier: dec!(1),
                instrument_risk_factor: dec!(1),
                max_lot_cap: dec!(10.00),
                direction: Direction::Long,
                entry_price: dec!(1.08500),
                stop_loss: dec!(1.08490), // 10 points < 20 stops_level_points
                spec: &spec,
            }),
            Err(RiskError::StopTooClose { .. })
        ));
    }

    proptest! {
        #[test]
        fn prop_floored_lot_never_exceeds_budget(
            equity_dollars in 5_000i64..200_000i64,
            sl_pips in 5i64..150i64,
            half_risk in proptest::bool::ANY,
            risk_factor_pct in 50i64..101i64,
        ) {
            let spec = eurusd_spec();
            let equity = Decimal::from(equity_dollars);
            let sl_dist = Decimal::new(sl_pips, 4);
            let mult = if half_risk { dec!(0.5) } else { dec!(1) };
            let factor = Decimal::new(risk_factor_pct, 2);

            let res = compute_lot_size(&SizingInput {
                effective_equity: equity,
                base_risk_pct: dec!(0.0025),
                max_risk_pct: dec!(0.0035),
                compliance_risk_multiplier: mult,
                instrument_risk_factor: factor,
                max_lot_cap: dec!(25.00),
                direction: Direction::Long,
                entry_price: dec!(1.10000),
                stop_loss: dec!(1.10000) - sl_dist,
                spec: &spec,
            }).unwrap();

            let exact_budget = equity * res.effective_risk_pct;
            prop_assert!(res.final_lot_size * res.loss_per_lot_usd <= exact_budget);
            prop_assert_eq!(res.final_lot_size % spec.volume_step, Decimal::ZERO);
            if res.final_lot_size > Decimal::ZERO {
                prop_assert!(res.final_lot_size >= spec.volume_min);
                prop_assert!(res.final_lot_size <= spec.volume_max);
            } else {
                prop_assert_eq!(res.actual_risk_usd, Decimal::ZERO);
            }
        }
    }
}
