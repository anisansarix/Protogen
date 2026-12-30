//! Unified compliance evaluator combining daily DD (hard breach or soft pause + LucidScale),
//! intraday/EOD trailing-lock overall DD, consistency/Daily Profit Lock, session flat windows,
//! anti-microscalping sticky latch, inactivity tracking, and optional currency-aware news gates.

use chrono::{DateTime, Utc};
use pg_core::decimal::{checked_div, checked_sub, round_money};
use pg_core::{is_in_flat_window, seconds_until_cutoff, Currency, DailyLossKind, PropFirmProfile};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

use crate::consistency::{evaluate_consistency, ConsistencySnapshot};
use crate::error::ComplianceError;
use crate::news::{check_news_blackout, NewsCalendarStatus, NewsGate};
use crate::state::AccountComplianceState;

/// Traffic-light compliance status for UI, API, backtester, and live engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComplianceStatus {
    /// Normal operation at full base risk (`1.0x`).
    Safe,
    /// Elevated DD used; risk automatically scaled to `0.5x`.
    CautionHalfRisk,
    /// New entries paused because the consistency-safe Daily Profit Lock was hit.
    DailyProfitLocked,
    /// New entries blocked by DD buffer halt, soft DLL latch, flat window, eval pass,
    /// microscalp latch, or news blackout.
    EntryHalted,
    /// Daily loss exceeded emergency flatten buffer, soft DLL tripped, or force-flat window active.
    EmergencyFlatten,
    /// Hard firm daily or overall loss limit breached.
    Breached,
}

/// Complete compliance evaluation result returned by [`evaluate_compliance`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceDecision {
    /// Traffic-light status.
    pub status: ComplianceStatus,
    /// Whether opening a new trade is permitted right now.
    pub can_open_new_entry: bool,
    /// Whether emergency position flatten should execute immediately.
    pub should_emergency_flatten: bool,
    /// Dynamic risk scaling factor (`1.0`, `0.5`, or `0.0`).
    pub risk_multiplier: Decimal,

    /// Daily loss currently used (USD, `>= 0`).
    pub daily_loss_used_usd: Decimal,
    /// Daily loss currently used as a fraction of `sod_equity`.
    pub daily_loss_used_pct: Decimal,
    /// Remaining daily loss buffer before firm limit (USD).
    pub daily_loss_room_usd: Decimal,

    /// Active overall trailing/locked drawdown floor (USD).
    pub trailing_floor_usd: Decimal,
    /// Whether trailing floor has locked permanently.
    pub trailing_locked: bool,
    /// Remaining overall DD buffer above `trailing_floor_usd` (USD).
    pub overall_dd_room_usd: Decimal,
    /// Overall DD budget used relative to `max_overall_loss_usd` (USD, `>= 0`).
    pub overall_dd_used_usd: Decimal,
    /// Overall DD budget used as a fraction of `initial_balance`.
    pub overall_dd_used_pct: Decimal,

    /// Consistency, Daily Profit Lock, and payout-eligibility details.
    pub consistency: ConsistencySnapshot,
    /// News blackout evaluation for the queried instrument pair.
    pub news_gate: NewsGate,
    /// Explicit machine/human-readable reasons blocking new entries.
    pub block_reasons: Vec<String>,

    /// Effective daily loss limit in USD (handles fixed USD overrides and LucidScale DLL).
    #[serde(default)]
    pub active_daily_loss_limit_usd: Decimal,
    /// Whether soft DLL pause has tripped for the current session.
    #[serde(default)]
    pub soft_dll_tripped: bool,
    /// Whether `now_utc` falls inside the session entry-halt or closed window.
    #[serde(default)]
    pub in_entry_halt_window: bool,
    /// Whether `now_utc` falls inside the session force-flat window.
    #[serde(default)]
    pub in_force_flat_window: bool,
    /// Seconds remaining until the firm mandatory flat cutoff (`None` if no flat window).
    #[serde(default)]
    pub seconds_until_flat_cutoff: Option<i64>,
    /// Account-lifetime net profit share from trades held `<= max_hold_seconds`.
    #[serde(default)]
    pub microscalp_profit_share_pct: Decimal,
    /// Whether the sticky anti-microscalping entry halt is currently latched.
    #[serde(default)]
    pub microscalp_halt_latched: bool,
    /// Fixed locked MLL floor in USD once permanently locked (`None` if unlocked).
    #[serde(default)]
    pub mll_locked_at_usd: Option<Decimal>,
    /// Whether an evaluation account has reached its profit target.
    #[serde(default)]
    pub eval_passed: bool,
    /// Calendar days remaining before 30-day inactivity deletion (`None` when disabled).
    #[serde(default)]
    pub days_until_inactivity_deletion: Option<i64>,
}

/// Evaluates all prop-firm rules for an account and optional target instrument legs.
///
/// Precedence order:
/// 1. `Breached`: `current_equity <= trailing_floor_usd`, OR (`HardBreach` daily loss hit).
/// 2. `EmergencyFlatten`: (`SoftPause` daily loss hit — sets `soft_dll_tripped = true`, NEVER
///    `Breached` while above `trailing_floor_usd`), daily flatten buffer hit, or force-flat window.
/// 3. `EntryHalted` / `DailyProfitLocked`: `soft_dll_tripped`, `eval_passed`,
///    `microscalp_halt_latched`, entry-halt/closed window, DD halt buffers, consistency daily lock,
///    or (`news_blackout_enabled && news_blocked`).
/// 4. `CautionHalfRisk`: DD caution thresholds exceeded (`risk_multiplier = 0.5`).
/// 5. `Safe`: `risk_multiplier = 1.0`.
///
/// Updates `state` in memory (rollover, HWM, trailing lock, soft DLL latch, daily profit lock) —
/// callers in live execution MUST persist `state` atomically to SQLite after calling.
pub fn evaluate_compliance(
    profile: &PropFirmProfile,
    state: &mut AccountComplianceState,
    current_balance: Decimal,
    current_equity: Decimal,
    now_utc: DateTime<Utc>,
    target_pair: Option<(Currency, Currency)>,
    news_status: &NewsCalendarStatus,
) -> Result<ComplianceDecision, ComplianceError> {
    let _rolled = state.sync_equity(profile, current_balance, current_equity, now_utc)?;

    // Daily loss metrics (floating + closed vs. sod_equity).
    let active_daily_loss_limit_usd = state.active_daily_loss_limit_usd(profile)?;
    let daily_floor_usd = checked_sub(
        state.sod_equity,
        active_daily_loss_limit_usd,
        "daily_floor_usd",
    )?;
    let daily_loss_used_usd = round_money(
        checked_sub(state.sod_equity, current_equity, "daily_loss_used_usd")?.max(Decimal::ZERO),
    );
    let daily_loss_used_pct = if state.sod_equity > Decimal::ZERO {
        checked_div(daily_loss_used_usd, state.sod_equity, "daily_loss_used_pct")?
    } else {
        Decimal::ONE
    };
    let daily_loss_room_raw = checked_sub(current_equity, daily_floor_usd, "daily_loss_room_usd")?;
    let daily_loss_room_usd = round_money(daily_loss_room_raw);

    // Overall trailing/locked DD metrics (compare on exact unrounded values; round for display).
    let max_overall_loss_usd = profile.effective_max_overall_loss_usd();
    let trailing_floor_raw = state.trailing_floor(profile)?;
    let trailing_floor_usd = round_money(trailing_floor_raw);
    let overall_dd_room_raw =
        checked_sub(current_equity, trailing_floor_raw, "overall_dd_room_usd")?;
    let overall_dd_room_usd = round_money(overall_dd_room_raw);
    let overall_dd_used_raw = checked_sub(
        max_overall_loss_usd,
        overall_dd_room_raw,
        "overall_dd_used_usd",
    )?
    .max(Decimal::ZERO);
    let overall_dd_used_usd = round_money(overall_dd_used_raw);
    let overall_dd_used_pct = checked_div(
        overall_dd_used_raw,
        profile.initial_balance,
        "overall_dd_used_pct",
    )?;
    // When a USD override or LucidScale DLL is active, scale threshold fractions proportionally
    // to active_daily_loss_limit_usd instead of stale sod_equity percentages.
    let uses_scaled_dll =
        profile.daily_loss_limit_usd.is_some() || profile.lucid_scale_dll.is_some();
    let dll_ratio = if uses_scaled_dll && active_daily_loss_limit_usd > Decimal::ZERO {
        checked_div(
            daily_loss_used_usd,
            active_daily_loss_limit_usd,
            "daily_loss_dll_ratio",
        )?
    } else {
        Decimal::ZERO
    };
    let half_risk_hit = if uses_scaled_dll {
        let frac = checked_div(
            profile.daily_loss_half_risk_pct,
            profile.daily_loss_limit_pct,
            "dll_half_frac",
        )?;
        dll_ratio > frac
    } else {
        daily_loss_used_pct > profile.daily_loss_half_risk_pct
    };
    let entry_halt_hit = if uses_scaled_dll {
        let frac = checked_div(
            profile.daily_loss_entry_halt_pct,
            profile.daily_loss_limit_pct,
            "dll_halt_frac",
        )?;
        dll_ratio >= frac
    } else {
        daily_loss_used_pct >= profile.daily_loss_entry_halt_pct
    };
    let flatten_hit = if uses_scaled_dll {
        let frac = checked_div(
            profile.daily_loss_flatten_pct,
            profile.daily_loss_limit_pct,
            "dll_flatten_frac",
        )?;
        dll_ratio >= frac
    } else {
        daily_loss_used_pct >= profile.daily_loss_flatten_pct
    };

    // Consistency, Daily Profit Lock & payout eligibility.
    let consistency = evaluate_consistency(profile, state, current_equity)?;
    if consistency.daily_profit_locked {
        state.lock_daily_profit();
    }

    // Optional currency-aware news blackout gate (never blocks when disabled).
    let news_gate = if !profile.news_blackout_enabled {
        NewsGate::Clear
    } else {
        match target_pair {
            Some((base, quote)) => check_news_blackout(
                base,
                quote,
                now_utc,
                profile.news_buffer_minutes,
                news_status,
            ),
            None => match news_status {
                NewsCalendarStatus::Fresh { .. } => NewsGate::Clear,
                NewsCalendarStatus::Stale { .. } | NewsCalendarStatus::Unavailable => {
                    NewsGate::BlockedUnknownCalendar
                }
            },
        }
    };

    // Session flat-window gate (DST-aware in configured timezone, e.g., America/New_York).
    let (in_entry_halt_window, in_force_flat_window) = profile
        .session_flat_window
        .as_ref()
        .map_or((false, false), |win| is_in_flat_window(now_utc, win));
    let seconds_until_flat_cutoff = profile
        .session_flat_window
        .as_ref()
        .and_then(|win| seconds_until_cutoff(now_utc, win));

    let microscalp_profit_share_pct = state.microscalp_profit_share_pct();
    let days_until_inactivity_deletion = consistency.days_until_inactivity_deletion;

    let mut block_reasons = Vec::new();
    let mut should_emergency_flatten = false;
    let mut status = ComplianceStatus::Safe;
    let mut risk_multiplier = Decimal::ONE;

    let overall_breached = current_equity <= trailing_floor_raw;
    let daily_hard_breached = profile.daily_loss_kind == DailyLossKind::HardBreach
        && daily_loss_used_usd >= active_daily_loss_limit_usd;
    let soft_dll_hit = profile.daily_loss_kind == DailyLossKind::SoftPause
        && daily_loss_used_usd >= active_daily_loss_limit_usd;

    if overall_breached || daily_hard_breached {
        status = ComplianceStatus::Breached;
        risk_multiplier = Decimal::ZERO;
        should_emergency_flatten = true;
        if daily_hard_breached {
            block_reasons.push("daily loss limit breached".to_owned());
        }
        if overall_breached {
            block_reasons.push("overall trailing drawdown breached".to_owned());
        }
    } else if soft_dll_hit || flatten_hit || in_force_flat_window {
        if soft_dll_hit {
            state.soft_dll_tripped = true;
            block_reasons.push("soft daily loss limit tripped (flatten & pause)".to_owned());
        }
        if flatten_hit {
            block_reasons.push("daily loss emergency flatten threshold reached".to_owned());
        }
        if in_force_flat_window {
            block_reasons.push("session mandatory force-flat window active".to_owned());
        }
        status = ComplianceStatus::EmergencyFlatten;
        risk_multiplier = Decimal::ZERO;
        should_emergency_flatten = true;
    } else {
        if state.soft_dll_tripped {
            status = ComplianceStatus::EntryHalted;
            risk_multiplier = Decimal::ZERO;
            block_reasons.push("soft daily loss limit tripped (paused until reopen)".to_owned());
        }
        if state.eval_passed {
            status = ComplianceStatus::EntryHalted;
            risk_multiplier = Decimal::ZERO;
            block_reasons.push("evaluation profit target reached (awaiting promotion)".to_owned());
        }
        if state.microscalp_halt_latched {
            status = ComplianceStatus::EntryHalted;
            risk_multiplier = Decimal::ZERO;
            block_reasons.push(
                "anti-microscalping profit-share halt latched (human reset required)".to_owned(),
            );
        }
        if in_entry_halt_window {
            status = ComplianceStatus::EntryHalted;
            risk_multiplier = Decimal::ZERO;
            block_reasons.push("session flat/closed entry-halt window active".to_owned());
        }
        if entry_halt_hit {
            status = ComplianceStatus::EntryHalted;
            risk_multiplier = Decimal::ZERO;
            block_reasons.push("daily loss entry halt reached".to_owned());
        }
        if overall_dd_used_pct >= profile.overall_dd_entry_halt_pct {
            status = ComplianceStatus::EntryHalted;
            risk_multiplier = Decimal::ZERO;
            block_reasons.push("overall DD entry halt reached".to_owned());
        }
        if consistency.daily_profit_locked {
            if status == ComplianceStatus::Safe {
                status = ComplianceStatus::DailyProfitLocked;
            }
            risk_multiplier = Decimal::ZERO;
            block_reasons.push("daily profit lock active (consistency guard)".to_owned());
        }
        match &news_gate {
            NewsGate::Clear => {}
            NewsGate::BlockedEvent {
                title, currency, ..
            } => {
                if status == ComplianceStatus::Safe {
                    status = ComplianceStatus::EntryHalted;
                }
                risk_multiplier = Decimal::ZERO;
                block_reasons.push(format!("news blackout active: {currency} {title}"));
            }
            NewsGate::BlockedUnknownCalendar => {
                if status == ComplianceStatus::Safe {
                    status = ComplianceStatus::EntryHalted;
                }
                risk_multiplier = Decimal::ZERO;
                block_reasons.push("news calendar stale or unavailable (fail-closed)".to_owned());
            }
        }

        // Dynamic half-risk scaling when caution thresholds are exceeded and no hard block exists.
        if risk_multiplier > Decimal::ZERO
            && (half_risk_hit || overall_dd_used_pct > profile.overall_dd_half_risk_pct)
        {
            status = ComplianceStatus::CautionHalfRisk;
            risk_multiplier = dec!(0.5);
        }
    }

    let can_open_new_entry = block_reasons.is_empty() && risk_multiplier > Decimal::ZERO;

    Ok(ComplianceDecision {
        status,
        can_open_new_entry,
        should_emergency_flatten,
        risk_multiplier,
        daily_loss_used_usd,
        daily_loss_used_pct,
        daily_loss_room_usd,
        trailing_floor_usd,
        trailing_locked: state.trailing_locked || state.mll_locked_at_usd.is_some(),
        overall_dd_room_usd,
        overall_dd_used_usd,
        overall_dd_used_pct,
        consistency,
        news_gate,
        block_reasons,
        active_daily_loss_limit_usd,
        soft_dll_tripped: state.soft_dll_tripped,
        in_entry_halt_window,
        in_force_flat_window,
        seconds_until_flat_cutoff,
        microscalp_profit_share_pct,
        microscalp_halt_latched: state.microscalp_halt_latched,
        mll_locked_at_usd: state.mll_locked_at_usd,
        eval_passed: state.eval_passed,
        days_until_inactivity_deletion,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use std::path::PathBuf;

    use super::*;

    fn load_fp() -> PropFirmProfile {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        PropFirmProfile::from_toml_file(&path).unwrap()
    }

    fn fresh_empty_calendar(now: DateTime<Utc>) -> NewsCalendarStatus {
        NewsCalendarStatus::Fresh {
            events: vec![],
            updated_at_utc: now,
        }
    }

    #[test]
    fn daily_loss_thresholds_escalate_cleanly() {
        let profile = load_fp();
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap();
        let cal = fresh_empty_calendar(now);

        // Safe: -0.5% ($24,875)
        let mut s = AccountComplianceState::new("fp1", &profile, now).unwrap();
        let d = evaluate_compliance(&profile, &mut s, dec!(24875), dec!(24875), now, None, &cal)
            .unwrap();
        assert_eq!(d.status, ComplianceStatus::Safe);
        assert_eq!(d.risk_multiplier, dec!(1));
        assert!(d.can_open_new_entry);

        // Half-risk: -1.4% ($24,650)
        let d = evaluate_compliance(&profile, &mut s, dec!(24650), dec!(24650), now, None, &cal)
            .unwrap();
        assert_eq!(d.status, ComplianceStatus::CautionHalfRisk);
        assert_eq!(d.risk_multiplier, dec!(0.5));
        assert!(d.can_open_new_entry);

        // Entry halt: -2.0% ($24,500)
        let d = evaluate_compliance(&profile, &mut s, dec!(24500), dec!(24500), now, None, &cal)
            .unwrap();
        assert_eq!(d.status, ComplianceStatus::EntryHalted);
        assert!(!d.can_open_new_entry);
        assert!(!d.should_emergency_flatten);

        // Emergency flatten: -2.6% ($24,350)
        let d = evaluate_compliance(&profile, &mut s, dec!(24350), dec!(24350), now, None, &cal)
            .unwrap();
        assert_eq!(d.status, ComplianceStatus::EmergencyFlatten);
        assert!(d.should_emergency_flatten);
        assert!(!d.can_open_new_entry);

        // Breached: -3.0% ($24,250)
        let d = evaluate_compliance(&profile, &mut s, dec!(24250), dec!(24250), now, None, &cal)
            .unwrap();
        assert_eq!(d.status, ComplianceStatus::Breached);
        assert!(d.should_emergency_flatten);
    }

    #[test]
    fn locked_profitable_account_pullback_uses_locked_floor_room() {
        let profile = load_fp();
        let day1 = Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap();
        let day2 = Utc.with_ymd_and_hms(2026, 6, 16, 10, 0, 0).unwrap();
        let cal = fresh_empty_calendar(day2);

        let mut s = AccountComplianceState::new("fp1", &profile, day1).unwrap();
        s.sync_equity(&profile, dec!(27000), dec!(27000), day1)
            .unwrap();
        assert!(s.trailing_locked);

        // Day 2 starts at $27,000, pulls back $250 to $26,750 -> STILL $1,750 above locked $25,000 floor!
        let d = evaluate_compliance(&profile, &mut s, dec!(26750), dec!(26750), day2, None, &cal)
            .unwrap();
        assert_eq!(d.trailing_floor_usd, dec!(25000.00));
        assert_eq!(d.overall_dd_room_usd, dec!(1750.00));
        assert_eq!(d.overall_dd_used_usd, dec!(0.00));
        assert_eq!(d.status, ComplianceStatus::Safe);
        assert_eq!(d.risk_multiplier, dec!(1));
    }

    #[test]
    fn daily_profit_lock_pauses_entries_without_emergency_flatten() {
        let profile = load_fp();
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap();
        let cal = fresh_empty_calendar(now);

        let mut s = AccountComplianceState::new("fp1", &profile, now).unwrap();
        let d = evaluate_compliance(&profile, &mut s, dec!(25225), dec!(25225), now, None, &cal)
            .unwrap();
        assert_eq!(d.status, ComplianceStatus::DailyProfitLocked);
        assert!(!d.can_open_new_entry);
        assert!(!d.should_emergency_flatten);
        assert!(s.daily_profit_locked);
    }
}
