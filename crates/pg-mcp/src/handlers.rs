//! Real read-only SQLite + sandboxed backtest handlers backing all 11 allowlisted
//! `pg-mcp` tools.
//!
//! Security boundary: SQLite is ALWAYS opened with `SQLITE_OPEN_READ_ONLY`.
//! No tool can mutate account state, place/modify/close orders, or alter risk limits.

use std::collections::BTreeMap;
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
use pg_risk::CurrencyExposureMatrix;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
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
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| {
        format!(
            "failed to open read-only SQLite '{}': {err}",
            path.display()
        )
    })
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

type AccountEvalTuple = (
    String,
    String,
    pg_compliance::ComplianceDecision,
    AccountComplianceState,
    PropFirmProfile,
    BTreeMap<Currency, Decimal>,
);

fn load_account_eval(
    conn: &Connection,
    account_id: &str,
    ctx: &McpContext,
) -> Result<AccountEvalTuple, String> {
    let (name, profile_id, reset_tz): (String, String, String) = conn
        .query_row(
            "SELECT name, firm_profile_id, reset_timezone FROM accounts WHERE id = ?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| format!("account '{account_id}' not found: {e}"))?;
    let profile_path = ctx
        .config_dir
        .join("prop_firms")
        .join(format!("{profile_id}.toml"));
    let profile = PropFirmProfile::from_toml_file(&profile_path).map_err(|e| e.to_string())?;

    let (sod_s, hwm_s, locked, profit_locked, date_s): (String, String, i64, i64, String) = conn
        .query_row(
            "SELECT sod_equity, high_water_mark, trailing_locked, daily_profit_locked, last_trade_date
             FROM account_compliance_state WHERE account_id = ?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| format!("compliance state missing for '{account_id}': {e}"))?;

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

    let mut state = AccountComplianceState {
        account_id: account_id.to_owned(),
        sod_equity: Decimal::from_str(&sod_s).unwrap_or(profile.initial_balance),
        high_water_mark: Decimal::from_str(&hwm_s).unwrap_or(profile.initial_balance),
        trailing_locked: locked != 0,
        daily_profit_locked: profit_locked != 0,
        last_trade_date: NaiveDate::parse_from_str(&date_s, "%Y-%m-%d")
            .unwrap_or_else(|_| Utc::now().date_naive()),
        daily_pnl_by_date,
    };

    let open_positions: Vec<OpenPosition> = conn
        .query_row(
            "SELECT open_positions_json FROM bridge_snapshots WHERE account_id = ?1 AND connected = 1",
            params![account_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let net_exposure = CurrencyExposureMatrix::from_positions(&open_positions).net_by_currency;

    let now = Utc::now();
    let news = pg_compliance::load_news_status(
        &ctx.config_dir.join("news/calendar.json"),
        now,
        DEFAULT_MAX_NEWS_AGE_HOURS,
    );
    let sod = state.sod_equity;
    let decision = evaluate_compliance(&profile, &mut state, sod, sod, now, None, &news)
        .map_err(|e| e.to_string())?;

    Ok((name, reset_tz, decision, state, profile, net_exposure))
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
    let (name, reset_tz, decision, state, profile, _) = load_account_eval(&conn, &acc_id, ctx)?;
    Ok(json!({
        "account_id": acc_id,
        "account_name": name,
        "reset_timezone": reset_tz,
        "status": decision.status,
        "can_open_new_entry": decision.can_open_new_entry,
        "sod_equity": state.sod_equity.to_string(),
        "high_water_mark": state.high_water_mark.to_string(),
        "trailing_floor_usd": decision.trailing_floor_usd.to_string(),
        "trailing_locked": state.trailing_locked,
        "daily_loss_used_usd": decision.daily_loss_used_usd.to_string(),
        "overall_dd_used_pct": decision.overall_dd_used_pct.to_string(),
        "best_day_share_pct": decision.consistency.best_day_share_pct.to_string(),
        "daily_profit_locked": state.daily_profit_locked,
        "qualifying_days": decision.consistency.qualifying_days,
        "required_qualifying_days": profile.min_qualifying_days,
        "block_reasons": decision.block_reasons
    }))
}

fn handle_currency_exposure(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let acc_id = match args.get("account_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => first_account_id(&conn)?,
    };
    let (_, _, _, _, _, net) = load_account_eval(&conn, &acc_id, ctx)?;
    Ok(json!({ "account_id": acc_id, "net_exposure": net }))
}

fn handle_trade_journal(args: &Value, ctx: &McpContext) -> Result<Value, String> {
    let conn = open_ro(&ctx.db_path)?;
    let days = args
        .get("days")
        .and_then(Value::as_i64)
        .unwrap_or(30)
        .max(1);
    let cutoff = (Utc::now() - Duration::days(days)).to_rfc3339();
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
    let cutoff = (Utc::now() - Duration::days(days)).to_rfc3339();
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
    let symbols: Vec<String> = args
        .get("symbols")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_ascii_uppercase())
                .collect()
        })
        .unwrap_or_else(|| vec!["EURUSD".to_owned()]);

    let profile_path = ctx.config_dir.join("prop_firms/fundingpips_zero_25k.toml");
    let profile = PropFirmProfile::from_toml_file(&profile_path).map_err(|e| e.to_string())?;
    let mut datasets = Vec::with_capacity(symbols.len());
    for sym in &symbols {
        let inst_path = ctx
            .config_dir
            .join("instruments")
            .join(format!("{sym}.toml"));
        let instrument = InstrumentConfig::from_toml_file(&inst_path).map_err(|e| e.to_string())?;
        let ltf_bars = load_bars_from_csv_file(
            &ctx.raw_data_dir.join(format!("{sym}_M15.csv")),
            sym,
            Timeframe::M15,
            server_tz,
        )
        .map_err(|e| e.to_string())?;
        let htf_bars = load_bars_from_csv_file(
            &ctx.raw_data_dir.join(format!("{sym}_H1.csv")),
            sym,
            Timeframe::H1,
            server_tz,
        )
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
    let profile_path = ctx.config_dir.join("prop_firms/fundingpips_zero_25k.toml");
    let profile = PropFirmProfile::from_toml_file(&profile_path).map_err(|e| e.to_string())?;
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
    let (name, reset_tz, decision, state, profile, net_exposure) =
        load_account_eval(&conn, &acc_id, ctx)?;
    let daily_limit = state.sod_equity * profile.daily_loss_limit_pct;
    let brief = DailyBrief {
        generated_at_utc: Utc::now(),
        account_id: acc_id,
        account_name: name,
        reset_timezone: reset_tz,
        sod_equity_usd: state.sod_equity,
        equity_usd: state.sod_equity,
        high_water_mark_usd: state.high_water_mark,
        trailing_floor_usd: decision.trailing_floor_usd,
        trailing_locked: state.trailing_locked,
        daily_loss_room_usd: (daily_limit - decision.daily_loss_used_usd).max(Decimal::ZERO),
        overall_dd_room_usd: (state.sod_equity - decision.trailing_floor_usd).max(Decimal::ZERO),
        best_day_share_pct: decision.consistency.best_day_share_pct,
        daily_profit_locked: state.daily_profit_locked,
        qualifying_days: decision.consistency.qualifying_days,
        required_qualifying_days: profile.min_qualifying_days,
        net_exposure,
        upcoming_news: Vec::new(),
        alerts: decision.block_reasons,
    };
    write_daily_brief_files(&ctx.snapshots_dir, &brief).map_err(|e| e.to_string())?;
    Ok(json!({
        "json_path": ctx.snapshots_dir.join("daily_brief.json").display().to_string(),
        "md_path": ctx.snapshots_dir.join("daily_brief.md").display().to_string(),
        "generated_at_utc": brief.generated_at_utc.to_rfc3339()
    }))
}
