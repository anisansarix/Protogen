//! Hard programmatic `DEMO_APPROVED` strategy promotion gate.
//!
//! Prevents weak, overfit, swap-omitted (for FX), microscalping, breached, or
//! small-sample strategies from ever receiving demo approval (fixes Quadrium
//! audit finding `AUD-H7`).

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

/// Default maximum trailing drawdown fraction cap for FX profiles (`60%` of 5% DD).
pub const FX_MAX_DD_CAP_PCT: Decimal = dec!(0.0300);

/// Default maximum trailing drawdown fraction cap for Lucid 50K futures (`60%` of 4% MLL).
pub const LUCID_FUTURES_MAX_DD_CAP_PCT: Decimal = dec!(0.0240);

fn default_true() -> bool {
    true
}

fn default_fx_max_dd_cap() -> Decimal {
    FX_MAX_DD_CAP_PCT
}

fn default_min_instruments() -> usize {
    3
}

/// Evidence submitted to [`evaluate_promotion_gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionGateInput {
    /// Strategy identifier.
    pub strategy_id: String,
    /// Number of distinct instruments tested out-of-sample.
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
    /// Worst trailing drawdown fraction observed at live risk pct.
    pub max_trailing_dd_pct: Decimal,
    /// Highest absolute return correlation vs. already-approved portfolio strategies.
    pub max_portfolio_correlation: Decimal,
    /// Whether overnight swap modeling is mandatory (`true` default for FX, `false` for futures).
    #[serde(default = "default_true")]
    pub swap_required: bool,
    /// Maximum allowed trailing DD fraction (`0.0300` FX, `0.0240` Lucid futures).
    #[serde(default = "default_fx_max_dd_cap")]
    pub max_dd_cap_pct: Decimal,
    /// Minimum distinct instruments required (`3` multi-instrument default; `1` explicit opt-in).
    #[serde(default = "default_min_instruments")]
    pub min_instruments: usize,
    /// When `true`, allows an explicit single-instrument evaluation labeled `"SINGLE_INSTRUMENT"`.
    #[serde(default)]
    pub single_instrument_only: bool,
    /// Account-lifetime net profit share from trades held `<= 5s` (must be `0.00` for promotion).
    #[serde(default)]
    pub microscalp_profit_share_pct: Decimal,
    /// Number of simulated firm-rule breaches observed (must be `0`).
    #[serde(default)]
    pub simulated_breaches: usize,
}

/// Gate verdict returned by [`evaluate_promotion_gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionGateOutcome {
    /// `true` strictly when every mandatory criterion passed.
    pub demo_approved: bool,
    /// Explicit list of failed criteria (empty when `demo_approved == true`).
    pub failures: Vec<String>,
    /// Explicit scope label (`"MULTI_INSTRUMENT"` or `"SINGLE_INSTRUMENT"`).
    #[serde(default)]
    pub verdict_label: String,
}

/// Evaluates whether a strategy satisfies every mandatory `DEMO_APPROVED` criterion.
#[must_use]
pub fn evaluate_promotion_gate(input: &PromotionGateInput) -> PromotionGateOutcome {
    let mut failures = Vec::new();
    let required_instruments = if input.single_instrument_only {
        input.min_instruments.max(1)
    } else {
        input.min_instruments.max(3)
    };
    let verdict_label = if input.single_instrument_only {
        "SINGLE_INSTRUMENT".to_owned()
    } else {
        "MULTI_INSTRUMENT".to_owned()
    };

    if input.distinct_pairs_tested < required_instruments {
        failures.push(format!(
            "distinct_pairs_tested {} < required {}",
            input.distinct_pairs_tested, required_instruments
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
    if input.swap_required && !input.swap_modeled {
        failures.push("overnight swap (incl. 3x Wednesday) was not modeled".to_owned());
    }
    if input.max_trailing_dd_pct > input.max_dd_cap_pct {
        failures.push(format!(
            "max_trailing_dd_pct {} exceeds {} safety cap",
            input.max_trailing_dd_pct, input.max_dd_cap_pct
        ));
    }
    if input.max_portfolio_correlation > dec!(0.70) {
        failures.push(format!(
            "max_portfolio_correlation {} exceeds 0.70 diversification limit",
            input.max_portfolio_correlation
        ));
    }
    if input.microscalp_profit_share_pct > Decimal::ZERO {
        failures.push(format!(
            "microscalp_profit_share_pct {} exceeds 0.00 anti-microscalping gate",
            input.microscalp_profit_share_pct
        ));
    }
    if input.simulated_breaches > 0 {
        failures.push(format!(
            "simulated_breaches {} must be 0",
            input.simulated_breaches
        ));
    }

    PromotionGateOutcome {
        demo_approved: failures.is_empty(),
        failures,
        verdict_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_fx() -> PromotionGateInput {
        PromotionGateInput {
            strategy_id: "london_pb".to_owned(),
            distinct_pairs_tested: 3,
            in_sample_pf: dec!(1.44),
            oos_trades: 184,
            oos_pf: dec!(1.36),
            cost_stress_15x_pf: dec!(1.14),
            swap_modeled: true,
            max_trailing_dd_pct: dec!(0.0245),
            max_portfolio_correlation: dec!(0.32),
            swap_required: true,
            max_dd_cap_pct: FX_MAX_DD_CAP_PCT,
            min_instruments: 3,
            single_instrument_only: false,
            microscalp_profit_share_pct: Decimal::ZERO,
            simulated_breaches: 0,
        }
    }

    #[test]
    fn rejects_weak_or_swap_omitted_strategy_and_approves_valid_one() {
        let valid = valid_fx();
        let ok = evaluate_promotion_gate(&valid);
        assert!(ok.demo_approved);
        assert_eq!(ok.verdict_label, "MULTI_INSTRUMENT");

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

    #[test]
    fn supports_futures_gate_dd_cap_single_instrument_label_microscalp_and_breaches() {
        // Multi-instrument futures: swap not required, DD cap 0.0240.
        let futures_ok = PromotionGateInput {
            strategy_id: "ny_orb_trend".to_owned(),
            distinct_pairs_tested: 3,
            swap_modeled: false,
            swap_required: false,
            max_dd_cap_pct: LUCID_FUTURES_MAX_DD_CAP_PCT,
            max_trailing_dd_pct: dec!(0.0220),
            ..valid_fx()
        };
        let out = evaluate_promotion_gate(&futures_ok);
        assert!(out.demo_approved);
        assert_eq!(out.verdict_label, "MULTI_INSTRUMENT");

        // DD > 0.0240 fails Lucid futures gate even though it would pass FX 0.0300.
        let dd_too_high = PromotionGateInput {
            max_trailing_dd_pct: dec!(0.0250),
            ..futures_ok.clone()
        };
        assert!(!evaluate_promotion_gate(&dd_too_high).demo_approved);

        // Single-instrument opt-in must explicitly label SINGLE_INSTRUMENT.
        let single_ok = PromotionGateInput {
            strategy_id: "gold_ny_pullback".to_owned(),
            distinct_pairs_tested: 1,
            min_instruments: 1,
            single_instrument_only: true,
            ..futures_ok.clone()
        };
        let single_out = evaluate_promotion_gate(&single_ok);
        assert!(single_out.demo_approved);
        assert_eq!(single_out.verdict_label, "SINGLE_INSTRUMENT");

        // Trying to lower min_instruments to 1 WITHOUT single_instrument_only MUST NOT weaken bar.
        let sneaky = PromotionGateInput {
            distinct_pairs_tested: 1,
            min_instruments: 1,
            single_instrument_only: false,
            ..futures_ok.clone()
        };
        assert!(!evaluate_promotion_gate(&sneaky).demo_approved);

        // Non-zero microscalp share and simulated breaches both fail closed.
        let bad_rules = PromotionGateInput {
            microscalp_profit_share_pct: dec!(0.05),
            simulated_breaches: 2,
            ..futures_ok
        };
        let bad_out = evaluate_promotion_gate(&bad_rules);
        assert!(!bad_out.demo_approved);
        assert_eq!(bad_out.failures.len(), 2);
    }
}
