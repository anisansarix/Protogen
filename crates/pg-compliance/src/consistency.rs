//! Consistency cap, Daily Profit Lock, qualifying-day, and funded payout eligibility math.

use pg_core::decimal::{checked_add, checked_div, checked_mul, checked_sub, round_money};
use pg_core::{ConsistencyRule, PropFirmProfile};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::ComplianceError;
use crate::state::AccountComplianceState;

/// Complete consistency, Daily Profit Lock, and payout-eligibility snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsistencySnapshot {
    /// Current cumulative profit (`current_equity - initial_balance`).
    pub total_profit_usd: Decimal,
    /// Best single trading day profit recorded in this payout window (`>= 0`).
    pub best_day_profit_usd: Decimal,
    /// Best day share of positive total/cycle profit (`0` when disabled or profit `<= 0`).
    pub best_day_share_pct: Decimal,
    /// Target payout denominator profit (`max(target_payout_profit, total_or_cycle_profit)`).
    pub effective_target_profit_usd: Decimal,
    /// Maximum allowed single-day profit without exceeding `max_day_share_pct`.
    pub daily_profit_cap_usd: Decimal,
    /// Current reset day's profit (floating + closed).
    pub today_profit_usd: Decimal,
    /// Remaining profit room today before triggering the Daily Profit Lock.
    pub remaining_daily_profit_room_usd: Decimal,
    /// Whether the Daily Profit Lock threshold has been reached or latched today.
    pub daily_profit_locked: bool,
    /// Number of days with profit `>= min_day_profit_usd`.
    pub qualifying_days: u32,
    /// Minimum qualifying days required by the firm profile.
    pub required_qualifying_days: u32,
    /// Minimum profit USD required for a day to qualify (`>= 0.25%` on FundingPips Zero; `$150` on LucidFlex).
    pub min_day_profit_usd: Decimal,
    /// Additional profit needed so `best_day / total_profit <= max_day_share_pct`.
    pub additional_profit_for_consistency_usd: Decimal,
    /// Whether all payout conditions (profit > 0, buffer, qualifying/cycle days, consistency) are satisfied.
    pub is_payout_eligible: bool,

    /// Whether a consistency cap is active on this profile.
    #[serde(default)]
    pub consistency_enabled: bool,
    /// Account-lifetime best-day share of total positive profit (always reported alongside cycle share).
    #[serde(default)]
    pub lifetime_best_day_share_pct: Decimal,
    /// Whether the required payout balance buffer has been met.
    #[serde(default)]
    pub payout_buffer_met: bool,
    /// Trading days elapsed in the current payout cycle.
    #[serde(default)]
    pub cycle_days_elapsed: u32,
    /// Net profit accumulated in the current payout cycle.
    #[serde(default)]
    pub cycle_profit_usd: Decimal,
    /// Exact withdrawable payout amount after buffer, profit share, and payout cap.
    #[serde(default)]
    pub withdrawable_payout_usd: Decimal,
    /// Number of payout requests already recorded on this account.
    #[serde(default)]
    pub payout_count: u32,
    /// Whether the evaluation profit target has been reached.
    #[serde(default)]
    pub eval_passed: bool,
    /// Days remaining until 30-day inactivity deletion, or `None` when disabled.
    #[serde(default)]
    pub days_until_inactivity_deletion: Option<i64>,
}

/// Alias highlighting [`ConsistencySnapshot`]'s role as the unified payout-eligibility view.
pub type PayoutSnapshot = ConsistencySnapshot;

/// Evaluates consistency, Daily Profit Lock, qualifying days, and payout eligibility from the
/// single authoritative [`AccountComplianceState`].
pub fn evaluate_consistency(
    profile: &PropFirmProfile,
    state: &AccountComplianceState,
    current_equity: Decimal,
) -> Result<ConsistencySnapshot, ComplianceError> {
    let total_profit_usd = round_money(state.total_profit(profile, current_equity)?);
    let today_profit_usd = round_money(state.current_day_pnl());

    let lifetime_best_day_usd = round_money(
        state
            .daily_pnl_by_date
            .values()
            .copied()
            .fold(Decimal::ZERO, Decimal::max)
            .max(today_profit_usd),
    );
    let lifetime_best_day_share_pct = if total_profit_usd > Decimal::ZERO {
        checked_div(
            lifetime_best_day_usd,
            total_profit_usd,
            "lifetime_best_day_share_pct",
        )?
    } else {
        Decimal::ZERO
    };

    let mut cycle_daily_sum = Decimal::ZERO;
    for &pnl in state.cycle_daily_pnl.values() {
        cycle_daily_sum = checked_add(cycle_daily_sum, pnl, "cycle_daily_sum")?;
    }
    let effective_cycle_profit_usd = round_money(
        if profile.payout_rule.is_some() || !state.cycle_profit_usd.is_zero() {
            state.cycle_profit_usd
        } else {
            cycle_daily_sum
        },
    );
    let cycle_days_elapsed = u32::try_from(
        state
            .cycle_daily_pnl
            .values()
            .filter(|&&pnl| !pnl.is_zero())
            .count(),
    )
    .unwrap_or(u32::MAX);

    let uses_cycle_basis = profile
        .payout_rule
        .as_ref()
        .and_then(|pr| pr.cycle_days)
        .is_some();

    let best_day_profit_usd = if uses_cycle_basis {
        round_money(
            state
                .cycle_daily_pnl
                .values()
                .copied()
                .fold(Decimal::ZERO, Decimal::max),
        )
    } else {
        lifetime_best_day_usd
    };

    let basis_profit_usd = if uses_cycle_basis {
        effective_cycle_profit_usd
    } else {
        total_profit_usd
    };

    let (
        consistency_enabled,
        best_day_share_pct,
        effective_target_profit_usd,
        daily_profit_cap_usd,
        remaining_daily_profit_room_usd,
        daily_profit_locked,
        additional_profit_for_consistency_usd,
        consistency_ok,
    ) = match profile.effective_consistency_rule() {
        ConsistencyRule::None => (
            false,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            false,
            Decimal::ZERO,
            true,
        ),
        ConsistencyRule::MaxDayShare {
            max_day_share_pct,
            target_profit_usd,
        } => {
            let share = if basis_profit_usd > Decimal::ZERO {
                checked_div(best_day_profit_usd, basis_profit_usd, "best_day_share_pct")?
            } else {
                Decimal::ZERO
            };
            let eff_target = round_money(basis_profit_usd.max(target_profit_usd));
            let cap = round_money(checked_mul(
                eff_target,
                max_day_share_pct,
                "daily_profit_cap_usd",
            )?);
            let room = round_money(
                checked_sub(cap, today_profit_usd, "remaining_day_room")?.max(Decimal::ZERO),
            );
            let locked = profile.daily_profit_lock_enabled
                && (state.daily_profit_locked || today_profit_usd >= cap);
            let required_total = if best_day_profit_usd > Decimal::ZERO {
                checked_div(
                    best_day_profit_usd,
                    max_day_share_pct,
                    "required_total_for_best_day",
                )?
            } else {
                Decimal::ZERO
            };
            let additional = round_money(
                checked_sub(
                    required_total,
                    basis_profit_usd,
                    "additional_profit_for_consistency",
                )?
                .max(Decimal::ZERO),
            );
            (
                true,
                share,
                eff_target,
                cap,
                room,
                locked,
                additional,
                share <= max_day_share_pct,
            )
        }
    };

    let (required_qualifying_days, min_day_profit_usd) = if let Some(pr) = &profile.payout_rule {
        (pr.min_winning_days, round_money(pr.min_winning_day_usd))
    } else {
        (
            profile.min_qualifying_days,
            round_money(checked_mul(
                profile.initial_balance,
                profile.min_day_profit_pct,
                "min_day_profit_usd",
            )?),
        )
    };

    let qualifying_days = if required_qualifying_days == 0 && min_day_profit_usd.is_zero() {
        0
    } else {
        let day_ledger = if profile.payout_rule.is_some() {
            &state.cycle_daily_pnl
        } else {
            &state.daily_pnl_by_date
        };
        u32::try_from(
            day_ledger
                .values()
                .filter(|&&pnl| pnl > Decimal::ZERO && pnl >= min_day_profit_usd)
                .count(),
        )
        .unwrap_or(u32::MAX)
    };

    let (payout_buffer_met, withdrawable_payout_usd, cycle_ok) =
        if let Some(pr) = &profile.payout_rule {
            let buffer_met = total_profit_usd >= pr.payout_buffer_usd;
            let excess = checked_sub(total_profit_usd, pr.payout_buffer_usd, "payout_excess")?
                .max(Decimal::ZERO);
            let raw_withdrawable = checked_mul(excess, pr.payout_share_pct, "raw_withdrawable")?;
            let max_cap = if state.payout_count == 0 {
                pr.max_payout_first_usd
            } else {
                pr.max_payout_subsequent_usd
            };
            let withdrawable = round_money(raw_withdrawable.min(max_cap));
            let days_ok = pr.cycle_days.map_or(true, |req| cycle_days_elapsed >= req);
            let profit_ok = pr
                .cycle_profit_target_usd
                .map_or(true, |req| effective_cycle_profit_usd >= req);
            (buffer_met, withdrawable, days_ok && profit_ok)
        } else {
            (
                total_profit_usd > Decimal::ZERO,
                round_money(total_profit_usd.max(Decimal::ZERO)),
                true,
            )
        };

    let is_payout_eligible = total_profit_usd > Decimal::ZERO
        && payout_buffer_met
        && qualifying_days >= required_qualifying_days
        && cycle_ok
        && consistency_ok
        && withdrawable_payout_usd > Decimal::ZERO;

    let days_until_inactivity_deletion =
        state.days_until_inactivity_deletion(profile, state.last_trade_date);

    Ok(ConsistencySnapshot {
        total_profit_usd,
        best_day_profit_usd,
        best_day_share_pct,
        effective_target_profit_usd,
        daily_profit_cap_usd,
        today_profit_usd,
        remaining_daily_profit_room_usd,
        daily_profit_locked,
        qualifying_days,
        required_qualifying_days,
        min_day_profit_usd,
        additional_profit_for_consistency_usd,
        is_payout_eligible,
        consistency_enabled,
        lifetime_best_day_share_pct,
        payout_buffer_met,
        cycle_days_elapsed,
        cycle_profit_usd: effective_cycle_profit_usd,
        withdrawable_payout_usd,
        payout_count: state.payout_count,
        eval_passed: state.eval_passed,
        days_until_inactivity_deletion,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::{NaiveDate, TimeZone, Utc};
    use proptest::prelude::*;
    use rust_decimal_macros::dec;
    use std::path::PathBuf;

    use super::*;

    fn load_fp() -> PropFirmProfile {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        PropFirmProfile::from_toml_file(&path).unwrap()
    }

    #[test]
    fn daily_profit_lock_caps_25k_at_225_for_1500_target() {
        let profile = load_fp();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();
        let mut state = AccountComplianceState::new("fp1", &profile, t0).unwrap();

        state
            .sync_equity(&profile, dec!(25220.00), dec!(25220.00), t0)
            .unwrap();
        let s1 = evaluate_consistency(&profile, &state, dec!(25220.00)).unwrap();
        assert_eq!(s1.daily_profit_cap_usd, dec!(225.00));
        assert_eq!(s1.remaining_daily_profit_room_usd, dec!(5.00));
        assert!(!s1.daily_profit_locked);

        state
            .sync_equity(&profile, dec!(25225.00), dec!(25225.00), t0)
            .unwrap();
        let s2 = evaluate_consistency(&profile, &state, dec!(25225.00)).unwrap();
        assert_eq!(s2.remaining_daily_profit_room_usd, dec!(0.00));
        assert!(s2.daily_profit_locked);
    }

    #[test]
    fn blowout_day_computes_extra_profit_needed() {
        let profile = load_fp();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();
        let mut state = AccountComplianceState::new("fp1", &profile, t0).unwrap();
        state
            .sync_equity(&profile, dec!(25500.00), dec!(25500.00), t0)
            .unwrap();

        let snap = evaluate_consistency(&profile, &state, dec!(25500.00)).unwrap();
        // $500 / 0.15 = $3,333.33 required total -> $2,833.33 more needed
        assert_eq!(snap.additional_profit_for_consistency_usd, dec!(2833.33));
        assert!(!snap.is_payout_eligible);
    }

    #[test]
    fn seven_qualifying_days_under_15_pct_is_payout_eligible() {
        let profile = load_fp();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 22, 12, 0, 0).unwrap();
        let mut state = AccountComplianceState::new("fp1", &profile, t0).unwrap();

        // 7 days of +$200 each = $1,400 total; best day share = 200/1400 = 14.2857% <= 15%
        for day in 15..=21 {
            let d = NaiveDate::from_ymd_opt(2026, 6, day).unwrap();
            state.set_day_pnl(d, dec!(200.00)).unwrap();
        }
        state.sod_equity = dec!(26400.00);
        state
            .sync_equity(&profile, dec!(26400.00), dec!(26400.00), t0)
            .unwrap();

        let snap = evaluate_consistency(&profile, &state, dec!(26400.00)).unwrap();
        assert_eq!(snap.qualifying_days, 7);
        assert_eq!(snap.min_day_profit_usd, dec!(62.50));
        assert!(snap.best_day_share_pct <= dec!(0.15));
        assert!(snap.is_payout_eligible);
    }

    proptest! {
        #[test]
        fn prop_capped_days_always_satisfy_consistency_at_target(
            num_days in 7usize..15,
            ratios in prop::collection::vec(0i64..100i64, 7..15),
        ) {
            let profile = load_fp();
            let t0 = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).unwrap();
            let mut state = AccountComplianceState::new("fp_prop", &profile, t0).unwrap();
            let cap = profile.initial_balance * profile.target_payout_profit_pct * profile.max_day_share_pct;

            let mut total = Decimal::ZERO;
            for (idx, r) in ratios.iter().take(num_days).enumerate() {
                let pnl = (cap * Decimal::new(*r, 2)).round_dp(2);
                let d = NaiveDate::from_ymd_opt(2026, 6, (idx + 1) as u32).unwrap();
                state.set_day_pnl(d, pnl).unwrap();
                total += pnl;
            }
            let eq = profile.initial_balance + total;
            state.sod_equity = eq;
            state.sync_equity(&profile, eq, eq, t0).unwrap();

            if total >= profile.initial_balance * profile.target_payout_profit_pct {
                let snap = evaluate_consistency(&profile, &state, eq).unwrap();
                prop_assert!(snap.best_day_share_pct <= profile.max_day_share_pct);
            }
        }
    }
}
