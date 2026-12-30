//! Real read-only SQLite + sandboxed backtest handlers backing all 11 allowlisted
//! `pg-mcp` tools.
//!
//! Security boundary: SQLite is ALWAYS opened with `SQLITE_OPEN_READ_ONLY`.
//! No tool can mutate account state, place/modify/close orders, or alter risk limits.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use pg_backtest::{
    run_strategy_evaluation, simulate_prop_survival, BacktestOptions, LoadedSymbolData,
    MonteCarloConfig, WalkForwardConfig,
};
use pg_compliance::{
    evaluate_compliance, AccountComplianceState, NewsCalendarStatus, DEFAULT_MAX_NEWS_AGE_HOURS,
};
use pg_core::{Currency, InstrumentConfig, OpenPosition, PropFirmProfile};
use pg_data::{load_bars_from_csv_file, Timeframe};
use pg_risk::{resolve_scaling_cap_micros, CorrelationExposureMatrix, CurrencyExposureMatrix};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};

use crate::brief::{write_daily_brief_files, DailyBrief};

/// Runtime paths injected into the stdio MCP server.
#[derive(Debug, Clone)]
pub struct McpContext {
    /// Path to `data/protogen.db` (always opened read-only).
    pub db_path: PathBuf,
    /// Path to `config/`.
    pub config_dir: PathBuf,
    /// Path to `data/raw/`.
    pub raw_data_dir: PathBuf,
    /// Path to `ops/snapshots/`.
    pub snapshots_dir: PathBuf,
}

impl Default for McpContext {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from("data/protogen.db"),
            config_dir: PathBuf::from("config"),
            raw_data_dir: PathBuf::from("data/raw"),
            snapshots_dir: PathBuf::from("ops/snapshots"),
        }
    }
}

fn open_ro(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| {
        format!(
            "failed to open read-only SQLite '{}': {err}",
            path.display()
        )
    })?;
    conn.pragma_update(None, "busy_timeout", 5000)
        .map_err(|err| format!("failed to set busy_timeout: {err}"))?;
    Ok(conn)
}

/// Executes an allowlisted MCP tool with real read-only DB or sandboxed research logic.
pub fn execute_allowed_tool(
    tool_name: &str,
    args: &Value,
    ctx: &McpContext,
) -> Result<Value, String> {
    match tool_name {
        "pg_system_health" => handle_system_health(ctx),
        "pg_list_accounts" => handle_list_accounts(ctx),
        "pg_account_compliance" => handle_account_compliance(args, ctx),
        "pg_currency_exposure" => handle_currency_exposure(args, ctx),
        "pg_trade_journal" => handle_trade_journal(args, ctx),
        "pg_strategy_attribution" => handle_strategy_attribution(args, ctx),
        "pg_news_calendar" => handle_news_calendar(args, ctx),
        "pg_run_backtest" => handle_run_backtest(args, ctx, false),
        "pg_run_walk_forward" => handle_run_backtest(args, ctx, true),
        "pg_simulate_prop_survival" => handle_simulate_survival(args, ctx),
        "pg_export_daily_brief" => handle_export_daily_brief(args, ctx),
        other => Err(format!("unhandled allowlisted tool '{other}'")),
    }
}

fn handle_system_health(ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let accounts_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))
        .unwrap_or(0);
    let trades_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM trades", [], |r| r.get(0))
        .unwrap_or(0);
    let news = pg_compliance::load_news_status(
        &ctx.config_dir.join("news/calendar.json"),
        Utc::now(),
        DEFAULT_MAX_NEWS_AGE_HOURS,
    );
    let news_status = match news {
        NewsCalendarStatus::Fresh { .. } => "fresh",
        NewsCalendarStatus::Stale { .. } => "stale",
        NewsCalendarStatus::Unavailable => "unavailable",
    };
    Ok(json!({
        "read_only": true,
        "db_path": ctx.db_path.display().to_string(),
        "accounts_count": accounts_count,
        "trades_count": trades_count,
        "news_status": news_status,
        "exposes_live_order_tools": false
    }))
}

fn handle_list_accounts(ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, name, firm, program_type, firm_profile_id, execution_mode, reset_timezone, initial_balance
             FROM accounts ORDER BY id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "name": r.get::<_, String>(1)?,
                "firm": r.get::<_, String>(2)?,
                "program_type": r.get::<_, String>(3)?,
                "firm_profile_id": r.get::<_, String>(4)?,
                "execution_mode": r.get::<_, String>(5)?,
                "reset_timezone": r.get::<_, String>(6)?,
                "initial_balance": r.get::<_, String>(7)?
            }))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| e.to_string())?);
    }
    Ok(json!({ "accounts": out }))
}

struct LoadedAccountEval {
    name: String,
    reset_tz: String,
    decision: pg_compliance::ComplianceDecision,
    state: AccountComplianceState,
    profile: PropFirmProfile,
    net_exposure: BTreeMap<Currency, Decimal>,
    correlation_exposure: CorrelationExposureMatrix,
    scaling_cap_micros: Option<u32>,
}

#[derive(Default)]
struct OptionalComplianceCols {
    eod_balance_hwm: Option<Decimal>,
    mll_locked_at_usd: Option<Decimal>,
    soft_dll_tripped: Option<bool>,
    eval_passed: Option<bool>,
    payout_count: Option<u32>,
    cycle_start_date: Option<NaiveDate>,
    cycle_profit_usd: Option<Decimal>,
    cycle_daily_pnl: Option<BTreeMap<NaiveDate, Decimal>>,
    last_nonzero_trade_date: Option<NaiveDate>,
    microscalp_profit_usd: Option<Decimal>,
    total_positive_trade_profit_usd: Option<Decimal>,
    microscalp_halt_latched: Option<bool>,
}

const OPTIONAL_COMPLIANCE_COLS: &[&str] = &[
    "eod_balance_hwm",
    "mll_locked_at_usd",
    "soft_dll_tripped",
    "eval_passed",
    "payout_count",
    "cycle_start_date",
    "cycle_profit_usd",
    "cycle_daily_pnl_json",
    "last_nonzero_trade_date",
    "microscalp_profit_usd",
    "total_positive_trade_profit_usd",
    "microscalp_halt_latched",
];

fn table_columns(conn: &Connection, table: &str) -> Result<BTreeSet<String>, String> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| e.to_string())?;
    let mut cols = BTreeSet::new();
    for item in rows {
        cols.insert(item.map_err(|e| e.to_string())?);
    }
    Ok(cols)
}

fn parse_opt_decimal(row: &Row<'_>, idx: usize) -> Option<Decimal> {
    row.get::<_, Option<String>>(idx)
        .ok()
        .flatten()
        .and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Decimal::from_str(trimmed).ok()
            }
        })
}

fn parse_opt_date(row: &Row<'_>, idx: usize) -> Option<NaiveDate> {
    row.get::<_, Option<String>>(idx)
        .ok()
        .flatten()
        .and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()
            }
        })
}

fn parse_opt_bool(row: &Row<'_>, idx: usize) -> Option<bool> {
    row.get::<_, Option<i64>>(idx)
        .ok()
        .flatten()
        .map(|v| v != 0)
}

fn parse_opt_u32(row: &Row<'_>, idx: usize) -> Option<u32> {
    row.get::<_, Option<i64>>(idx)
        .ok()
        .flatten()
        .and_then(|v| u32::try_from(v).ok())
}

fn parse_opt_daily_map(row: &Row<'_>, idx: usize) -> Option<BTreeMap<NaiveDate, Decimal>> {
    row.get::<_, Option<String>>(idx)
        .ok()
        .flatten()
        .and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                serde_json::from_str::<BTreeMap<NaiveDate, Decimal>>(trimmed).ok()
            }
        })
}

fn load_optional_compliance_cols(
    conn: &Connection,
    account_id: &str,
    existing_cols: &BTreeSet<String>,
) -> Result<OptionalComplianceCols, String> {
    let selected: Vec<&str> = OPTIONAL_COMPLIANCE_COLS
        .iter()
        .copied()
        .filter(|col| existing_cols.contains(*col))
        .collect();
    if selected.is_empty() {
        return Ok(OptionalComplianceCols::default());
    }

    let sql = format!(
        "SELECT {} FROM account_compliance_state WHERE account_id = ?1",
        selected.join(", ")
    );
    conn.query_row(&sql, params![account_id], |row| {
        let mut out = OptionalComplianceCols::default();
        for (idx, col_name) in selected.iter().enumerate() {
            match *col_name {
                "eod_balance_hwm" => out.eod_balance_hwm = parse_opt_decimal(row, idx),
                "mll_locked_at_usd" => out.mll_locked_at_usd = parse_opt_decimal(row, idx),
                "soft_dll_tripped" => out.soft_dll_tripped = parse_opt_bool(row, idx),
                "eval_passed" => out.eval_passed = parse_opt_bool(row, idx),
                "payout_count" => out.payout_count = parse_opt_u32(row, idx),
                "cycle_start_date" => out.cycle_start_date = parse_opt_date(row, idx),
                "cycle_profit_usd" => out.cycle_profit_usd = parse_opt_decimal(row, idx),
                "cycle_daily_pnl_json" => out.cycle_daily_pnl = parse_opt_daily_map(row, idx),
                "last_nonzero_trade_date" => {
                    out.last_nonzero_trade_date = parse_opt_date(row, idx);
                }
                "microscalp_profit_usd" => out.microscalp_profit_usd = parse_opt_decimal(row, idx),
                "total_positive_trade_profit_usd" => {
                    out.total_positive_trade_profit_usd = parse_opt_decimal(row, idx);
                }
                "microscalp_halt_latched" => {
                    out.microscalp_halt_latched = parse_opt_bool(row, idx);
                }
                _ => {}
            }
        }
        Ok(out)
    })
    .map_err(|e| format!("failed reading optional compliance columns for '{account_id}': {e}"))
}

fn load_account_eval(
    conn: &Connection,
    account_id: &str,
    ctx: &McpContext,
) -> Result<LoadedAccountEval, String> {
    let (name, profile_id, reset_tz): (String, String, String) = conn
        .query_row(
            "SELECT name, firm_profile_id, reset_timezone FROM accounts WHERE id = ?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| format!("account '{account_id}' not found: {e}"))?;
    let profile = load_firm_profile_by_id(&profile_id, ctx)?;

    let (sod_s, hwm_s, locked, profit_locked, date_s): (String, String, i64, i64, String) = conn
        .query_row(
            "SELECT sod_equity, high_water_mark, trailing_locked, daily_profit_locked, last_trade_date
             FROM account_compliance_state WHERE account_id = ?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| format!("compliance state missing for '{account_id}': {e}"))?;

    let state_cols = table_columns(conn, "account_compliance_state")?;
    let opt = load_optional_compliance_cols(conn, account_id, &state_cols)?;

    let mut daily_pnl_by_date = BTreeMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT trade_date, pnl_usd FROM daily_pnl WHERE account_id = ?1 ORDER BY trade_date",
    ) {
        if let Ok(rows) = stmt.query_map(params![account_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (d_s, p_s) in rows.flatten() {
                if let (Ok(d), Ok(p)) = (
                    NaiveDate::parse_from_str(&d_s, "%Y-%m-%d"),
                    Decimal::from_str(&p_s),
                ) {
                    daily_pnl_by_date.insert(d, p);
                }
            }
        }
    }

    let sod_equity = Decimal::from_str(&sod_s).unwrap_or(profile.initial_balance);
    let last_trade_date =
        NaiveDate::parse_from_str(&date_s, "%Y-%m-%d").unwrap_or_else(|_| Utc::now().date_naive());
    let cycle_start_date = opt.cycle_start_date.unwrap_or(last_trade_date);
    let cycle_daily_pnl = opt.cycle_daily_pnl.unwrap_or_else(|| {
        daily_pnl_by_date
            .iter()
            .filter(|(&d, _)| d >= cycle_start_date)
            .map(|(&d, &p)| (d, p))
            .collect()
    });

    let mut state = AccountComplianceState {
        account_id: account_id.to_owned(),
        sod_equity,
        high_water_mark: Decimal::from_str(&hwm_s).unwrap_or(profile.initial_balance),
        trailing_locked: locked != 0,
        daily_profit_locked: profit_locked != 0,
        last_trade_date,
        daily_pnl_by_date,
        eod_balance_hwm: opt
            .eod_balance_hwm
            .unwrap_or_else(|| sod_equity.max(profile.initial_balance)),
        mll_locked_at_usd: opt.mll_locked_at_usd,
        soft_dll_tripped: opt.soft_dll_tripped.unwrap_or(false),
        eval_passed: opt.eval_passed.unwrap_or(false),
        payout_count: opt.payout_count.unwrap_or(0),
        cycle_start_date,
        cycle_profit_usd: opt.cycle_profit_usd.unwrap_or(Decimal::ZERO),
        cycle_daily_pnl,
        last_nonzero_trade_date: opt.last_nonzero_trade_date,
        microscalp_profit_usd: opt.microscalp_profit_usd.unwrap_or(Decimal::ZERO),
        total_positive_trade_profit_usd: opt
            .total_positive_trade_profit_usd
            .unwrap_or(Decimal::ZERO),
        microscalp_halt_latched: opt.microscalp_halt_latched.unwrap_or(false),
    };

    let mut open_positions: Vec<OpenPosition> = Vec::new();
    if table_columns(conn, "shared_open_positions")
        .map(|c| !c.is_empty())
        .unwrap_or(false)
    {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT symbol, correlation_group, direction, risk_pct,
                    micro_equivalent_count
             FROM shared_open_positions WHERE account_id = ?1 ORDER BY position_id",
        ) {
            if let Ok(rows) = stmt.query_map(params![account_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            }) {
                for row in rows.flatten() {
                    let sym_up = row.0.trim().to_ascii_uppercase();
                    let (base_currency, quote_currency) = if sym_up.len() >= 6 {
                        let b = serde_json::from_str::<pg_core::Currency>(&format!(
                            "\"{}\"",
                            &sym_up[0..3]
                        ));
                        let q = serde_json::from_str::<pg_core::Currency>(&format!(
                            "\"{}\"",
                            &sym_up[3..6]
                        ));
                        match (b, q) {
                            (Ok(base), Ok(quote)) => (base, quote),
                            _ => (pg_core::Currency::USD, pg_core::Currency::USD),
                        }
                    } else if sym_up.starts_with("MGC") || sym_up.starts_with("GC") {
                        (pg_core::Currency::XAU, pg_core::Currency::USD)
                    } else if sym_up.starts_with("MSI")
                        || sym_up.starts_with("SIL")
                        || sym_up.starts_with("SI")
                    {
                        (pg_core::Currency::XAG, pg_core::Currency::USD)
                    } else {
                        (pg_core::Currency::USD, pg_core::Currency::USD)
                    };
                    let direction = if row.2.eq_ignore_ascii_case("short") {
                        pg_core::Direction::Short
                    } else {
                        pg_core::Direction::Long
                    };
                    let risk_pct = Decimal::from_str(&row.3).unwrap_or(Decimal::ZERO);
                    let correlation_group = row.1.as_deref().and_then(|g| {
                        serde_json::from_str::<pg_core::CorrelationGroup>(&format!("\"{g}\"")).ok()
                    });
                    open_positions.push(OpenPosition {
                        symbol: row.0,
                        base_currency,
                        quote_currency,
                        direction,
                        risk_pct,
                        correlation_group,
                        micro_equivalent_count: u32::try_from(row.4.max(0)).unwrap_or(0),
                    });
                }
            }
        }
    }

    let snap_row: Option<(i64, String, String, String)> = conn
        .query_row(
            "SELECT connected, balance, equity, open_positions_json
             FROM bridge_snapshots WHERE account_id = ?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (live_balance, live_equity) = match snap_row {
        Some((1, bal_s, eq_s, pos_json)) => {
            if open_positions.is_empty() {
                if let Ok(parsed) = serde_json::from_str::<Vec<OpenPosition>>(&pos_json) {
                    open_positions = parsed;
                }
            }
            let b = Decimal::from_str(&bal_s).unwrap_or(Decimal::ZERO);
            let e = Decimal::from_str(&eq_s).unwrap_or(Decimal::ZERO);
            // Migration 0002 defaults omitted snapshot columns to '0.00'; fall back to
            // persisted sod_equity only when both snapshot values are unset zeros.
            if b > Decimal::ZERO || e > Decimal::ZERO {
                (b, if e > Decimal::ZERO { e } else { b })
            } else {
                (state.sod_equity, state.sod_equity)
            }
        }
        _ => (state.sod_equity, state.sod_equity),
    };

    let net_exposure = CurrencyExposureMatrix::from_positions(&open_positions).net_by_currency;
    let correlation_exposure = CorrelationExposureMatrix::from_positions(&open_positions);

    let now = Utc::now();
    let news = pg_compliance::load_news_status(
        &ctx.config_dir.join("news/calendar.json"),
        now,
        DEFAULT_MAX_NEWS_AGE_HOURS,
    );
    let mut decision = evaluate_compliance(
        &profile,
        &mut state,
        live_balance,
        live_equity,
        now,
        None,
        &news,
    )
    .map_err(|e| e.to_string())?;

    // Reflect persisted operator kill switch from account_runtime_flags.
    if table_columns(conn, "account_runtime_flags")
        .map(|c| !c.is_empty())
        .unwrap_or(false)
    {
        let ks_opt: Option<(i64, String)> = conn
            .query_row(
                "SELECT kill_switch_active, kill_switch_reason FROM account_runtime_flags WHERE account_id = ?1",
                params![account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        if let Some((1, ks_reason)) = ks_opt {
            decision.can_open_new_entry = false;
            decision.risk_multiplier = Decimal::ZERO;
            decision.status = pg_compliance::ComplianceStatus::EntryHalted;
            let msg = if ks_reason.trim().is_empty() {
                "kill switch engaged".to_owned()
            } else {
                format!("kill switch engaged: {ks_reason}")
            };
            decision.block_reasons.push(msg);
        }
    }

    let closed_profit_usd = live_balance
        .checked_sub(profile.initial_balance)
        .unwrap_or(Decimal::ZERO);
    let scaling_cap_micros = resolve_scaling_cap_micros(closed_profit_usd, &profile.scaling_tiers);

    Ok(LoadedAccountEval {
        name,
        reset_tz,
        decision,
        state,
        profile,
        net_exposure,
        correlation_exposure,
        scaling_cap_micros,
    })
}

fn load_firm_profile_by_id(profile_id: &str, ctx: &McpContext) -> Result<PropFirmProfile, String> {
    let trimmed = profile_id.trim();
    if trimmed.is_empty() {
        return Err("missing required parameter 'firm_profile_id'".to_owned());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("invalid firm_profile_id '{trimmed}'"));
    }
    let profile_path = ctx
        .config_dir
        .join("prop_firms")
        .join(format!("{trimmed}.toml"));
    PropFirmProfile::from_toml_file(&profile_path).map_err(|e| e.to_string())
}

fn resolve_required_firm_profile(
    args: &Value,
    ctx: &McpContext,
) -> Result<PropFirmProfile, String> {
    let raw = args
        .get("firm_profile_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required parameter 'firm_profile_id'".to_owned())?;
    load_firm_profile_by_id(raw, ctx)
}

fn first_account_id(conn: &Connection) -> Result<String, String> {
    conn.query_row("SELECT id FROM accounts ORDER BY id LIMIT 1", [], |r| {
        r.get(0)
    })
    .map_err(|_| "no accounts found in SQLite".to_owned())
}

fn handle_account_compliance(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let acc_id = match args.get("account_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => first_account_id(&conn)?,
    };
    let eval = load_account_eval(&conn, &acc_id, ctx)?;
    Ok(json!({
        "account_id": acc_id,
        "account_name": eval.name,
        "firm_profile_id": eval.profile.id,
        "broker_kind": eval.profile.broker_kind,
        "drawdown_mode": eval.profile.drawdown_mode,
        "reset_timezone": eval.reset_tz,
        "status": eval.decision.status,
        "can_open_new_entry": eval.decision.can_open_new_entry,
        "sod_equity": eval.state.sod_equity.to_string(),
        "high_water_mark": eval.state.high_water_mark.to_string(),
        "eod_balance_hwm_usd": eval.state.eod_balance_hwm.to_string(),
        "trailing_floor_usd": eval.decision.trailing_floor_usd.to_string(),
        "trailing_locked": eval.decision.trailing_locked,
        "mll_locked_at_usd": eval.decision.mll_locked_at_usd.map(|d| d.to_string()),
        "active_daily_loss_limit_usd": eval.decision.active_daily_loss_limit_usd.to_string(),
        "daily_loss_used_usd": eval.decision.daily_loss_used_usd.to_string(),
        "daily_loss_room_usd": eval.decision.daily_loss_room_usd.to_string(),
        "overall_dd_room_usd": eval.decision.overall_dd_room_usd.to_string(),
        "soft_dll_tripped": eval.decision.soft_dll_tripped,
        "in_entry_halt_window": eval.decision.in_entry_halt_window,
        "in_force_flat_window": eval.decision.in_force_flat_window,
        "seconds_until_flat_cutoff": eval.decision.seconds_until_flat_cutoff,
        "overall_dd_used_pct": eval.decision.overall_dd_used_pct.to_string(),
        "consistency_enabled": eval.decision.consistency.consistency_enabled,
        "best_day_share_pct": eval.decision.consistency.best_day_share_pct.to_string(),
        "lifetime_best_day_share_pct": eval.decision.consistency.lifetime_best_day_share_pct.to_string(),
        "daily_profit_locked": eval.state.daily_profit_locked,
        "qualifying_days": eval.decision.consistency.qualifying_days,
        "required_qualifying_days": eval.decision.consistency.required_qualifying_days,
        "payout_buffer_met": eval.decision.consistency.payout_buffer_met,
        "withdrawable_payout_usd": eval.decision.consistency.withdrawable_payout_usd.to_string(),
        "payout_count": eval.decision.consistency.payout_count,
        "eval_passed": eval.decision.eval_passed,
        "microscalp_profit_share_pct": eval.decision.microscalp_profit_share_pct.to_string(),
        "microscalp_halt_latched": eval.decision.microscalp_halt_latched,
        "days_until_inactivity_deletion": eval.decision.days_until_inactivity_deletion,
        "scaling_cap_micros": eval.scaling_cap_micros,
        "block_reasons": eval.decision.block_reasons
    }))
}

fn handle_currency_exposure(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let acc_id = match args.get("account_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => first_account_id(&conn)?,
    };
    let eval = load_account_eval(&conn, &acc_id, ctx)?;
    Ok(json!({
        "account_id": acc_id,
        "net_exposure": eval.net_exposure,
        "correlation_exposure": eval.correlation_exposure
    }))
}

fn handle_trade_journal(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let days = args
        .get("days")
        .and_then(Value::as_i64)
        .unwrap_or(30)
        .clamp(1, 3650);
    let dur = Duration::try_days(days).ok_or_else(|| "days out of range".to_owned())?;
    let cutoff = Utc::now()
        .checked_sub_signed(dur)
        .ok_or_else(|| "days underflow".to_owned())?
        .to_rfc3339();
    let mut stmt = conn
        .prepare(
            "SELECT id, account_id, strategy_id, symbol, direction, lot_size, slippage_pips,
                    spread_points, commission_usd, swap_usd, net_pnl_usd, r_multiple, session, opened_at_utc
             FROM trades WHERE opened_at_utc >= ?1 ORDER BY opened_at_utc DESC LIMIT 200",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![cutoff], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "account_id": r.get::<_, String>(1)?,
                "strategy_id": r.get::<_, String>(2)?,
                "symbol": r.get::<_, String>(3)?,
                "direction": r.get::<_, String>(4)?,
                "lot_size": r.get::<_, String>(5)?,
                "slippage_pips": r.get::<_, String>(6)?,
                "spread_points": r.get::<_, i64>(7)?,
                "commission_usd": r.get::<_, String>(8)?,
                "swap_usd": r.get::<_, String>(9)?,
                "net_pnl_usd": r.get::<_, String>(10)?,
                "r_multiple": r.get::<_, String>(11)?,
                "session": r.get::<_, String>(12)?,
                "opened_at_utc": r.get::<_, String>(13)?
            }))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| e.to_string())?);
    }
    Ok(json!({ "days": days, "trades": out }))
}

fn handle_strategy_attribution(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let days = args
        .get("days")
        .and_then(Value::as_i64)
        .unwrap_or(30)
        .max(1);
    let group_by = args
        .get("group_by")
        .and_then(Value::as_str)
        .unwrap_or("pair");
    let dur = Duration::try_days(days).ok_or_else(|| "days out of range".to_owned())?;
    let cutoff = Utc::now()
        .checked_sub_signed(dur)
        .ok_or_else(|| "days underflow".to_owned())?
        .to_rfc3339();
    let mut stmt = conn
        .prepare(
            "SELECT symbol, session, strategy_id, net_pnl_usd, r_multiple, opened_at_utc
             FROM trades WHERE opened_at_utc >= ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![cutoff], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut groups: BTreeMap<String, (usize, usize, Decimal, Decimal)> = BTreeMap::new();
    for item in rows.flatten() {
        let key = match group_by {
            "session" => item.1,
            "strategy" => item.2,
            "dow" => DateTime::parse_from_rfc3339(&item.5)
                .map(|d| d.format("%a").to_string())
                .unwrap_or_else(|_| "unknown".to_owned()),
            _ => item.0,
        };
        let net = Decimal::from_str(&item.3).unwrap_or(Decimal::ZERO);
        let r = Decimal::from_str(&item.4).unwrap_or(Decimal::ZERO);
        let e = groups
            .entry(key)
            .or_insert((0, 0, Decimal::ZERO, Decimal::ZERO));
        e.0 += 1;
        if net > Decimal::ZERO {
            e.1 += 1;
        }
        e.2 += net;
        e.3 += r;
    }

    let buckets: Vec<Value> = groups
        .into_iter()
        .map(|(k, (cnt, wins, net, r_sum))| {
            json!({
                "bucket": k,
                "trades": cnt,
                "win_rate": (Decimal::from(wins) / Decimal::from(cnt)).round_dp(4).to_string(),
                "net_pnl_usd": net.round_dp(2).to_string(),
                "avg_r": (r_sum / Decimal::from(cnt)).round_dp(4).to_string()
            })
        })
        .collect();
    Ok(json!({ "days": days, "group_by": group_by, "buckets": buckets }))
}

fn handle_news_calendar(_args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let status = pg_compliance::load_news_status(
        &ctx.config_dir.join("news/calendar.json"),
        Utc::now(),
        DEFAULT_MAX_NEWS_AGE_HOURS,
    );
    serde_json::to_value(status).map_err(|e| e.to_string())
}

fn handle_run_backtest(
    args: &Value,
    ctx: &McpContext,
    walk_forward: bool,
) -> Result<Value, String> {
    let strategy_id = args
        .get("strategy_id")
        .and_then(Value::as_str)
        .unwrap_or("asian_sweep");
    let server_tz = args
        .get("server_tz")
        .and_then(Value::as_str)
        .unwrap_or("Europe/Athens");
    let raw_symbols: Vec<String> = args
        .get("symbols")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .collect()
        })
        .unwrap_or_else(|| vec!["EURUSD".to_owned()]);
    let mut symbols = Vec::new();
    for s in raw_symbols {
        if s.is_empty()
            || s.len() > 32
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(format!("invalid symbol identifier: '{s}'"));
        }
        if !symbols.contains(&s) {
            symbols.push(s);
        }
    }
    if symbols.is_empty() || symbols.len() > 16 {
        return Err("symbols must contain 1..=16 unique valid entries".to_owned());
    }

    let profile = resolve_required_firm_profile(args, ctx)?;
    let inst_base = ctx.config_dir.join("instruments");
    let mut datasets = Vec::with_capacity(symbols.len());
    for sym in &symbols {
        let inst_path = inst_base.join(format!("{sym}.toml"));
        if inst_path.exists() && inst_base.exists() {
            let cb = inst_base.canonicalize().map_err(|e| e.to_string())?;
            let ci = inst_path.canonicalize().map_err(|e| e.to_string())?;
            if !ci.starts_with(&cb) {
                return Err(format!("symbol path escapes config dir: '{sym}'"));
            }
        }
        let instrument = InstrumentConfig::from_toml_file(&inst_path).map_err(|e| e.to_string())?;
        let ltf_path = ctx.raw_data_dir.join(format!("{sym}_M15.csv"));
        let htf_path = ctx.raw_data_dir.join(format!("{sym}_H1.csv"));
        if ctx.raw_data_dir.exists() {
            let db = ctx.raw_data_dir.canonicalize().map_err(|e| e.to_string())?;
            for p in [&ltf_path, &htf_path] {
                if p.exists() {
                    let cp = p.canonicalize().map_err(|e| e.to_string())?;
                    if !cp.starts_with(&db) {
                        return Err(format!("data path escapes raw dir: '{sym}'"));
                    }
                }
            }
        }
        let ltf_bars = load_bars_from_csv_file(&ltf_path, sym, Timeframe::M15, server_tz)
            .map_err(|e| e.to_string())?;
        let htf_bars = load_bars_from_csv_file(&htf_path, sym, Timeframe::H1, server_tz)
            .map_err(|e| e.to_string())?;
        datasets.push(LoadedSymbolData {
            instrument,
            ltf_bars,
            htf_bars,
        });
    }
    let wf_cfg = if walk_forward {
        Some(WalkForwardConfig {
            train_bars: 20_000,
            purge_bars: 96,
            test_bars: 10_000,
        })
    } else {
        None
    };
    let report = run_strategy_evaluation(
        strategy_id,
        &profile,
        &datasets,
        &BacktestOptions::default(),
        wf_cfg,
        Some(MonteCarloConfig::default()),
    )
    .map_err(|e| e.to_string())?;
    serde_json::to_value(report).map_err(|e| e.to_string())
}

fn handle_simulate_survival(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let profile = resolve_required_firm_profile(args, ctx)?;
    let r_vals: Vec<Decimal> = args
        .get("r_multiples")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Decimal::from_str(s).ok())
                .collect()
        })
        .unwrap_or_default();
    let cfg = MonteCarloConfig {
        simulations: args
            .get("simulations")
            .and_then(Value::as_u64)
            .unwrap_or(500)
            .min(5000) as usize,
        risk_per_trade_pct: args
            .get("risk_pct")
            .and_then(Value::as_str)
            .and_then(|s| Decimal::from_str(s).ok())
            .unwrap_or(dec!(0.0025)),
        ..MonteCarloConfig::default()
    };
    let result = simulate_prop_survival(&r_vals, &profile, &cfg);
    serde_json::to_value(result).map_err(|e| e.to_string())
}

fn handle_export_daily_brief(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let acc_id = match args.get("account_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => first_account_id(&conn)?,
    };
    let eval = load_account_eval(&conn, &acc_id, ctx)?;
    let brief = DailyBrief {
        generated_at_utc: Utc::now(),
        account_id: acc_id,
        account_name: eval.name,
        reset_timezone: eval.reset_tz,
        sod_equity_usd: eval.state.sod_equity,
        equity_usd: eval.state.sod_equity,
        high_water_mark_usd: eval.state.high_water_mark,
        trailing_floor_usd: eval.decision.trailing_floor_usd,
        trailing_locked: eval.decision.trailing_locked,
        daily_loss_room_usd: eval.decision.daily_loss_room_usd,
        overall_dd_room_usd: eval.decision.overall_dd_room_usd,
        best_day_share_pct: eval.decision.consistency.best_day_share_pct,
        daily_profit_locked: eval.state.daily_profit_locked,
        qualifying_days: eval.decision.consistency.qualifying_days,
        required_qualifying_days: eval.decision.consistency.required_qualifying_days,
        eod_balance_hwm_usd: eval.state.eod_balance_hwm,
        mll_locked_at_usd: eval.decision.mll_locked_at_usd,
        active_daily_loss_limit_usd: eval.decision.active_daily_loss_limit_usd,
        soft_dll_tripped: eval.decision.soft_dll_tripped,
        in_entry_halt_window: eval.decision.in_entry_halt_window,
        in_force_flat_window: eval.decision.in_force_flat_window,
        seconds_until_flat_cutoff: eval.decision.seconds_until_flat_cutoff,
        consistency_enabled: eval.decision.consistency.consistency_enabled,
        lifetime_best_day_share_pct: eval.decision.consistency.lifetime_best_day_share_pct,
        payout_buffer_met: eval.decision.consistency.payout_buffer_met,
        withdrawable_payout_usd: eval.decision.consistency.withdrawable_payout_usd,
        payout_count: eval.decision.consistency.payout_count,
        eval_passed: eval.decision.eval_passed,
        microscalp_profit_share_pct: eval.decision.microscalp_profit_share_pct,
        microscalp_halt_latched: eval.decision.microscalp_halt_latched,
        days_until_inactivity_deletion: eval.decision.days_until_inactivity_deletion,
        scaling_cap_micros: eval.scaling_cap_micros,
        net_exposure: eval.net_exposure,
        correlation_exposure: eval.correlation_exposure,
        upcoming_news: Vec::new(),
        alerts: eval.decision.block_reasons,
    };
    write_daily_brief_files(&ctx.snapshots_dir, &brief).map_err(|e| e.to_string())?;
    Ok(json!({
        "json_path": ctx.snapshots_dir.join("daily_brief.json").display().to_string(),
        "md_path": ctx.snapshots_dir.join("daily_brief.md").display().to_string(),
        "generated_at_utc": brief.generated_at_utc.to_rfc3339()
    }))
}
