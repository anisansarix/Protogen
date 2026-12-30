//! Deterministic pure-Rust Monte Carlo Instant-Funding survival simulator.
//!
//! Uses a SplitMix64 PRNG and exact `rust_decimal::Decimal` math (zero floats,
//! zero extra dependencies) to estimate probability of reaching the firm payout
//! target before breaching the trailing drawdown limit.

use pg_core::{ConsistencyRule, DailyLossKind, PropFirmProfile, TrailingLockMode};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

/// Configuration for [`simulate_prop_survival`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonteCarloConfig {
    /// Number of independent simulated account paths.
    pub simulations: usize,
    /// Fixed deterministic PRNG seed.
    pub seed: u64,
    /// Maximum trading trades per simulated path before marking timeout.
    pub max_trades_per_sim: usize,
    /// Risk per trade as a fraction of equity (e.g., `0.0025` = 0.25%).
    pub risk_per_trade_pct: Decimal,
}

impl Default for MonteCarloConfig {
    fn default() -> Self {
        Self {
            simulations: 1000,
            seed: 42,
            max_trades_per_sim: 500,
            risk_per_trade_pct: dec!(0.0025),
        }
    }
}

/// Summary outcome of an Instant-Funding survival simulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonteCarloResult {
    /// Total simulations executed.
    pub simulations: usize,
    /// Fraction `[0, 1]` of paths hitting payout target before breaching DD.
    pub payout_survival_pct: Decimal,
    /// Fraction `[0, 1]` of paths breaching overall trailing DD limit.
    pub breach_pct: Decimal,
    /// Fraction `[0, 1]` of paths neither breaching nor reaching target within limit.
    pub timeout_pct: Decimal,
    /// Median trade count to reach payout across surviving paths.
    pub median_trades_to_payout: Option<usize>,
    /// 95th percentile maximum trailing drawdown fraction across all paths.
    pub p95_max_dd_pct: Decimal,
    /// Worst consecutive losing-trade streak observed across all paths.
    pub worst_losing_streak: usize,
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_index(&mut self, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        (self.next_u64() as usize) % len
    }
}

/// Runs a deterministic bootstrap Monte Carlo simulation over historical R-multiples,
/// applying the firm's trailing-lock drawdown floor and payout target.
#[must_use]
pub fn simulate_prop_survival(
    trade_r_multiples: &[Decimal],
    profile: &PropFirmProfile,
    cfg: &MonteCarloConfig,
) -> MonteCarloResult {
    if trade_r_multiples.is_empty() || cfg.simulations == 0 {
        return MonteCarloResult {
            simulations: 0,
            payout_survival_pct: Decimal::ZERO,
            breach_pct: Decimal::ZERO,
            timeout_pct: Decimal::ONE,
            median_trades_to_payout: None,
            p95_max_dd_pct: Decimal::ZERO,
            worst_losing_streak: 0,
        };
    }

    let mut rng = SplitMix64(cfg.seed);
    let initial = profile.initial_balance;
    let max_dd_usd = initial * profile.max_overall_loss_pct;
    let payout_target_usd = initial * profile.target_payout_profit_pct;
    let min_day_profit_usd = initial * profile.min_day_profit_pct;
    let max_day_profit_usd = if profile.daily_profit_lock_enabled {
        (payout_target_usd * profile.max_day_share_pct).max(min_day_profit_usd)
    } else {
        payout_target_usd
    };

    let daily_loss_limit_usd = profile.effective_daily_loss_limit_usd(initial);
    let block_len = if trade_r_multiples.len() >= 10 { 5 } else { 1 };

    let mut passed = 0usize;
    let mut breached = 0usize;
    let mut timed_out = 0usize;
    let mut trades_to_payout: Vec<usize> = Vec::new();
    let mut max_dds: Vec<Decimal> = Vec::with_capacity(cfg.simulations);
    let mut worst_losing_streak = 0usize;

    for _ in 0..cfg.simulations {
        let mut equity = initial;
        let mut hwm = initial;
        let mut trailing_locked = false;
        let mut sim_max_dd = Decimal::ZERO;
        let mut losing_streak = 0usize;
        let mut qualifying_days = 0u32;
        let mut day_pnl = Decimal::ZERO;
        let mut trades_today = 0usize;
        let mut outcome: Option<bool> = None;
        let mut block_start = 0usize;
        let mut block_pos = block_len;

        for step in 1..=cfg.max_trades_per_sim {
            if block_pos >= block_len {
                block_start = rng.next_index(trade_r_multiples.len());
                block_pos = 0;
            }
            let r = trade_r_multiples[(block_start + block_pos) % trade_r_multiples.len()];
            block_pos += 1;
            let risk_usd = equity * cfg.risk_per_trade_pct;
            let mut pnl = r * risk_usd;

            if profile.daily_profit_lock_enabled && day_pnl + pnl > max_day_profit_usd {
                pnl = (max_day_profit_usd - day_pnl).max(Decimal::ZERO);
            }

            equity += pnl;
            day_pnl += pnl;
            trades_today += 1;

            if pnl < Decimal::ZERO {
                losing_streak += 1;
                if losing_streak > worst_losing_streak {
                    worst_losing_streak = losing_streak;
                }
            } else {
                losing_streak = 0;
            }

            if equity > hwm {
                hwm = equity;
                if profile.trailing_lock_at_initial && hwm >= initial + max_dd_usd {
                    trailing_locked = true;
                }
            }
            let floor = if trailing_locked {
                initial
            } else {
                hwm - max_dd_usd
            };
            let dd_pct = if initial > Decimal::ZERO {
                ((hwm - equity).max(Decimal::ZERO) / initial).round_dp(4)
            } else {
                Decimal::ZERO
            };
            if dd_pct > sim_max_dd {
                sim_max_dd = dd_pct;
            }

            if equity <= floor || day_pnl <= -daily_loss_limit_usd {
                outcome = Some(false);
                break;
            }

            // Approximate 2 trades per trading day for qualifying-day pacing.
            if trades_today >= 2 {
                if day_pnl >= min_day_profit_usd {
                    qualifying_days += 1;
                }
                day_pnl = Decimal::ZERO;
                trades_today = 0;
            }

            if equity - initial >= payout_target_usd
                && qualifying_days >= profile.min_qualifying_days
            {
                trades_to_payout.push(step);
                outcome = Some(true);
                break;
            }
        }

        max_dds.push(sim_max_dd);
        match outcome {
            Some(true) => passed += 1,
            Some(false) => breached += 1,
            None => timed_out += 1,
        }
    }

    let total = Decimal::from(cfg.simulations);
    let payout_survival_pct = (Decimal::from(passed) / total).round_dp(4);
    let breach_pct = (Decimal::from(breached) / total).round_dp(4);
    let timeout_pct = (Decimal::from(timed_out) / total).round_dp(4);

    trades_to_payout.sort_unstable();
    let median_trades_to_payout = if trades_to_payout.is_empty() {
        None
    } else {
        Some(trades_to_payout[trades_to_payout.len() / 2])
    };

    max_dds.sort();
    let p95_idx = ((max_dds.len().saturating_sub(1)) * 95) / 100;
    let p95_max_dd_pct = max_dds[p95_idx];

    MonteCarloResult {
        simulations: cfg.simulations,
        payout_survival_pct,
        breach_pct,
        timeout_pct,
        median_trades_to_payout,
        p95_max_dd_pct,
        worst_losing_streak,
    }
}

/// Runs a deterministic bootstrap Monte Carlo survival simulation enforcing Lucid CME futures rules:
/// - EOD trailing MLL (`eod_balance_hwm` advances strictly at end of day, never intraday)
/// - Soft Daily Loss Limit pause (halts remainder of day without breaching unless MLL is hit)
/// - Dynamic LucidScale DLL (`max(base_dll, (eod_hwm - trigger) * peak_above_pct)`)
/// - Optional consistency rule (`ConsistencyRule::MaxDayShare` daily cap & check)
/// - Eval target (`profit_target_usd`) or Funded payout rules:
///   - LucidFlex Funded: `5` winning days `>= $150`, `$50,100` MLL lock on payout request
///   - LucidPro Funded: `$2,100` buffer, `3`-day `$500` cycle, `40%` consistency
#[must_use]
pub fn simulate_lucid_survival(
    trade_r_multiples: &[Decimal],
    profile: &PropFirmProfile,
    cfg: &MonteCarloConfig,
) -> MonteCarloResult {
    const TRADES_PER_DAY: usize = 2;

    if trade_r_multiples.is_empty() || cfg.simulations == 0 {
        return MonteCarloResult {
            simulations: 0,
            payout_survival_pct: Decimal::ZERO,
            breach_pct: Decimal::ZERO,
            timeout_pct: Decimal::ONE,
            median_trades_to_payout: None,
            p95_max_dd_pct: Decimal::ZERO,
            worst_losing_streak: 0,
        };
    }

    let mut rng = SplitMix64(cfg.seed);
    let initial = profile.initial_balance;
    let max_mll_usd = profile.effective_max_overall_loss_usd();
    let consistency = profile.effective_consistency_rule();
    let min_winning_day_usd = profile.payout_rule.as_ref().map_or_else(
        || initial * profile.min_day_profit_pct,
        |pr| pr.min_winning_day_usd,
    );
    let uses_cycle_basis = profile
        .payout_rule
        .as_ref()
        .and_then(|pr| pr.cycle_days)
        .is_some();

    let block_len = if trade_r_multiples.len() >= 10 { 5 } else { 1 };
    let mut passed = 0usize;
    let mut breached = 0usize;
    let mut timed_out = 0usize;
    let mut trades_to_payout: Vec<usize> = Vec::new();
    let mut max_dds: Vec<Decimal> = Vec::with_capacity(cfg.simulations);
    let mut worst_losing_streak = 0usize;

    for _ in 0..cfg.simulations {
        let mut equity = initial;
        let mut sod_balance = initial;
        let mut eod_balance_hwm = initial;
        let mut mll_locked_at: Option<Decimal> = None;
        let mut soft_dll_tripped = false;

        let mut sim_max_dd = Decimal::ZERO;
        let mut losing_streak = 0usize;
        let mut winning_days = 0u32;
        let mut cycle_days_elapsed = 0u32;
        let mut cycle_profit = Decimal::ZERO;
        let mut best_day_profit = Decimal::ZERO;
        let mut best_cycle_day_profit = Decimal::ZERO;
        let mut day_pnl = Decimal::ZERO;
        let mut trades_today = 0usize;
        let mut outcome: Option<bool> = None;
        let mut block_start = 0usize;
        let mut block_pos = block_len;

        for step in 1..=cfg.max_trades_per_sim {
            let active_dll_usd = if let Some(scale) = &profile.lucid_scale_dll {
                let excess = (eod_balance_hwm - scale.trigger_balance_usd).max(Decimal::ZERO);
                scale.base_dll_usd.max(excess * scale.peak_above_pct)
            } else {
                profile.effective_daily_loss_limit_usd(sod_balance)
            };
            let floor = mll_locked_at.unwrap_or(eod_balance_hwm - max_mll_usd);

            if !soft_dll_tripped {
                if block_pos >= block_len {
                    block_start = rng.next_index(trade_r_multiples.len());
                    block_pos = 0;
                }
                let r = trade_r_multiples[(block_start + block_pos) % trade_r_multiples.len()];
                block_pos += 1;
                let risk_usd = equity * cfg.risk_per_trade_pct;
                let mut pnl = r * risk_usd;

                if profile.daily_profit_lock_enabled {
                    if let ConsistencyRule::MaxDayShare {
                        max_day_share_pct,
                        target_profit_usd,
                    } = &consistency
                    {
                        let basis = if uses_cycle_basis {
                            cycle_profit
                        } else {
                            equity - initial
                        };
                        let max_day_cap = basis.max(*target_profit_usd) * *max_day_share_pct;
                        if day_pnl + pnl > max_day_cap {
                            pnl = (max_day_cap - day_pnl).max(Decimal::ZERO);
                        }
                    }
                }

                equity += pnl;
                day_pnl += pnl;
                cycle_profit += pnl;

                if pnl < Decimal::ZERO {
                    losing_streak += 1;
                    if losing_streak > worst_losing_streak {
                        worst_losing_streak = losing_streak;
                    }
                } else {
                    losing_streak = 0;
                }

                let dd_pct = if initial > Decimal::ZERO {
                    ((eod_balance_hwm.max(equity) - equity).max(Decimal::ZERO) / initial)
                        .round_dp(4)
                } else {
                    Decimal::ZERO
                };
                if dd_pct > sim_max_dd {
                    sim_max_dd = dd_pct;
                }

                // Overall MLL breach is always fatal even if soft DLL also triggers.
                if equity <= floor {
                    outcome = Some(false);
                    break;
                }

                // Soft DLL pauses the remainder of the session without breaching MLL.
                if profile.daily_loss_kind == DailyLossKind::SoftPause && day_pnl <= -active_dll_usd
                {
                    soft_dll_tripped = true;
                } else if profile.daily_loss_kind == DailyLossKind::HardBreach
                    && day_pnl <= -active_dll_usd
                {
                    outcome = Some(false);
                    break;
                }
            }

            trades_today += 1;

            // End-of-day close (17:00 ET): advance EOD HWM strictly on closed EOD balance,
            // clear soft DLL pause, and evaluate Eval pass or Funded payout eligibility.
            if trades_today >= TRADES_PER_DAY {
                if equity > eod_balance_hwm {
                    eod_balance_hwm = equity;
                }
                if day_pnl > best_day_profit {
                    best_day_profit = day_pnl;
                }
                if day_pnl > best_cycle_day_profit {
                    best_cycle_day_profit = day_pnl;
                }
                if day_pnl >= min_winning_day_usd {
                    winning_days = winning_days.saturating_add(1);
                }
                cycle_days_elapsed = cycle_days_elapsed.saturating_add(1);
                sod_balance = equity;
                soft_dll_tripped = false;
                day_pnl = Decimal::ZERO;
                trades_today = 0;

                let profit = equity - initial;
                let consistency_ok = match &consistency {
                    ConsistencyRule::None => true,
                    ConsistencyRule::MaxDayShare {
                        max_day_share_pct,
                        target_profit_usd,
                    } => {
                        let (best, basis) = if uses_cycle_basis {
                            (best_cycle_day_profit, cycle_profit)
                        } else {
                            (best_day_profit, profit)
                        };
                        let denom = basis.max(*target_profit_usd);
                        if denom <= Decimal::ZERO {
                            false
                        } else {
                            best <= denom * *max_day_share_pct
                        }
                    }
                };

                if let Some(target_usd) = profile.profit_target_usd {
                    if profit >= target_usd && consistency_ok {
                        trades_to_payout.push(step);
                        outcome = Some(true);
                        break;
                    }
                } else if let Some(pr) = &profile.payout_rule {
                    let buffer_ok = profit >= pr.payout_buffer_usd;
                    let days_ok = winning_days >= pr.min_winning_days;
                    let cycle_ok = match pr.cycle_days {
                        None => true,
                        Some(cd) => {
                            cycle_days_elapsed >= cd
                                && cycle_profit
                                    >= pr.cycle_profit_target_usd.unwrap_or(Decimal::ZERO)
                        }
                    };
                    let min_payout_profit = if pr.payout_share_pct > Decimal::ZERO {
                        (dec!(500.00) / pr.payout_share_pct).max(pr.payout_buffer_usd)
                    } else {
                        pr.payout_buffer_usd
                    };

                    if buffer_ok
                        && days_ok
                        && cycle_ok
                        && consistency_ok
                        && profit >= min_payout_profit
                    {
                        if let TrailingLockMode::AtAmountOnFirstPayout { lock_usd } =
                            profile.effective_trailing_lock_mode()
                        {
                            mll_locked_at = Some(lock_usd);
                        }
                        let _ = mll_locked_at;
                        trades_to_payout.push(step);
                        outcome = Some(true);
                        break;
                    }
                }
            }
        }

        max_dds.push(sim_max_dd);
        match outcome {
            Some(true) => passed += 1,
            Some(false) => breached += 1,
            None => timed_out += 1,
        }
    }

    let total = Decimal::from(cfg.simulations);
    let payout_survival_pct = (Decimal::from(passed) / total).round_dp(4);
    let breach_pct = (Decimal::from(breached) / total).round_dp(4);
    let timeout_pct = (Decimal::from(timed_out) / total).round_dp(4);

    trades_to_payout.sort_unstable();
    let median_trades_to_payout = if trades_to_payout.is_empty() {
        None
    } else {
        Some(trades_to_payout[trades_to_payout.len() / 2])
    };

    max_dds.sort();
    let p95_idx = ((max_dds.len().saturating_sub(1)) * 95) / 100;
    let p95_max_dd_pct = max_dds[p95_idx];

    MonteCarloResult {
        simulations: cfg.simulations,
        payout_survival_pct,
        breach_pct,
        timeout_pct,
        median_trades_to_payout,
        p95_max_dd_pct,
        worst_losing_streak,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn load_fp() -> PropFirmProfile {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        PropFirmProfile::from_toml_file(&p).unwrap()
    }

    fn load_profile(name: &str) -> PropFirmProfile {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/prop_firms/{name}.toml"));
        PropFirmProfile::from_toml_file(&p).unwrap()
    }

    #[test]
    fn monte_carlo_is_deterministic_and_separates_edge_from_loss() {
        let fp = load_fp();
        let cfg = MonteCarloConfig {
            simulations: 200,
            seed: 12345,
            max_trades_per_sim: 300,
            risk_per_trade_pct: dec!(0.0025),
        };
        let winners = vec![dec!(2.0), dec!(1.8), dec!(-1.0)];
        let r1 = simulate_prop_survival(&winners, &fp, &cfg);
        let r2 = simulate_prop_survival(&winners, &fp, &cfg);
        assert_eq!(r1, r2);
        assert!(r1.payout_survival_pct >= dec!(0.8000));
        assert_eq!(
            r1.payout_survival_pct + r1.breach_pct + r1.timeout_pct,
            Decimal::ONE
        );

        let losers = vec![dec!(-1.0), dec!(-1.0), dec!(0.5)];
        let bad = simulate_prop_survival(&losers, &fp, &cfg);
        assert!(bad.breach_pct >= dec!(0.8000));
    }

    #[test]
    fn lucid_survival_handles_flex_eval_flex_funded_pro_funded_and_soft_dll() {
        let flex_eval = load_profile("lucid_flex_50k_eval");
        let flex_funded = load_profile("lucid_flex_50k_funded");
        let pro_funded = load_profile("lucid_pro_50k_funded");
        let cfg = MonteCarloConfig {
            simulations: 150,
            seed: 99,
            max_trades_per_sim: 400,
            risk_per_trade_pct: dec!(0.0025),
        };
        let winners = vec![dec!(2.0), dec!(1.8), dec!(-1.0)];
        let losers = vec![dec!(-1.0), dec!(-1.0), dec!(0.4)];

        let fe1 = simulate_lucid_survival(&winners, &flex_eval, &cfg);
        let fe2 = simulate_lucid_survival(&winners, &flex_eval, &cfg);
        assert_eq!(fe1, fe2);
        assert!(fe1.payout_survival_pct >= dec!(0.7500));
        assert_eq!(
            fe1.payout_survival_pct + fe1.breach_pct + fe1.timeout_pct,
            Decimal::ONE
        );

        let ff = simulate_lucid_survival(&winners, &flex_funded, &cfg);
        assert!(ff.payout_survival_pct >= dec!(0.7500));
        assert!(ff.median_trades_to_payout.is_some());

        let pf = simulate_lucid_survival(&winners, &pro_funded, &cfg);
        assert!(pf.payout_survival_pct >= dec!(0.7000));

        let bad = simulate_lucid_survival(&losers, &flex_funded, &cfg);
        assert!(bad.breach_pct >= dec!(0.7000));

        // Soft DLL pause alone (e.g., -1.5% day with 2.0% risk, stops before -4% MLL) must NOT
        // breach on day 1; a single -1.3% day pauses rather than breaching.
        let mut soft_cfg = cfg.clone();
        soft_cfg.simulations = 50;
        soft_cfg.max_trades_per_sim = 2; // 1 day only
        soft_cfg.risk_per_trade_pct = dec!(0.0250); // 1 loss = -$1,250 (> $1,200 soft DLL, < $2,000 MLL)
        let one_day = simulate_lucid_survival(&[dec!(-1.0)], &flex_funded, &soft_cfg);
        assert_eq!(one_day.breach_pct, Decimal::ZERO);
        assert_eq!(one_day.timeout_pct, Decimal::ONE);
    }
}
