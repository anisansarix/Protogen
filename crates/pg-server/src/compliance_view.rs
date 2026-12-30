//! Single-source-of-truth compliance & currency-exposure summary builder
//! shared by `pg-server` HTTP endpoints, WebSocket pushes, and brief exports.

use std::collections::BTreeMap;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceStatus, NewsCalendarStatus,
};
use pg_core::{
    decimal::round_money, BrokerKind, Currency, DailyLossKind, DrawdownMode, OpenPosition,
    PropFirmProfile,
};
use pg_risk::{resolve_scaling_cap_micros, CorrelationExposureMatrix, CurrencyExposureMatrix};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::sqlite_store::StoredAccountRecord;

fn parse_broker_kind(raw: &str, fallback: BrokerKind) -> BrokerKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "mt5" => BrokerKind::Mt5,
        "nt8" => BrokerKind::Nt8,
        "sim" => BrokerKind::Sim,
        _ => fallback,
    }
}

/// Canonical compliance + exposure DTO returned by `GET /api/v1/accounts/:id/compliance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountComplianceSummaryDto {
    /// Account identifier.
    pub account_id: String,
    /// Account display name.
    pub account_name: String,
    /// Firm reset timezone (`Etc/GMT-3` or `America/New_York`).
    pub reset_timezone: String,
    /// Overall compliance traffic-light status.
    pub status: ComplianceStatus,
    /// Whether new entries are permitted by compliance rules (before kill switch).
    pub can_open_new_entry: bool,
    /// Whether emergency flatten threshold has been reached.
    pub should_emergency_flatten: bool,
    /// Active risk multiplier (`1.00`, `0.50`, or `0.00`).
    pub risk_multiplier: Decimal,
    /// Whether operator kill switch is persisted active.
    pub kill_switch_active: bool,
    /// Operator kill switch reason.
    pub kill_switch_reason: String,
    /// Starting balance.
    pub initial_balance: Decimal,
    /// Start-of-day equity.
    pub sod_equity: Decimal,
    /// Current floating equity (falls back to `sod_equity` when bridge disconnected).
    pub current_equity: Decimal,
    /// High-water mark equity.
    pub high_water_mark: Decimal,
    /// Current trailing DD floor price/balance.
    pub trailing_floor_usd: Decimal,
    /// Whether trailing floor is permanently locked.
    pub trailing_locked: bool,
    /// Daily loss used (USD).
    pub daily_loss_used_usd: Decimal,
    /// Daily loss room remaining before firm limit (USD).
    pub daily_loss_room_usd: Decimal,
    /// Overall drawdown used (fraction `[0, 1]`).
    pub overall_dd_used_pct: Decimal,
    /// Overall drawdown room remaining before firm limit (USD).
    pub overall_dd_room_usd: Decimal,
    /// Best single day share of total/cycle profit (fraction).
    pub best_day_share_pct: Decimal,
    /// Remaining daily profit allowance before Daily Profit Lock triggers (USD).
    pub remaining_daily_profit_allowance_usd: Option<Decimal>,
    /// Whether Daily Profit Lock is active.
    pub daily_profit_locked: bool,
    /// Qualifying profitable days completed in current payout window.
    pub qualifying_days: u32,
    /// Qualifying profitable days required by the firm profile.
    pub required_qualifying_days: u32,
    /// Minimum daily profit USD required to qualify a day.
    pub min_day_profit_usd: Decimal,
    /// Net signed currency exposure (`USD`, `EUR`, `GBP`, `JPY`, ...).
    pub net_exposure: BTreeMap<Currency, Decimal>,
    /// Correlation-group exposure matrix across open/pending positions.
    pub correlation_exposure: CorrelationExposureMatrix,
    /// Explicit compliance or kill-switch block reasons.
    pub block_reasons: Vec<String>,

    /// Overall drawdown mode (`intraday_trailing` or `eod_trailing`).
    pub drawdown_mode: DrawdownMode,
    /// Daily loss enforcement kind (`hard_breach` or `soft_pause`).
    pub daily_loss_kind: DailyLossKind,
    /// Active daily loss limit in USD (handles fixed USD overrides and LucidScale DLL).
    pub active_daily_loss_limit_usd: Decimal,
    /// Whether soft DLL pause has tripped for the current session.
    pub soft_dll_tripped: bool,
    /// Highest closed end-of-day balance observed.
    pub eod_balance_hwm: Decimal,
    /// Fixed locked MLL floor in USD once permanently locked.
    pub mll_locked_at_usd: Option<Decimal>,
    /// Active scaling-tier maximum micro-equivalent contracts (`None` when uncapped).
    pub scaling_cap_micros: Option<u32>,
    /// Whether `now_utc` falls inside the session entry-halt or closed window.
    pub in_entry_halt_window: bool,
    /// Whether `now_utc` falls inside the session force-flat window.
    pub in_force_flat_window: bool,
    /// Seconds remaining until the firm mandatory flat cutoff (`None` when no flat window).
    pub seconds_until_flat_cutoff: Option<i64>,
    /// Whether a consistency cap is active on this profile.
    pub consistency_enabled: bool,
    /// Account-lifetime best-day share of total positive profit.
    pub lifetime_best_day_share_pct: Decimal,
    /// Whether the required payout balance buffer has been met.
    pub payout_buffer_met: bool,
    /// Exact withdrawable payout amount after buffer, share, and payout cap.
    pub withdrawable_payout_usd: Decimal,
    /// Number of payout requests already recorded on this account.
    pub payout_count: u32,
    /// Whether an evaluation account has reached its profit target.
    pub eval_passed: bool,
    /// Account-lifetime net profit share from trades held `<= max_hold_seconds`.
    pub microscalp_profit_share_pct: Decimal,
    /// Whether the sticky anti-microscalping entry halt is currently latched.
    pub microscalp_halt_latched: bool,
    /// Calendar days remaining before 30-day inactivity deletion (`None` when disabled).
    pub days_until_inactivity_deletion: Option<i64>,
    /// Execution bridge backend kind (`mt5`, `nt8`, or `sim`).
    pub broker_kind: BrokerKind,
}

/// Evaluates an account's compliance summary strictly through `pg-compliance` + `pg-risk`.
#[allow(clippy::too_many_arguments)]
pub fn build_compliance_summary(
    account: &StoredAccountRecord,
    state: &AccountComplianceState,
    profile: &PropFirmProfile,
    current_balance: Decimal,
    current_equity: Decimal,
    open_positions: &[OpenPosition],
    news_status: &NewsCalendarStatus,
    kill_switch_active: bool,
    kill_switch_reason: &str,
    now_utc: DateTime<Utc>,
) -> Result<AccountComplianceSummaryDto, String> {
    let mut working = state.clone();
    let decision = evaluate_compliance(
        profile,
        &mut working,
        current_balance,
        current_equity,
        now_utc,
        None,
        news_status,
    )
    .map_err(|err| err.to_string())?;

    let initial_balance =
        Decimal::from_str(&account.initial_balance).unwrap_or(profile.initial_balance);
    let closed_profit_usd = current_balance - initial_balance;
    let scaling_cap_micros = resolve_scaling_cap_micros(closed_profit_usd, &profile.scaling_tiers);
    let net_exposure = CurrencyExposureMatrix::from_positions(open_positions).net_by_currency;
    let correlation_exposure = CorrelationExposureMatrix::from_positions(open_positions);

    let mut block_reasons = decision.block_reasons.clone();
    let mut can_open = decision.can_open_new_entry;
    let mut risk_mult = decision.risk_multiplier;
    let mut status = decision.status;

    if kill_switch_active {
        can_open = false;
        risk_mult = Decimal::ZERO;
        status = ComplianceStatus::EntryHalted;
        block_reasons.push(if kill_switch_reason.is_empty() {
            "operator kill switch active".to_owned()
        } else {
            format!("kill switch active: {kill_switch_reason}")
        });
    }

    let daily_limit_usd = decision.active_daily_loss_limit_usd;
    let daily_loss_room_usd =
        round_money((daily_limit_usd - decision.daily_loss_used_usd).max(Decimal::ZERO));
    let overall_dd_room_usd =
        round_money((current_equity - decision.trailing_floor_usd).max(Decimal::ZERO));
    let remaining_daily_profit_allowance_usd = if decision.consistency.consistency_enabled {
        Some(decision.consistency.remaining_daily_profit_room_usd)
    } else {
        None
    };

    Ok(AccountComplianceSummaryDto {
        account_id: account.id.clone(),
        account_name: account.name.clone(),
        reset_timezone: account.reset_timezone.clone(),
        status,
        can_open_new_entry: can_open,
        should_emergency_flatten: decision.should_emergency_flatten,
        risk_multiplier: risk_mult,
        kill_switch_active,
        kill_switch_reason: kill_switch_reason.to_owned(),
        initial_balance,
        sod_equity: working.sod_equity,
        current_equity,
        high_water_mark: working.high_water_mark,
        trailing_floor_usd: decision.trailing_floor_usd,
        trailing_locked: decision.trailing_locked,
        daily_loss_used_usd: decision.daily_loss_used_usd,
        daily_loss_room_usd,
        overall_dd_used_pct: decision.overall_dd_used_pct,
        overall_dd_room_usd,
        best_day_share_pct: decision.consistency.best_day_share_pct,
        remaining_daily_profit_allowance_usd,
        daily_profit_locked: working.daily_profit_locked,
        qualifying_days: decision.consistency.qualifying_days,
        required_qualifying_days: decision.consistency.required_qualifying_days,
        min_day_profit_usd: decision.consistency.min_day_profit_usd,
        net_exposure,
        correlation_exposure,
        block_reasons,
        drawdown_mode: profile.drawdown_mode,
        daily_loss_kind: profile.daily_loss_kind,
        active_daily_loss_limit_usd: decision.active_daily_loss_limit_usd,
        soft_dll_tripped: decision.soft_dll_tripped,
        eod_balance_hwm: working.eod_balance_hwm,
        mll_locked_at_usd: decision.mll_locked_at_usd,
        scaling_cap_micros,
        in_entry_halt_window: decision.in_entry_halt_window,
        in_force_flat_window: decision.in_force_flat_window,
        seconds_until_flat_cutoff: decision.seconds_until_flat_cutoff,
        consistency_enabled: decision.consistency.consistency_enabled,
        lifetime_best_day_share_pct: decision.consistency.lifetime_best_day_share_pct,
        payout_buffer_met: decision.consistency.payout_buffer_met,
        withdrawable_payout_usd: decision.consistency.withdrawable_payout_usd,
        payout_count: decision.consistency.payout_count,
        eval_passed: decision.eval_passed,
        microscalp_profit_share_pct: decision.microscalp_profit_share_pct,
        microscalp_halt_latched: decision.microscalp_halt_latched,
        days_until_inactivity_deletion: decision.days_until_inactivity_deletion,
        broker_kind: parse_broker_kind(&account.broker_kind, profile.broker_kind),
    })
}
