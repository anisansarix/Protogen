//! Unified compliance evaluator combining daily DD, trailing-lock overall DD,
//! consistency/Daily Profit Lock, and currency-aware news blackout checks.

use chrono::{DateTime, Utc};
use pg_core::decimal::{checked_div, checked_mul, checked_sub, round_money};
use pg_core::{Currency, PropFirmProfile};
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
    /// New entries blocked by DD buffer halt or news blackout.
    EntryHalted,
    /// Daily loss exceeded emergency flatten buffer; flatten open positions.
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
    /// Remaining daily loss buffer before firm breach (USD).
    pub daily_loss_room_usd: Decimal,

    /// Active overall trailing/locked drawdown floor (USD).
    pub trailing_floor_usd: Decimal,
    /// Whether trailing floor has locked permanently at `initial_balance`.
    pub trailing_locked: bool,
    /// Remaining overall DD buffer above `trailing_floor_usd` (USD).
    pub overall_dd_room_usd: Decimal,
    /// Overall DD budget used relative to `max_overall_loss_pct` (USD, `>= 0`).
    pub overall_dd_used_usd: Decimal,
    /// Overall DD budget used as a fraction of `initial_balance`.
    pub overall_dd_used_pct: Decimal,

    /// Consistency, Daily Profit Lock, and qualifying-day details.
    pub consistency: ConsistencySnapshot,
    /// News blackout evaluation for the queried instrument pair.
    pub news_gate: NewsGate,
    /// Explicit machine/human-readable reasons blocking new entries.
    pub block_reasons: Vec<String>,
}

/// Evaluates all prop-firm rules for an account and optional target instrument legs.
///
/// Updates `state` in memory (rollover, HWM, trailing lock, daily profit lock latch) —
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
    let daily_limit_usd = checked_mul(
        state.sod_equity,
        profile.daily_loss_limit_pct,
        "daily_limit_usd",
    )?;
    let daily_floor_usd = checked_sub(state.sod_equity, daily_limit_usd, "daily_floor_usd")?;
    let daily_loss_used_usd = round_money(
        checked_sub(state.sod_equity, current_equity, "daily_loss_used_usd")?.max(Decimal::ZERO),
    );
    let daily_loss_used_pct = if state.sod_equity > Decimal::ZERO {
        checked_div(daily_loss_used_usd, state.sod_equity, "daily_loss_used_pct")?
    } else {
        Decimal::ONE
    };
    let daily_loss_room_usd = round_money(checked_sub(
        current_equity,
        daily_floor_usd,
        "daily_loss_room_usd",
    )?);

    // Overall trailing/locked DD metrics.
    // Once locked at initial_balance, room is measured strictly against the locked floor so
    // profitable pullbacks above the floor do NOT falsely inflate DD used.
    let max_overall_loss_usd = checked_mul(
        profile.initial_balance,
        profile.max_overall_loss_pct,
        "max_overall_loss_usd",
    )?;
    let trailing_floor_usd = round_money(state.trailing_floor(profile)?);
    let overall_dd_room_usd = round_money(checked_sub(
        current_equity,
        trailing_floor_usd,
        "overall_dd_room_usd",
    )?);
    let overall_dd_used_usd = round_money(
        checked_sub(
            max_overall_loss_usd,
            overall_dd_room_usd,
            "overall_dd_used_usd",
        )?
        .max(Decimal::ZERO),
    );
    let overall_dd_used_pct = checked_div(
        overall_dd_used_usd,
        profile.initial_balance,
        "overall_dd_used_pct",
    )?;

    // Consistency & Daily Profit Lock.
    let consistency = evaluate_consistency(profile, state, current_equity)?;
    if consistency.daily_profit_locked {
        state.lock_daily_profit();
    }

    // Currency-aware news blackout gate.
    let news_gate = match target_pair {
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
    };

    let mut block_reasons = Vec::new();
    let mut should_emergency_flatten = false;
    let mut status = ComplianceStatus::Safe;
    let mut risk_multiplier = Decimal::ONE;

    let daily_breached = daily_loss_used_pct >= profile.daily_loss_limit_pct;
    let overall_breached = current_equity <= trailing_floor_usd;

    if daily_breached || overall_breached {
        status = ComplianceStatus::Breached;
        risk_multiplier = Decimal::ZERO;
        should_emergency_flatten = true;
        if daily_breached {
            block_reasons.push("daily loss limit breached".to_owned());
        }
        if overall_breached {
            block_reasons.push("overall trailing drawdown breached".to_owned());
        }
    } else if daily_loss_used_pct >= profile.daily_loss_flatten_pct {
        status = ComplianceStatus::EmergencyFlatten;
        risk_multiplier = Decimal::ZERO;
        should_emergency_flatten = true;
        block_reasons.push("daily loss emergency flatten threshold reached".to_owned());
    } else {
        if daily_loss_used_pct >= profile.daily_loss_entry_halt_pct {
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
            block_reasons.push("daily profit lock active (15% consistency guard)".to_owned());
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
            && (daily_loss_used_pct > profile.daily_loss_half_risk_pct
                || overall_dd_used_pct > profile.overall_dd_half_risk_pct)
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
        trailing_locked: state.trailing_locked,
        overall_dd_room_usd,
        overall_dd_used_usd,
        overall_dd_used_pct,
        consistency,
        news_gate,
        block_reasons,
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
