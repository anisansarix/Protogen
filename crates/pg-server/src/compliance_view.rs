//! Single-source-of-truth compliance & currency-exposure summary builder
//! shared by `pg-server` HTTP endpoints, WebSocket pushes, and brief exports.

use std::collections::BTreeMap;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, ComplianceStatus, NewsCalendarStatus,
};
use pg_core::{decimal::round_money, Currency, OpenPosition, PropFirmProfile};
use pg_risk::CurrencyExposureMatrix;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::sqlite_store::StoredAccountRecord;

/// Canonical compliance + exposure DTO returned by `GET /api/v1/accounts/:id/compliance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountComplianceSummaryDto {
    /// Account identifier.
    pub account_id: String,
    /// Account display name.
    pub account_name: String,
    /// Firm reset timezone (`Etc/GMT-3`).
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
    /// Whether trailing floor is permanently locked at `initial_balance`.
    pub trailing_locked: bool,
    /// Daily loss used (USD).
    pub daily_loss_used_usd: Decimal,
    /// Daily loss room remaining before firm limit (USD).
    pub daily_loss_room_usd: Decimal,
    /// Overall drawdown used (fraction `[0, 1]`).
    pub overall_dd_used_pct: Decimal,
    /// Overall drawdown room remaining before firm limit (USD).
    pub overall_dd_room_usd: Decimal,
    /// Best single day share of total profit (fraction).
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
    /// Explicit compliance or kill-switch block reasons.
    pub block_reasons: Vec<String>,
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
    let min_day_profit_usd = round_money(initial_balance * profile.min_day_profit_pct);
    let net_exposure = CurrencyExposureMatrix::from_positions(open_positions).net_by_currency;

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

    let daily_limit_usd = round_money(working.sod_equity * profile.daily_loss_limit_pct);
    let daily_loss_room_usd =
        round_money((daily_limit_usd - decision.daily_loss_used_usd).max(Decimal::ZERO));
    let overall_dd_room_usd =
        round_money((current_equity - decision.trailing_floor_usd).max(Decimal::ZERO));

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
        trailing_locked: working.trailing_locked,
        daily_loss_used_usd: decision.daily_loss_used_usd,
        daily_loss_room_usd,
        overall_dd_used_pct: decision.overall_dd_used_pct,
        overall_dd_room_usd,
        best_day_share_pct: decision.consistency.best_day_share_pct,
        remaining_daily_profit_allowance_usd: Some(
            decision.consistency.remaining_daily_profit_room_usd,
        ),
        daily_profit_locked: working.daily_profit_locked,
        qualifying_days: decision.consistency.qualifying_days,
        required_qualifying_days: profile.min_qualifying_days,
        min_day_profit_usd,
        net_exposure,
        block_reasons,
    })
}
