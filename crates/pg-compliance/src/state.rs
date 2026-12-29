//! Persistent per-account compliance state.
//!
//! Designed to be persisted atomically in SQLite on every transition so restarts
//! never suffer drawdown-tracker or daily-profit-lock amnesia.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use pg_core::decimal::{checked_add, checked_mul, checked_sub};
use pg_core::{trading_date_in_tz, PropFirmProfile};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::ComplianceError;

/// Persistent compliance state for a single prop-firm account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountComplianceState {
    /// Unique account identifier.
    pub account_id: String,
    /// Start-of-day reference equity/balance at the last reset boundary.
    pub sod_equity: Decimal,
    /// Highest floating+closed equity observed since account inception.
    pub high_water_mark: Decimal,
    /// Whether the trailing drawdown floor has permanently locked at `initial_balance`.
    pub trailing_locked: bool,
    /// Whether new entries are locked for the remainder of `last_trade_date` due to profit cap.
    pub daily_profit_locked: bool,
    /// Most recent trading date in the firm's `reset_timezone` (e.g., `Etc/GMT-3`).
    pub last_trade_date: NaiveDate,
    /// Per-day PnL ledger keyed by reset-timezone calendar date.
    pub daily_pnl_by_date: BTreeMap<NaiveDate, Decimal>,
}

impl AccountComplianceState {
    /// Initializes fresh compliance state at account start.
    pub fn new(
        account_id: impl Into<String>,
        profile: &PropFirmProfile,
        now_utc: DateTime<Utc>,
    ) -> Result<Self, ComplianceError> {
        let reset_tz = profile.reset_tz()?;
        let today = trading_date_in_tz(now_utc, reset_tz);
        let initial = profile.initial_balance;
        let mut daily_pnl_by_date = BTreeMap::new();
        daily_pnl_by_date.insert(today, Decimal::ZERO);

        Ok(Self {
            account_id: account_id.into(),
            sod_equity: initial,
            high_water_mark: initial,
            trailing_locked: false,
            daily_profit_locked: false,
            last_trade_date: today,
            daily_pnl_by_date,
        })
    }

    /// Rolls over `sod_equity`, clears `daily_profit_locked`, and advances `last_trade_date`
    /// when `now_utc` crosses into a new calendar date in `profile.reset_timezone`.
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

        let reset_tz = profile.reset_tz()?;
        let today = trading_date_in_tz(now_utc, reset_tz);
        let mut rolled_over = false;

        if today > self.last_trade_date {
            self.sod_equity = current_balance.max(current_equity);
            self.daily_profit_locked = false;
            self.last_trade_date = today;
            rolled_over = true;
        }

        // Track true peak (floating + closed) monotonically.
        if current_equity > self.high_water_mark {
            self.high_water_mark = current_equity;
        }

        // Lock trailing floor permanently at initial_balance once profit >= max_overall_loss.
        let max_overall_loss_usd = checked_mul(
            profile.initial_balance,
            profile.max_overall_loss_pct,
            "max_overall_loss_usd",
        )?;
        let peak_profit =
            checked_sub(self.high_water_mark, profile.initial_balance, "peak_profit")?;
        if profile.trailing_lock_at_initial && peak_profit >= max_overall_loss_usd {
            self.trailing_locked = true;
        }

        // Update current trading day's floating+closed PnL.
        let day_pnl = checked_sub(current_equity, self.sod_equity, "day_pnl")?;
        self.daily_pnl_by_date.insert(self.last_trade_date, day_pnl);

        Ok(rolled_over)
    }

    /// Computes the active overall drawdown floor using the exact trailing-lock rule.
    ///
    /// - Before lock: `high_water_mark - (initial_balance * max_overall_loss_pct)`.
    /// - After lock (when `trailing_lock_at_initial` is enabled): permanently `initial_balance`.
    pub fn trailing_floor(&self, profile: &PropFirmProfile) -> Result<Decimal, ComplianceError> {
        if profile.trailing_lock_at_initial && self.trailing_locked {
            return Ok(profile.initial_balance);
        }
        let max_overall_loss_usd = checked_mul(
            profile.initial_balance,
            profile.max_overall_loss_pct,
            "max_overall_loss_usd",
        )?;
        let raw_floor = checked_sub(self.high_water_mark, max_overall_loss_usd, "raw_floor")?;
        if profile.trailing_lock_at_initial {
            Ok(raw_floor.min(profile.initial_balance))
        } else {
            Ok(raw_floor)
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
        let entry = self.daily_pnl_by_date.entry(date).or_insert(Decimal::ZERO);
        let _ = checked_add(Decimal::ZERO, pnl, "set_day_pnl")?;
        *entry = pnl;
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
