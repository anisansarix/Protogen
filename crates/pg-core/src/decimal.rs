//! Exact `Decimal` arithmetic helpers used across compliance, risk, and sizing.

use rust_decimal::{Decimal, RoundingStrategy};

use crate::error::CoreError;

/// Checked decimal addition returning a typed [`CoreError::DecimalOverflow`].
pub fn checked_add(lhs: Decimal, rhs: Decimal, op: &'static str) -> Result<Decimal, CoreError> {
    lhs.checked_add(rhs)
        .ok_or(CoreError::DecimalOverflow { op })
}

/// Checked decimal subtraction returning a typed [`CoreError::DecimalOverflow`].
pub fn checked_sub(lhs: Decimal, rhs: Decimal, op: &'static str) -> Result<Decimal, CoreError> {
    lhs.checked_sub(rhs)
        .ok_or(CoreError::DecimalOverflow { op })
}

/// Checked decimal multiplication returning a typed [`CoreError::DecimalOverflow`].
pub fn checked_mul(lhs: Decimal, rhs: Decimal, op: &'static str) -> Result<Decimal, CoreError> {
    lhs.checked_mul(rhs)
        .ok_or(CoreError::DecimalOverflow { op })
}

/// Checked decimal division returning typed zero/overflow errors.
pub fn checked_div(lhs: Decimal, rhs: Decimal, op: &'static str) -> Result<Decimal, CoreError> {
    if rhs.is_zero() {
        return Err(CoreError::DivisionByZero { op });
    }
    lhs.checked_div(rhs)
        .ok_or(CoreError::DecimalOverflow { op })
}

/// Floors a non-negative `value` down to the nearest exact multiple of a strictly positive `step`.
///
/// Guarantees `result <= value` and `result + step > value` (when `result + step` fits in
/// `Decimal`), guarding against repeating-decimal rounding at the 29th significant digit.
pub fn floor_to_step(value: Decimal, step: Decimal) -> Result<Decimal, CoreError> {
    if step <= Decimal::ZERO {
        return Err(CoreError::NonPositiveValue {
            name: "step",
            value: step.to_string(),
        });
    }
    if value <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }

    let mut steps = checked_div(value, step, "floor_to_step_div")?.floor();

    // Guard against repeating-decimal quotient rounding up at the last digit.
    while steps > Decimal::ZERO {
        match steps.checked_mul(step) {
            Some(product) if product <= value => break,
            _ => steps = checked_sub(steps, Decimal::ONE, "floor_to_step_dec")?,
        }
    }

    // Guard against quotient rounding down by 1 step.
    loop {
        let next_steps = checked_add(steps, Decimal::ONE, "floor_to_step_inc")?;
        match next_steps.checked_mul(step) {
            Some(product) if product <= value => steps = next_steps,
            _ => break,
        }
    }

    checked_mul(steps, step, "floor_to_step_mul")
}

/// Rounds a monetary amount to 2 decimal places using banker's rounding (`MidpointNearestEven`).
#[must_use]
pub fn round_money(amount: Decimal) -> Decimal {
    amount.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn floor_to_step_exact_and_fractional() {
        assert_eq!(floor_to_step(dec!(0.379), dec!(0.01)).unwrap(), dec!(0.37));
        assert_eq!(floor_to_step(dec!(0.30), dec!(0.01)).unwrap(), dec!(0.30));
        assert_eq!(floor_to_step(dec!(0.30), dec!(0.05)).unwrap(), dec!(0.30));
        assert_eq!(floor_to_step(dec!(0.34), dec!(0.05)).unwrap(), dec!(0.30));
        assert_eq!(floor_to_step(dec!(0.009), dec!(0.01)).unwrap(), dec!(0));
        assert_eq!(floor_to_step(dec!(-0.5), dec!(0.01)).unwrap(), dec!(0));
        assert!(floor_to_step(dec!(1.0), dec!(0)).is_err());
        assert!(floor_to_step(dec!(1.0), dec!(-0.01)).is_err());
    }

    #[test]
    fn checked_div_rejects_zero() {
        assert_eq!(
            checked_div(dec!(10), dec!(0), "test"),
            Err(CoreError::DivisionByZero { op: "test" })
        );
    }

    proptest! {
        #[test]
        fn prop_floor_to_step_never_overshoots(
            val_cents in 0i64..1_000_000,
            step_cents in 1i64..500
        ) {
            let value = Decimal::new(val_cents, 3);
            let step = Decimal::new(step_cents, 3);
            let floored = floor_to_step(value, step).unwrap();
            prop_assert!(floored <= value);
            prop_assert!(floored >= Decimal::ZERO);
            prop_assert!(floored + step > value);
            let remainder = floored % step;
            prop_assert_eq!(remainder, Decimal::ZERO);
        }
    }
}
