//! Persistent per-account compliance state.
//!
//! Designed to be persisted atomically in SQLite on every transition so restarts
//! never suffer drawdown-tracker or daily-profit-lock amnesia.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use pg_core::decimal::{checked_add, checked_mul, checked_sub, round_money};
use pg_core::{
    cme_trading_date, trading_date_in_tz, DrawdownMode, PropFirmProfile, TrailingLockMode,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::ComplianceError;

/// Resolves the authoritative session trading date for `profile` at `now_utc`.
///
/// Validates `profile.reset_timezone` unconditionally; uses [`cme_trading_date`]
/// (18:00 ET rollover) for `EodTrailing` accounts operating on `America/New_York`.
pub(crate) fn session_trading_date(
    profile: &PropFirmProfile,
    now_utc: DateTime<Utc>,
) -> Result<NaiveDate, ComplianceError> {
    let reset_tz = profile.reset_tz()?;
    if profile.drawdown_mode == DrawdownMode::EodTrailing
        && profile.reset_timezone == "America/New_York"
    {
        Ok(cme_trading_date(now_utc))
    } else {
        Ok(trading_date_in_tz(now_utc, reset_tz))
    }
}

/// Persistent compliance state for a single prop-firm account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountComplianceState {
    /// Unique account identifier.
    pub account_id: String,
    /// Start-of-day reference equity/balance at the last reset boundary.
    pub sod_equity: Decimal,
    /// Highest floating+closed equity observed since account inception.
    pub high_water_mark: Decimal,
    /// Whether the trailing drawdown floor has permanently locked.
    pub trailing_locked: bool,
    /// Whether new entries are locked for the remainder of `last_trade_date` due to profit cap.
    pub daily_profit_locked: bool,
    /// Most recent trading date in the firm's `reset_timezone` (e.g., `Etc/GMT-3`, `America/New_York`).
    pub last_trade_date: NaiveDate,
    /// Per-day PnL ledger keyed by reset-timezone calendar date.
    pub daily_pnl_by_date: BTreeMap<NaiveDate, Decimal>,

    /// Highest closed end-of-day balance observed (updated strictly on EOD close/rollover).
    #[serde(default)]
    pub eod_balance_hwm: Decimal,
    /// Fixed dollar floor once MLL locks (`initial_balance` for FundingPips; `$50,100` for LucidFlex).
    #[serde(default)]
    pub mll_locked_at_usd: Option<Decimal>,
    /// Whether a soft daily loss limit pause is active until the next session reopen (`18:00 ET`).
    #[serde(default)]
    pub soft_dll_tripped: bool,
    /// Whether an evaluation account has reached its `profit_target_usd` (halts entries awaiting promotion).
    #[serde(default)]
    pub eval_passed: bool,
    /// Number of payout requests completed on this account.
    #[serde(default)]
    pub payout_count: u32,
    /// Start trading date of the current payout cycle.
    #[serde(default)]
    pub cycle_start_date: NaiveDate,
    /// Cumulative closed net profit recorded inside the current payout cycle.
    #[serde(default)]
    pub cycle_profit_usd: Decimal,
    /// Per-day PnL ledger scoped to the current payout cycle (cleared on payout request).
    #[serde(default)]
    pub cycle_daily_pnl: BTreeMap<NaiveDate, Decimal>,
    /// Most recent trading date with `|net_pnl_usd| >= inactivity_min_net_pnl_usd`.
    #[serde(default)]
    pub last_nonzero_trade_date: Option<NaiveDate>,
    /// Account-lifetime net positive PnL from trades held `<= max_hold_seconds`.
    #[serde(default)]
    pub microscalp_profit_usd: Decimal,
    /// Account-lifetime sum of positive net PnL across all closed trades.
    #[serde(default)]
    pub total_positive_trade_profit_usd: Decimal,
    /// Sticky entry-halt latch tripped when microscalp profit share reaches `halt_profit_share_pct`.
    #[serde(default)]
    pub microscalp_halt_latched: bool,
}

impl AccountComplianceState {
    /// Initializes fresh compliance state at account start.
    pub fn new(
        account_id: impl Into<String>,
        profile: &PropFirmProfile,
        now_utc: DateTime<Utc>,
    ) -> Result<Self, ComplianceError> {
        let today = session_trading_date(profile, now_utc)?;
        let initial = profile.initial_balance;
        let mut daily_pnl_by_date = BTreeMap::new();
        daily_pnl_by_date.insert(today, Decimal::ZERO);
        let mut cycle_daily_pnl = BTreeMap::new();
        cycle_daily_pnl.insert(today, Decimal::ZERO);

        Ok(Self {
            account_id: account_id.into(),
            sod_equity: initial,
            high_water_mark: initial,
            trailing_locked: false,
            daily_profit_locked: false,
            last_trade_date: today,
            daily_pnl_by_date,
            eod_balance_hwm: initial,
            mll_locked_at_usd: None,
            soft_dll_tripped: false,
            eval_passed: false,
            payout_count: 0,
            cycle_start_date: today,
            cycle_profit_usd: Decimal::ZERO,
            cycle_daily_pnl,
            last_nonzero_trade_date: None,
            microscalp_profit_usd: Decimal::ZERO,
            total_positive_trade_profit_usd: Decimal::ZERO,
            microscalp_halt_latched: false,
        })
    }

    /// Rolls over `sod_equity`, clears `daily_profit_locked` (and `soft_dll_tripped` for EOD
    /// trailing sessions), and advances `last_trade_date` when `now_utc` crosses into a new
    /// session trading date.
    ///
    /// For [`DrawdownMode::EodTrailing`], `eod_balance_hwm` NEVER advances intraday; it updates
    /// only in [`Self::sync_eod_close`] or on rollover using `current_balance` (never floating equity).
    ///
    /// Returns `true` if a day rollover occurred (caller should persist state immediately).
    pub fn sync_equity(
        &mut self,
        profile: &PropFirmProfile,
        current_balance: Decimal,
        current_equity: Decimal,
        now_utc: DateTime<Utc>,
    ) -> Result<bool, ComplianceError> {
        if current_balance < Decimal::ZERO || current_equity < Decimal::ZERO {
            return Err(ComplianceError::InvalidEquity {
                account_id: self.account_id.clone(),
                reason: "balance and equity must be non-negative".to_owned(),
            });
        }

        let today = session_trading_date(profile, now_utc)?;
        let mut rolled_over = false;

        if today > self.last_trade_date {
            if profile.drawdown_mode == DrawdownMode::EodTrailing {
                if current_balance > self.eod_balance_hwm {
                    self.eod_balance_hwm = current_balance;
                }
                self.sod_equity = current_balance;
                self.soft_dll_tripped = false;
            } else {
                self.sod_equity = current_balance.max(current_equity);
            }
            self.daily_profit_locked = false;
            self.last_trade_date = today;
            rolled_over = true;
        }

        // Track true peak (floating + closed) monotonically for intraday trailing & telemetry.
        if current_equity > self.high_water_mark {
            self.high_water_mark = current_equity;
        }

        // Automatic lock applies ONLY for AtInitialWhenProfitReachesLoss; payout-request lock
        // executes strictly inside `record_payout_request`.
        if let TrailingLockMode::AtInitialWhenProfitReachesLoss =
            profile.effective_trailing_lock_mode()
        {
            let max_overall_loss_usd = profile.effective_max_overall_loss_usd();
            let peak_basis = match profile.drawdown_mode {
                DrawdownMode::IntradayTrailing => self.high_water_mark,
                DrawdownMode::EodTrailing => self.eod_balance_hwm,
            };
            let peak_profit = checked_sub(peak_basis, profile.initial_balance, "peak_profit")?;
            if peak_profit >= max_overall_loss_usd {
                self.trailing_locked = true;
                self.mll_locked_at_usd = Some(profile.initial_balance);
            }
        }

        // Mark Eval passed once closed balance reaches initial + profit_target_usd.
        if let Some(target_usd) = profile.profit_target_usd {
            let target_balance =
                checked_add(profile.initial_balance, target_usd, "eval_target_balance")?;
            if current_balance >= target_balance {
                self.eval_passed = true;
            }
        }

        // Update current trading day's floating+closed PnL.
        let day_pnl = checked_sub(current_equity, self.sod_equity, "day_pnl")?;
        self.daily_pnl_by_date.insert(self.last_trade_date, day_pnl);
        self.cycle_daily_pnl.insert(self.last_trade_date, day_pnl);

        Ok(rolled_over)
    }

    /// Records the authoritative end-of-day closed balance (e.g., `17:00 ET` CME close).
    ///
    /// Advances `eod_balance_hwm` monotonically using closed balance only — never moves down.
    pub fn sync_eod_close(
        &mut self,
        profile: &PropFirmProfile,
        closed_balance: Decimal,
        session_date: NaiveDate,
    ) -> Result<(), ComplianceError> {
        if closed_balance < Decimal::ZERO {
            return Err(ComplianceError::InvalidEquity {
                account_id: self.account_id.clone(),
                reason: "closed_balance must be non-negative".to_owned(),
            });
        }

        if closed_balance > self.eod_balance_hwm {
            self.eod_balance_hwm = closed_balance;
        }
        if closed_balance > self.high_water_mark {
            self.high_water_mark = closed_balance;
        }

        if let TrailingLockMode::AtInitialWhenProfitReachesLoss =
            profile.effective_trailing_lock_mode()
        {
            let max_overall_loss_usd = profile.effective_max_overall_loss_usd();
            let peak_profit = checked_sub(
                self.eod_balance_hwm,
                profile.initial_balance,
                "eod_peak_profit",
            )?;
            if peak_profit >= max_overall_loss_usd {
                self.trailing_locked = true;
                self.mll_locked_at_usd = Some(profile.initial_balance);
            }
        }

        if let Some(target_usd) = profile.profit_target_usd {
            let target_balance =
                checked_add(profile.initial_balance, target_usd, "eval_target_balance")?;
            if closed_balance >= target_balance {
                self.eval_passed = true;
            }
        }

        if session_date >= self.last_trade_date {
            let day_pnl = checked_sub(closed_balance, self.sod_equity, "eod_day_pnl")?;
            self.daily_pnl_by_date.insert(session_date, day_pnl);
            self.cycle_daily_pnl.insert(session_date, day_pnl);
        }

        Ok(())
    }

    /// Returns the active daily loss limit in USD, accounting for dynamic LucidScale DLL.
    pub fn active_daily_loss_limit_usd(
        &self,
        profile: &PropFirmProfile,
    ) -> Result<Decimal, ComplianceError> {
        if let Some(scale) = &profile.lucid_scale_dll {
            let excess = checked_sub(
                self.eod_balance_hwm,
                scale.trigger_balance_usd,
                "lucid_scale_excess",
            )?
            .max(Decimal::ZERO);
            let scaled = checked_mul(excess, scale.peak_above_pct, "lucid_scale_dll")?;
            return Ok(round_money(scale.base_dll_usd.max(scaled)));
        }
        Ok(round_money(
            profile.effective_daily_loss_limit_usd(self.sod_equity),
        ))
    }

    /// Records a closed trade for cycle profit, 30-day inactivity clock, and anti-microscalping.
    ///
    /// - Updates `last_nonzero_trade_date` when `|net_pnl_usd| >= inactivity_min_net_pnl_usd`.
    /// - Adds `net_pnl_usd` to `cycle_profit_usd`.
    /// - For positive net PnL, tracks account-lifetime profit share from trades held
    ///   `<= max_hold_seconds` and latches `microscalp_halt_latched = true` at `halt_profit_share_pct`.
    pub fn record_closed_trade(
        &mut self,
        profile: &PropFirmProfile,
        hold_secs: u64,
        net_pnl_usd: Decimal,
        closed_at_utc: DateTime<Utc>,
    ) -> Result<(), ComplianceError> {
        let trade_date = session_trading_date(profile, closed_at_utc)?;

        if net_pnl_usd.abs() >= profile.inactivity_min_net_pnl_usd {
            self.last_nonzero_trade_date = Some(
                self.last_nonzero_trade_date
                    .map_or(trade_date, |prev| prev.max(trade_date)),
            );
        }

        self.cycle_profit_usd =
            checked_add(self.cycle_profit_usd, net_pnl_usd, "cycle_profit_usd")?;

        if net_pnl_usd > Decimal::ZERO {
            self.total_positive_trade_profit_usd = checked_add(
                self.total_positive_trade_profit_usd,
                net_pnl_usd,
                "total_positive_trade_profit_usd",
            )?;
            if let Some(ms) = &profile.microscalp_guard {
                if hold_secs <= ms.max_hold_seconds {
                    self.microscalp_profit_usd = checked_add(
                        self.microscalp_profit_usd,
                        net_pnl_usd,
                        "microscalp_profit_usd",
                    )?;
                }
                if self.microscalp_profit_share_pct() >= ms.halt_profit_share_pct {
                    self.microscalp_halt_latched = true;
                }
            }
        }

        Ok(())
    }

    /// Records a payout request, incrementing `payout_count`, resetting the current payout cycle,
    /// and permanently locking MLL at `lock_usd` on profiles configured with
    /// [`TrailingLockMode::AtAmountOnFirstPayout`] (e.g., `$50,100` on LucidFlex Funded).
    ///
    /// Never lowers `eod_balance_hwm`, so LucidPro Funded MLL stays anchored across withdrawals.
    pub fn record_payout_request(
        &mut self,
        profile: &PropFirmProfile,
        requested_usd: Decimal,
        now_utc: DateTime<Utc>,
    ) -> Result<(), ComplianceError> {
        if requested_usd <= Decimal::ZERO {
            return Err(ComplianceError::InvalidPayoutRequest {
                account_id: self.account_id.clone(),
                reason: "requested_usd must be positive".to_owned(),
            });
        }

        let today = session_trading_date(profile, now_utc)?;

        if let TrailingLockMode::AtAmountOnFirstPayout { lock_usd } =
            profile.effective_trailing_lock_mode()
        {
            if self.mll_locked_at_usd.is_none() {
                self.mll_locked_at_usd = Some(lock_usd);
                self.trailing_locked = true;
            }
        }

        self.payout_count = self.payout_count.saturating_add(1);
        self.cycle_start_date = today;
        self.cycle_profit_usd = Decimal::ZERO;
        self.cycle_daily_pnl.clear();

        Ok(())
    }

    /// Explicitly clears the sticky anti-microscalping entry-halt latch (human operator reset only).
    pub fn clear_microscalp_latch(&mut self) {
        self.microscalp_halt_latched = false;
    }

    /// Returns remaining calendar days before inactivity deletion, or `None` when disabled.
    #[must_use]
    pub fn days_until_inactivity_deletion(
        &self,
        profile: &PropFirmProfile,
        today: NaiveDate,
    ) -> Option<i64> {
        let max_days = i64::from(profile.inactivity_max_days?);
        let anchor = self
            .last_nonzero_trade_date
            .unwrap_or(self.cycle_start_date);
        let elapsed = (today - anchor).num_days().max(0);
        Some((max_days - elapsed).max(0))
    }

    /// Returns account-lifetime profit share from trades held `<= max_hold_seconds` in `[0, 1]`.
    #[must_use]
    pub fn microscalp_profit_share_pct(&self) -> Decimal {
        if self.total_positive_trade_profit_usd <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        self.microscalp_profit_usd
            .checked_div(self.total_positive_trade_profit_usd)
            .unwrap_or(Decimal::ONE)
    }

    /// Computes the active overall drawdown floor using the exact trailing-lock rule.
    ///
    /// - Locked (`mll_locked_at_usd` set): fixed at the locked dollar amount.
    /// - `IntradayTrailing`: `high_water_mark - max_overall_loss_usd`.
    /// - `EodTrailing`: `eod_balance_hwm - max_overall_loss_usd`.
    /// - Capped at `initial_balance` for `AtInitialWhenProfitReachesLoss` and at `lock_usd`
    ///   for `AtAmountOnFirstPayout` so payout locking is always monotonic.
    pub fn trailing_floor(&self, profile: &PropFirmProfile) -> Result<Decimal, ComplianceError> {
        if let Some(lock_usd) = self.mll_locked_at_usd {
            return Ok(lock_usd);
        }
        if self.trailing_locked {
            match profile.effective_trailing_lock_mode() {
                TrailingLockMode::AtInitialWhenProfitReachesLoss => {
                    return Ok(profile.initial_balance);
                }
                TrailingLockMode::AtAmountOnFirstPayout { lock_usd } => {
                    return Ok(lock_usd);
                }
                TrailingLockMode::None => {}
            }
        }

        let max_overall_loss_usd = profile.effective_max_overall_loss_usd();
        let basis = match profile.drawdown_mode {
            DrawdownMode::IntradayTrailing => self.high_water_mark,
            DrawdownMode::EodTrailing => self.eod_balance_hwm,
        };
        let raw_floor = checked_sub(basis, max_overall_loss_usd, "raw_floor")?;
        match profile.effective_trailing_lock_mode() {
            TrailingLockMode::AtInitialWhenProfitReachesLoss => {
                Ok(raw_floor.min(profile.initial_balance))
            }
            TrailingLockMode::AtAmountOnFirstPayout { lock_usd } => Ok(raw_floor.min(lock_usd)),
            TrailingLockMode::None => Ok(raw_floor),
        }
    }

    /// Marks the current day's profit lock flag (never turns off until the next reset day).
    pub fn lock_daily_profit(&mut self) {
        self.daily_profit_locked = true;
    }

    /// Returns the recorded PnL for the current reset-timezone trading day.
    #[must_use]
    pub fn current_day_pnl(&self) -> Decimal {
        self.daily_pnl_by_date
            .get(&self.last_trade_date)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Computes cumulative profit since inception as `current_equity - initial_balance`.
    pub fn total_profit(
        &self,
        profile: &PropFirmProfile,
        current_equity: Decimal,
    ) -> Result<Decimal, ComplianceError> {
        let profit = checked_sub(current_equity, profile.initial_balance, "total_profit")?;
        Ok(profit)
    }

    /// Helper that records an explicit historical day PnL (useful for reconciliation/backfills).
    pub fn set_day_pnl(&mut self, date: NaiveDate, pnl: Decimal) -> Result<(), ComplianceError> {
        let _ = checked_add(Decimal::ZERO, pnl, "set_day_pnl")?;
        let entry = self.daily_pnl_by_date.entry(date).or_insert(Decimal::ZERO);
        *entry = pnl;
        let prev_cycle = self
            .cycle_daily_pnl
            .get(&date)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let delta = checked_sub(pnl, prev_cycle, "set_day_pnl_delta")?;
        self.cycle_profit_usd = checked_add(self.cycle_profit_usd, delta, "set_day_pnl_cycle")?;
        let cycle_entry = self.cycle_daily_pnl.entry(date).or_insert(Decimal::ZERO);
        *cycle_entry = pnl;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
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
    fn trailing_floor_locks_permanently_at_initial_balance() {
        let profile = load_fp();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let mut state = AccountComplianceState::new("fp1", &profile, t0).unwrap();

        assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(23750.00));
        assert!(!state.trailing_locked);

        // Up +$800 -> floor trails up to $24,550 (still unlocked)
        state
            .sync_equity(&profile, dec!(25800.00), dec!(25800.00), t0)
            .unwrap();
        assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(24550.00));
        assert!(!state.trailing_locked);

        // Up +$1,250 ($26,250) -> floor locks permanently at $25,000
        state
            .sync_equity(&profile, dec!(26250.00), dec!(26250.00), t0)
            .unwrap();
        assert!(state.trailing_locked);
        assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(25000.00));

        // Up +$3,000 ($28,000) -> floor remains locked at $25,000 (does NOT trail to $26,750)
        state
            .sync_equity(&profile, dec!(28000.00), dec!(28000.00), t0)
            .unwrap();
        assert!(state.trailing_locked);
        assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(25000.00));

        // Pull back to $25,400 -> floor stays locked at $25,000
        state
            .sync_equity(&profile, dec!(25400.00), dec!(25400.00), t0)
            .unwrap();
        assert!(state.trailing_locked);
        assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(25000.00));
    }

    #[test]
    fn daily_reset_triggers_at_midnight_etc_gmt_minus_3() {
        let profile = load_fp();
        let before = Utc.with_ymd_and_hms(2026, 6, 15, 20, 59, 0).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 6, 15, 21, 0, 1).unwrap();

        let mut state = AccountComplianceState::new("fp1", &profile, before).unwrap();
        state
            .sync_equity(&profile, dec!(25250.00), dec!(25250.00), before)
            .unwrap();
        state.lock_daily_profit();
        assert!(state.daily_profit_locked);

        let rolled = state
            .sync_equity(&profile, dec!(25250.00), dec!(25250.00), after)
            .unwrap();
        assert!(rolled);
        assert!(!state.daily_profit_locked);
        assert_eq!(state.sod_equity, dec!(25250.00));
        assert_eq!(
            state.last_trade_date,
            NaiveDate::from_ymd_opt(2026, 6, 16).unwrap()
        );
    }

    proptest! {
        #[test]
        fn prop_trailing_floor_is_monotonic_and_capped_at_initial(
            equities in prop::collection::vec(2_300_000_i64..3_200_000_i64, 1..40)
        ) {
            let profile = load_fp();
            let now = Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap();
            let mut state = AccountComplianceState::new("fp_prop", &profile, now).unwrap();
            let mut prev_floor = state.trailing_floor(&profile).unwrap();

            for cents in equities {
                let eq = Decimal::new(cents, 2);
                state.sync_equity(&profile, eq, eq, now).unwrap();
                let next_floor = state.trailing_floor(&profile).unwrap();
                prop_assert!(next_floor >= prev_floor);
                prop_assert!(next_floor <= profile.initial_balance);
                prev_floor = next_floor;
            }
        }
    }
}
