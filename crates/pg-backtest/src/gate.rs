//! Hard programmatic `DEMO_APPROVED` strategy promotion gate.
//!
//! Prevents weak, overfit, swap-omitted, or small-sample strategies from ever receiving
//! demo approval (fixes Quadrium audit finding `AUD-H7`).

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

/// Evidence submitted to [`evaluate_promotion_gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionGateInput {
    /// Strategy identifier.
    pub strategy_id: String,
    /// Number of distinct FX/Metals pairs tested out-of-sample.
    pub distinct_pairs_tested: usize,
    /// In-sample profit factor (must be `> 1.0`).
    pub in_sample_pf: Decimal,
    /// Untouched walk-forward OOS trade count (must be `>= 150`).
    pub oos_trades: usize,
    /// Untouched walk-forward OOS profit factor (must be `>= 1.25`).
    pub oos_pf: Decimal,
    /// OOS profit factor at `1.5x` spread/slippage/commission stress (must be `> 1.05`).
    pub cost_stress_15x_pf: Decimal,
    /// Confirms overnight swap (incl. 3x Wednesday) was modeled.
    pub swap_modeled: bool,
    /// Worst trailing drawdown fraction observed at live risk pct (must be `<= 0.0300`).
    pub max_trailing_dd_pct: Decimal,
    /// Highest absolute return correlation vs. already-approved portfolio strategies.
    pub max_portfolio_correlation: Decimal,
}

/// Gate verdict returned by [`evaluate_promotion_gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionGateOutcome {
    /// `true` strictly when every mandatory criterion passed.
    pub demo_approved: bool,
    /// Explicit list of failed criteria (empty when `demo_approved == true`).
    pub failures: Vec<String>,
}

/// Evaluates whether a strategy satisfies every mandatory `DEMO_APPROVED` criterion.
#[must_use]
pub fn evaluate_promotion_gate(input: &PromotionGateInput) -> PromotionGateOutcome {
    let mut failures = Vec::new();

    if input.distinct_pairs_tested < 3 {
        failures.push(format!(
            "distinct_pairs_tested {} < required 3",
            input.distinct_pairs_tested
        ));
    }
    if input.oos_trades < 150 {
        failures.push(format!("oos_trades {} < required 150", input.oos_trades));
    }
    if input.in_sample_pf <= dec!(1.00) {
        failures.push(format!(
            "in_sample_pf {} must be > 1.00",
            input.in_sample_pf
        ));
    }
    if input.oos_pf < dec!(1.25) {
        failures.push(format!("oos_pf {} < required 1.25", input.oos_pf));
    }
    if input.cost_stress_15x_pf <= dec!(1.05) {
        failures.push(format!(
            "cost_stress_15x_pf {} must be > 1.05",
            input.cost_stress_15x_pf
        ));
    }
    if !input.swap_modeled {
        failures.push("overnight swap (incl. 3x Wednesday) was not modeled".to_owned());
    }
    if input.max_trailing_dd_pct > dec!(0.0300) {
        failures.push(format!(
            "max_trailing_dd_pct {} exceeds 0.0300 safety cap",
            input.max_trailing_dd_pct
        ));
    }
    if input.max_portfolio_correlation > dec!(0.70) {
        failures.push(format!(
            "max_portfolio_correlation {} exceeds 0.70 diversification limit",
            input.max_portfolio_correlation
        ));
    }

    PromotionGateOutcome {
        demo_approved: failures.is_empty(),
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_weak_or_swap_omitted_strategy_and_approves_valid_one() {
        let valid = PromotionGateInput {
            strategy_id: "london_pb".to_owned(),
            distinct_pairs_tested: 3,
            in_sample_pf: dec!(1.44),
            oos_trades: 184,
            oos_pf: dec!(1.36),
            cost_stress_15x_pf: dec!(1.14),
            swap_modeled: true,
            max_trailing_dd_pct: dec!(0.0245),
            max_portfolio_correlation: dec!(0.32),
        };
        assert!(evaluate_promotion_gate(&valid).demo_approved);

        let bad = PromotionGateInput {
            oos_trades: 94,
            swap_modeled: false,
            cost_stress_15x_pf: dec!(0.98),
            max_trailing_dd_pct: dec!(0.0410),
            ..valid
        };
        let out = evaluate_promotion_gate(&bad);
        assert!(!out.demo_approved);
        assert_eq!(out.failures.len(), 4);
    }
}
