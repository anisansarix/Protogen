//! Prop-firm rule profile definitions loaded from `config/prop_firms/*.toml`.

use std::fs;
use std::path::Path;

use chrono_tz::Tz;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::clock::{parse_hhmm, parse_tz};
use crate::error::CoreError;
use crate::types::{BrokerKind, Currency, ProgramType};

fn default_true() -> bool {
    true
}

fn default_one() -> Decimal {
    Decimal::ONE
}

/// Overall trailing drawdown evaluation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DrawdownMode {
    /// Intraday floating + closed high-water mark trailing (e.g., FundingPips Zero).
    #[default]
    IntradayTrailing,
    /// End-of-day closed balance high-water mark trailing (e.g., Lucid Trading).
    EodTrailing,
}

/// Daily loss limit breach classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DailyLossKind {
    /// Hitting the daily loss limit permanently breaches the account.
    #[default]
    HardBreach,
    /// Hitting the daily loss limit pauses entries / flattens without failing the account.
    SoftPause,
}

/// Trailing drawdown floor lock behavior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TrailingLockMode {
    /// Trailing floor never locks automatically (e.g., LucidPro).
    #[default]
    None,
    /// Floor locks permanently at `initial_balance` once profit reaches `max_overall_loss`.
    AtInitialWhenProfitReachesLoss,
    /// Floor locks permanently at `lock_usd` upon first payout request (e.g., LucidFlex Funded `$50,100`).
    AtAmountOnFirstPayout {
        /// Fixed locked floor balance in USD.
        lock_usd: Decimal,
    },
}

/// Consistency rule governing maximum single-day profit share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ConsistencyRule {
    /// No single trading day may exceed `max_day_share_pct` of total/cycle profit.
    MaxDayShare {
        /// Maximum allowed share for a single day in `(0, 1]`.
        max_day_share_pct: Decimal,
        /// Target profit denominator in USD used to size the dynamic daily profit lock.
        target_profit_usd: Decimal,
    },
    /// No consistency cap applies.
    None,
}

/// LucidPro Funded dynamic LucidScale daily loss limit configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LucidScaleDllConfig {
    /// Minimum DLL floor below `trigger_balance_usd` (e.g., `$1,200.00`).
    pub base_dll_usd: Decimal,
    /// Peak EOD balance at which scaling begins (e.g., `$52,100.00`).
    pub trigger_balance_usd: Decimal,
    /// Fraction of `(peak_eod - trigger_balance_usd)` used once above trigger (e.g., `0.60`).
    pub peak_above_pct: Decimal,
}

/// Payout eligibility and withdrawal cap parameters for funded futures profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutRuleConfig {
    /// Minimum winning days required per payout window (`5` on Flex Funded, `0` on Pro Funded).
    pub min_winning_days: u32,
    /// Minimum daily closed profit required for a winning day (`$150.00` on Flex Funded).
    pub min_winning_day_usd: Decimal,
    /// Optional fixed trading-day cycle length (`Some(3)` on Pro Funded).
    pub cycle_days: Option<u32>,
    /// Optional minimum profit required within a payout cycle (`Some($500.00)` on Pro Funded).
    pub cycle_profit_target_usd: Option<Decimal>,
    /// Required profit buffer above `initial_balance` before withdrawals (`$2,100.00` on Pro Funded).
    pub payout_buffer_usd: Decimal,
    /// Fraction of eligible profit withdrawable (`0.50` on Flex Funded, `1.00` on Pro Funded).
    pub payout_share_pct: Decimal,
    /// Maximum dollar cap on the first payout (`$2,000.00`).
    pub max_payout_first_usd: Decimal,
    /// Maximum dollar cap on subsequent payouts (`$2,000.00` Flex, `$2,500.00` Pro).
    pub max_payout_subsequent_usd: Decimal,
    /// Optional payout count graduating the account to Live (`Some(5)` on Flex Funded).
    pub max_payouts_to_live: Option<u32>,
}

/// Single profit-gated contract scaling tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScalingTier {
    /// Closed profit above `initial_balance` required to unlock this tier.
    pub min_profit_usd: Decimal,
    /// Maximum simultaneous mini contracts (`1 mini = 10 micro` equivalents).
    pub max_mini_contracts: u32,
    /// Maximum simultaneous micro contracts.
    pub max_micro_contracts: u32,
}

/// Intraday mandatory session flat window (e.g., Lucid `16:45 ET` auto-flat / `18:00 ET` reopen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFlatWindow {
    /// IANA timezone governing the local cutoff times (e.g., `"America/New_York"`).
    pub timezone: String,
    /// Local `HH:MM` after which new entries are halted (e.g., `"16:30"`).
    pub entry_halt_local: String,
    /// Local `HH:MM` at which open positions are force-flattened (e.g., `"16:40"`).
    pub force_flat_local: String,
    /// Firm mandatory flat cutoff `HH:MM` (e.g., `"16:45"`).
    pub firm_cutoff_local: String,
    /// Local `HH:MM` when the next trading session reopens (e.g., `"18:00"`).
    pub reopen_local: String,
    /// Weekly reopen weekday abbreviation (e.g., `"Sun"`).
    pub reopen_weekday_start: String,
    /// Weekly final trading weekday abbreviation (e.g., `"Fri"`).
    pub cutoff_weekday_end: String,
    /// When `true`, enforces the entry-halt and force-flat cutoff only on Fridays before
    /// the weekend close (FX/metals swing profiles such as FundingPips Zero).
    #[serde(default)]
    pub weekend_only: bool,
}

/// Anti-microscalping profit-share guard (bans `>50%` of profits from `<=5s` trades).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicroscalpGuardConfig {
    /// Hold duration threshold in seconds considered a microscalp (e.g., `5`).
    pub max_hold_seconds: u64,
    /// Profit-share fraction triggering operator warning (e.g., `0.25`).
    pub warn_profit_share_pct: Decimal,
    /// Profit-share fraction latching entry halt (e.g., `0.40`).
    pub halt_profit_share_pct: Decimal,
    /// Minimum hold duration in seconds before non-emergency exits execute (e.g., `10`).
    pub min_exit_hold_seconds: u64,
}

/// Complete, validated prop-firm rule and risk-budget configuration for an account profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropFirmProfile {
    /// Unique profile identifier (e.g., `"fundingpips_zero_25k"`).
    pub id: String,
    /// Human-readable profile name.
    pub name: String,
    /// Firm name.
    pub firm: String,
    /// Instant, 1-step, or 2-step program type.
    pub program_type: ProgramType,
    /// Account denomination currency.
    pub account_currency: Currency,
    /// Starting account balance.
    pub initial_balance: Decimal,
    /// IANA timezone defining the daily reset boundary (e.g., `"Etc/GMT-3"`).
    pub reset_timezone: String,

    /// Firm daily loss breach limit as a fraction of SOD equity/balance (e.g., `0.03`).
    pub daily_loss_limit_pct: Decimal,
    /// Daily loss fraction at which trade risk is halved (e.g., `0.012`).
    pub daily_loss_half_risk_pct: Decimal,
    /// Daily loss fraction at which new entries halt (e.g., `0.02`).
    pub daily_loss_entry_halt_pct: Decimal,
    /// Optional daily loss fraction triggering emergency flatten (e.g., `0.026`).
    pub daily_loss_flatten_pct: Decimal,

    /// Firm maximum overall drawdown limit fraction (e.g., `0.05`).
    pub max_overall_loss_pct: Decimal,
    /// Overall DD used fraction at which trade risk is halved (e.g., `0.025`).
    pub overall_dd_half_risk_pct: Decimal,
    /// Overall DD used fraction at which new entries halt (e.g., `0.04`).
    pub overall_dd_entry_halt_pct: Decimal,
    /// When `true`, trailing DD floor locks permanently at `initial_balance`.
    pub trailing_lock_at_initial: bool,

    /// Maximum single-day share of total profit allowed for payout (e.g., `0.15`).
    pub max_day_share_pct: Decimal,
    /// Target payout-window profit fraction used to size the Daily Profit Lock (e.g., `0.06`).
    pub target_payout_profit_pct: Decimal,
    /// Enables automatic daily entry pause once the consistency-safe daily profit cap is hit.
    pub daily_profit_lock_enabled: bool,

    /// Minimum number of qualifying profitable days per payout window (e.g., `7`).
    pub min_qualifying_days: u32,
    /// Minimum daily profit fraction required to count as a qualifying day (e.g., `0.0025`).
    pub min_day_profit_pct: Decimal,

    /// News blackout buffer in minutes before and after restricted high-impact events.
    pub news_buffer_minutes: i64,

    /// Default per-trade risk fraction before dynamic scaling (e.g., `0.0025`).
    pub default_risk_per_trade_pct: Decimal,
    /// Hard maximum per-trade risk fraction (e.g., `0.0035`).
    pub max_risk_per_trade_pct: Decimal,
    /// Maximum absolute net risk fraction per single currency (e.g., `0.006`).
    pub max_currency_exposure_pct: Decimal,
    /// Maximum total open risk fraction across all positions (e.g., `0.01`).
    pub max_total_open_risk_pct: Decimal,
    /// Maximum simultaneous open positions per account.
    pub max_open_positions: usize,

    /// Execution bridge backend kind (`mt5` default for backward compatibility).
    #[serde(default)]
    pub broker_kind: BrokerKind,
    /// Drawdown tracking mode (`intraday_trailing` default).
    #[serde(default)]
    pub drawdown_mode: DrawdownMode,
    /// Daily loss limit enforcement kind (`hard_breach` default).
    #[serde(default)]
    pub daily_loss_kind: DailyLossKind,
    /// Optional exact dollar daily loss limit override.
    #[serde(default)]
    pub daily_loss_limit_usd: Option<Decimal>,
    /// Optional exact dollar max overall loss override.
    #[serde(default)]
    pub max_overall_loss_usd: Option<Decimal>,
    /// Optional structured trailing lock policy (falls back to legacy `trailing_lock_at_initial`).
    #[serde(default)]
    pub trailing_lock_mode: Option<TrailingLockMode>,
    /// Optional structured consistency rule (falls back to legacy `max_day_share_pct`).
    #[serde(default)]
    pub consistency_rule: Option<ConsistencyRule>,
    /// Optional dynamic LucidScale DLL configuration (`LucidPro` Funded).
    #[serde(default)]
    pub lucid_scale_dll: Option<LucidScaleDllConfig>,
    /// Optional evaluation profit target in USD.
    #[serde(default)]
    pub profit_target_usd: Option<Decimal>,
    /// Optional funded payout eligibility and cap rules.
    #[serde(default)]
    pub payout_rule: Option<PayoutRuleConfig>,
    /// Optional profit-gated contract scaling tiers (empty = uncapped).
    #[serde(default)]
    pub scaling_tiers: Vec<ScalingTier>,
    /// Optional intraday session flat window (e.g., Lucid `16:45 ET`).
    #[serde(default)]
    pub session_flat_window: Option<SessionFlatWindow>,
    /// Optional anti-microscalping guard configuration.
    #[serde(default)]
    pub microscalp_guard: Option<MicroscalpGuardConfig>,
    /// Enables fail-closed currency-aware news blackout gate (`true` default).
    #[serde(default = "default_true")]
    pub news_blackout_enabled: bool,
    /// Optional inactivity account-deletion threshold in calendar days.
    #[serde(default)]
    pub inactivity_max_days: Option<u32>,
    /// Minimum absolute net PnL in USD required to reset the inactivity clock (`$1.00` default).
    #[serde(default = "default_one")]
    pub inactivity_min_net_pnl_usd: Decimal,
    /// Optional per-correlation-group open-risk cap (falls back to `max_currency_exposure_pct`).
    #[serde(default)]
    pub max_group_risk_pct: Option<Decimal>,
}

impl PropFirmProfile {
    /// Loads and validates a prop-firm profile from a TOML file.
    pub fn from_toml_file(path: &Path) -> Result<Self, CoreError> {
        let raw = fs::read_to_string(path).map_err(|err| CoreError::ConfigParse {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        let profile: Self = toml::from_str(&raw).map_err(|err| CoreError::ConfigParse {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        profile.validate()?;
        Ok(profile)
    }

    /// Parses and returns the configured reset IANA timezone.
    pub fn reset_tz(&self) -> Result<Tz, CoreError> {
        parse_tz(&self.reset_timezone)
    }

    /// Returns the effective daily loss limit in USD (exact dollar override or `%` of `sod_equity`).
    #[must_use]
    pub fn effective_daily_loss_limit_usd(&self, sod_equity: Decimal) -> Decimal {
        self.daily_loss_limit_usd
            .unwrap_or_else(|| sod_equity.saturating_mul(self.daily_loss_limit_pct))
    }

    /// Returns the effective maximum overall loss limit in USD.
    #[must_use]
    pub fn effective_max_overall_loss_usd(&self) -> Decimal {
        self.max_overall_loss_usd.unwrap_or_else(|| {
            self.initial_balance
                .saturating_mul(self.max_overall_loss_pct)
        })
    }

    /// Returns the effective trailing lock mode, honoring legacy `trailing_lock_at_initial`.
    #[must_use]
    pub fn effective_trailing_lock_mode(&self) -> TrailingLockMode {
        self.trailing_lock_mode
            .clone()
            .unwrap_or(if self.trailing_lock_at_initial {
                TrailingLockMode::AtInitialWhenProfitReachesLoss
            } else {
                TrailingLockMode::None
            })
    }

    /// Returns the effective consistency rule, falling back to legacy `max_day_share_pct` fields.
    #[must_use]
    pub fn effective_consistency_rule(&self) -> ConsistencyRule {
        self.consistency_rule
            .clone()
            .unwrap_or(ConsistencyRule::MaxDayShare {
                max_day_share_pct: self.max_day_share_pct,
                target_profit_usd: self
                    .initial_balance
                    .saturating_mul(self.target_payout_profit_pct),
            })
    }

    /// Returns the effective correlation-group risk cap fraction.
    #[must_use]
    pub fn effective_max_group_risk_pct(&self) -> Decimal {
        self.max_group_risk_pct
            .unwrap_or(self.max_currency_exposure_pct)
    }

    /// Validates all drawdown ordering, risk caps, futures rules, and timezone invariants.
    pub fn validate(&self) -> Result<(), CoreError> {
        let invalid = |reason: &str| CoreError::InvalidConfig {
            context: self.id.clone(),
            reason: reason.to_owned(),
        };

        if self.id.trim().is_empty() {
            return Err(invalid("id must not be empty"));
        }
        if self.initial_balance <= Decimal::ZERO {
            return Err(invalid("initial_balance must be positive"));
        }
        let _ = self.reset_tz()?;

        if !(Decimal::ZERO < self.daily_loss_half_risk_pct
            && self.daily_loss_half_risk_pct < self.daily_loss_entry_halt_pct
            && self.daily_loss_entry_halt_pct < self.daily_loss_flatten_pct
            && self.daily_loss_flatten_pct < self.daily_loss_limit_pct
            && self.daily_loss_limit_pct < Decimal::ONE)
        {
            return Err(invalid(
                "daily loss thresholds must satisfy 0 < half < halt < flatten < limit < 1",
            ));
        }
        if !(Decimal::ZERO < self.overall_dd_half_risk_pct
            && self.overall_dd_half_risk_pct < self.overall_dd_entry_halt_pct
            && self.overall_dd_entry_halt_pct < self.max_overall_loss_pct
            && self.max_overall_loss_pct < Decimal::ONE)
        {
            return Err(invalid(
                "overall DD thresholds must satisfy 0 < half < halt < max_overall < 1",
            ));
        }
        if let Some(dll) = self.daily_loss_limit_usd {
            if dll <= Decimal::ZERO || dll >= self.initial_balance {
                return Err(invalid(
                    "daily_loss_limit_usd must satisfy 0 < dll < initial_balance",
                ));
            }
        }
        if let Some(mll) = self.max_overall_loss_usd {
            if mll <= Decimal::ZERO || mll >= self.initial_balance {
                return Err(invalid(
                    "max_overall_loss_usd must satisfy 0 < mll < initial_balance",
                ));
            }
        }
        if let TrailingLockMode::AtAmountOnFirstPayout { lock_usd } =
            self.effective_trailing_lock_mode()
        {
            if lock_usd <= Decimal::ZERO {
                return Err(invalid("trailing lock_usd must be positive"));
            }
        }
        if let ConsistencyRule::MaxDayShare {
            max_day_share_pct,
            target_profit_usd,
        } = self.effective_consistency_rule()
        {
            if max_day_share_pct <= Decimal::ZERO || max_day_share_pct > Decimal::ONE {
                return Err(invalid("max_day_share_pct must be in (0, 1]"));
            }
            if target_profit_usd <= Decimal::ZERO {
                return Err(invalid("consistency target_profit_usd must be positive"));
            }
        }
        if self.target_payout_profit_pct <= Decimal::ZERO {
            return Err(invalid("target_payout_profit_pct must be positive"));
        }
        if self.min_day_profit_pct <= Decimal::ZERO {
            return Err(invalid("min_day_profit_pct must be positive"));
        }
        if self.news_buffer_minutes < 0 {
            return Err(invalid("news_buffer_minutes must be non-negative"));
        }
        let effective_group = self.effective_max_group_risk_pct();
        if !(Decimal::ZERO < self.default_risk_per_trade_pct
            && self.default_risk_per_trade_pct <= self.max_risk_per_trade_pct
            && self.max_risk_per_trade_pct <= effective_group
            && effective_group <= self.max_total_open_risk_pct)
        {
            return Err(invalid(
                "risk caps must satisfy 0 < default <= max_trade <= max_group <= max_total",
            ));
        }
        if self.max_open_positions == 0 {
            return Err(invalid("max_open_positions must be at least 1"));
        }
        if let Some(target) = self.profit_target_usd {
            if target <= Decimal::ZERO {
                return Err(invalid("profit_target_usd must be positive"));
            }
        }
        if let Some(scale) = &self.lucid_scale_dll {
            if scale.base_dll_usd <= Decimal::ZERO {
                return Err(invalid("lucid_scale_dll.base_dll_usd must be positive"));
            }
            if scale.trigger_balance_usd < self.initial_balance {
                return Err(invalid(
                    "lucid_scale_dll.trigger_balance_usd must be >= initial_balance",
                ));
            }
            if scale.peak_above_pct <= Decimal::ZERO || scale.peak_above_pct > Decimal::ONE {
                return Err(invalid("lucid_scale_dll.peak_above_pct must be in (0, 1]"));
            }
        }
        if let Some(pr) = &self.payout_rule {
            if pr.min_winning_day_usd < Decimal::ZERO || pr.payout_buffer_usd < Decimal::ZERO {
                return Err(invalid("payout_rule thresholds must be non-negative"));
            }
            if pr.payout_share_pct <= Decimal::ZERO || pr.payout_share_pct > Decimal::ONE {
                return Err(invalid("payout_rule.payout_share_pct must be in (0, 1]"));
            }
            if pr.max_payout_first_usd <= Decimal::ZERO
                || pr.max_payout_subsequent_usd <= Decimal::ZERO
            {
                return Err(invalid("payout_rule max payout caps must be positive"));
            }
        }
        let mut prev_min_profit: Option<Decimal> = None;
        for tier in &self.scaling_tiers {
            if let Some(prev) = prev_min_profit {
                if tier.min_profit_usd <= prev {
                    return Err(invalid(
                        "scaling_tiers must be strictly sorted ascending by min_profit_usd",
                    ));
                }
            }
            if tier.max_micro_contracts < tier.max_mini_contracts {
                return Err(invalid(
                    "scaling_tiers max_micro_contracts must be >= max_mini_contracts",
                ));
            }
            prev_min_profit = Some(tier.min_profit_usd);
        }
        if let Some(win) = &self.session_flat_window {
            let _ = parse_tz(&win.timezone)?;
            let halt = parse_hhmm(&win.entry_halt_local)
                .ok_or_else(|| invalid("session_flat_window.entry_halt_local invalid HH:MM"))?;
            let force = parse_hhmm(&win.force_flat_local)
                .ok_or_else(|| invalid("session_flat_window.force_flat_local invalid HH:MM"))?;
            let cutoff = parse_hhmm(&win.firm_cutoff_local)
                .ok_or_else(|| invalid("session_flat_window.firm_cutoff_local invalid HH:MM"))?;
            let reopen = parse_hhmm(&win.reopen_local)
                .ok_or_else(|| invalid("session_flat_window.reopen_local invalid HH:MM"))?;
            if !(halt < force && force < cutoff && cutoff < reopen) {
                return Err(invalid(
                    "session_flat_window times must satisfy entry_halt < force_flat < firm_cutoff < reopen",
                ));
            }
            if win.reopen_weekday_start.trim().is_empty()
                || win.cutoff_weekday_end.trim().is_empty()
            {
                return Err(invalid(
                    "session_flat_window weekday labels must not be empty",
                ));
            }
        }
        if let Some(ms) = &self.microscalp_guard {
            if ms.max_hold_seconds == 0 {
                return Err(invalid("microscalp_guard.max_hold_seconds must be >= 1"));
            }
            if !(Decimal::ZERO < ms.warn_profit_share_pct
                && ms.warn_profit_share_pct < ms.halt_profit_share_pct
                && ms.halt_profit_share_pct <= Decimal::ONE)
            {
                return Err(invalid(
                    "microscalp_guard shares must satisfy 0 < warn < halt <= 1",
                ));
            }
            if ms.min_exit_hold_seconds < ms.max_hold_seconds {
                return Err(invalid(
                    "microscalp_guard.min_exit_hold_seconds must be >= max_hold_seconds",
                ));
            }
        }
        if let Some(days) = self.inactivity_max_days {
            if days == 0 {
                return Err(invalid("inactivity_max_days must be >= 1"));
            }
        }
        if self.inactivity_min_net_pnl_usd < Decimal::ZERO {
            return Err(invalid("inactivity_min_net_pnl_usd must be non-negative"));
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn loads_fundingpips_zero_25k_profile() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        let profile = PropFirmProfile::from_toml_file(&path).unwrap();

        assert_eq!(profile.id, "fundingpips_zero_25k");
        assert_eq!(profile.initial_balance, dec!(25000.00));
        assert_eq!(profile.reset_timezone, "Etc/GMT-3");
        assert_eq!(profile.daily_loss_limit_pct, dec!(0.0300));
        assert_eq!(profile.max_overall_loss_pct, dec!(0.0500));
        assert_eq!(profile.max_day_share_pct, dec!(0.1500));
        assert_eq!(profile.min_qualifying_days, 7);
        assert_eq!(profile.min_day_profit_pct, dec!(0.0025));
        assert!(profile.trailing_lock_at_initial);
        assert!(profile.daily_profit_lock_enabled);
        assert!(profile.news_blackout_enabled);
        assert_eq!(profile.broker_kind, BrokerKind::Mt5);
        assert_eq!(profile.drawdown_mode, DrawdownMode::IntradayTrailing);
        assert_eq!(profile.daily_loss_kind, DailyLossKind::HardBreach);
        assert_eq!(
            profile.effective_trailing_lock_mode(),
            TrailingLockMode::AtInitialWhenProfitReachesLoss
        );
        assert_eq!(
            profile.effective_consistency_rule(),
            ConsistencyRule::MaxDayShare {
                max_day_share_pct: dec!(0.1500),
                target_profit_usd: dec!(1500.000000),
            }
        );
        assert_eq!(
            profile.effective_daily_loss_limit_usd(dec!(25000)),
            dec!(750.0000)
        );
        assert_eq!(profile.effective_max_overall_loss_usd(), dec!(1250.000000));
        assert_eq!(profile.effective_max_group_risk_pct(), dec!(0.0060));
    }

    #[test]
    fn loads_all_four_lucid_50k_profiles() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/prop_firms");

        let flex_eval =
            PropFirmProfile::from_toml_file(&dir.join("lucid_flex_50k_eval.toml")).unwrap();
        assert_eq!(flex_eval.program_type, ProgramType::FuturesEval);
        assert_eq!(flex_eval.broker_kind, BrokerKind::Nt8);
        assert_eq!(flex_eval.drawdown_mode, DrawdownMode::EodTrailing);
        assert_eq!(flex_eval.daily_loss_kind, DailyLossKind::SoftPause);
        assert_eq!(
            flex_eval.effective_daily_loss_limit_usd(dec!(50000)),
            dec!(1200.00)
        );
        assert_eq!(flex_eval.effective_max_overall_loss_usd(), dec!(2000.00));
        assert_eq!(flex_eval.profit_target_usd, Some(dec!(3000.00)));
        assert!(!flex_eval.news_blackout_enabled);
        assert_eq!(flex_eval.inactivity_max_days, Some(30));
        assert_eq!(flex_eval.scaling_tiers.len(), 3);
        assert_eq!(
            flex_eval.effective_consistency_rule(),
            ConsistencyRule::MaxDayShare {
                max_day_share_pct: dec!(0.4000),
                target_profit_usd: dec!(3000.00),
            }
        );

        let flex_funded =
            PropFirmProfile::from_toml_file(&dir.join("lucid_flex_50k_funded.toml")).unwrap();
        assert_eq!(flex_funded.program_type, ProgramType::FuturesFunded);
        assert_eq!(
            flex_funded.effective_trailing_lock_mode(),
            TrailingLockMode::AtAmountOnFirstPayout {
                lock_usd: dec!(50100.00),
            }
        );
        assert_eq!(
            flex_funded.effective_consistency_rule(),
            ConsistencyRule::None
        );
        assert!(!flex_funded.daily_profit_lock_enabled);
        let pr = flex_funded.payout_rule.as_ref().unwrap();
        assert_eq!(pr.min_winning_days, 5);
        assert_eq!(pr.min_winning_day_usd, dec!(150.00));
        assert_eq!(pr.payout_share_pct, dec!(0.50));
        assert_eq!(pr.max_payouts_to_live, Some(5));

        let pro_eval =
            PropFirmProfile::from_toml_file(&dir.join("lucid_pro_50k_eval.toml")).unwrap();
        assert_eq!(pro_eval.program_type, ProgramType::FuturesEval);
        assert_eq!(pro_eval.effective_consistency_rule(), ConsistencyRule::None);
        assert!(pro_eval.scaling_tiers.is_empty());

        let pro_funded =
            PropFirmProfile::from_toml_file(&dir.join("lucid_pro_50k_funded.toml")).unwrap();
        assert_eq!(pro_funded.program_type, ProgramType::FuturesFunded);
        assert_eq!(
            pro_funded.effective_trailing_lock_mode(),
            TrailingLockMode::None
        );
        assert!(pro_funded.lucid_scale_dll.is_some());
        assert_eq!(pro_funded.payout_rule.as_ref().unwrap().cycle_days, Some(3));
        assert_eq!(
            pro_funded.payout_rule.as_ref().unwrap().payout_buffer_usd,
            dec!(2100.00)
        );
        assert!(pro_funded.scaling_tiers.is_empty());
    }

    #[test]
    fn rejects_invalid_flat_window_scaling_and_microscalp_configs() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/prop_firms");
        let base = PropFirmProfile::from_toml_file(&dir.join("lucid_flex_50k_eval.toml")).unwrap();

        let mut bad_win = base.clone();
        bad_win
            .session_flat_window
            .as_mut()
            .unwrap()
            .force_flat_local = "16:25".to_owned();
        assert!(bad_win.validate().is_err());

        let mut bad_tiers = base.clone();
        bad_tiers.scaling_tiers.reverse();
        assert!(bad_tiers.validate().is_err());

        let mut bad_ms = base;
        bad_ms
            .microscalp_guard
            .as_mut()
            .unwrap()
            .min_exit_hold_seconds = 3;
        assert!(bad_ms.validate().is_err());
    }
}
