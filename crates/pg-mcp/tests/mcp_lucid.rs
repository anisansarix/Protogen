//! Integration tests for read-only Lucid MCP compliance, exposure, and daily brief tools.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{Duration, Utc};
use pg_core::{
    cme_trading_date, trading_date_in_tz, CorrelationGroup, Currency, Direction, OpenPosition,
    PropFirmProfile,
};
use pg_mcp::{
    dispatch_mcp_request_with_ctx, validate_tool_allowed, DailyBrief, McpContext, McpRequest,
    ALLOWED_TOOLS, EXPOSES_LIVE_ORDER_TOOLS,
};
use rusqlite::{params, Connection};
use rust_decimal_macros::dec;
use serde_json::{json, Value};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("pg_mcp_test_{label}_{pid}_{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_config_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config")
}

fn create_v2_schema(conn: &Connection) {
    conn.execute_batch(
        r#"
        CREATE TABLE accounts (
            id                TEXT PRIMARY KEY,
            name              TEXT NOT NULL,
            firm              TEXT NOT NULL,
            program_type      TEXT NOT NULL,
            firm_profile_id   TEXT NOT NULL,
            execution_mode    TEXT NOT NULL,
            mt5_login         INTEGER NOT NULL,
            mt5_server        TEXT NOT NULL,
            reset_timezone    TEXT NOT NULL,
            initial_balance   TEXT NOT NULL,
            created_at_utc    TEXT NOT NULL
        );
        CREATE TABLE account_compliance_state (
            account_id          TEXT PRIMARY KEY,
            sod_equity          TEXT NOT NULL,
            high_water_mark     TEXT NOT NULL,
            trailing_locked     INTEGER NOT NULL,
            daily_profit_locked INTEGER NOT NULL,
            last_trade_date     TEXT NOT NULL,
            updated_at_utc      TEXT NOT NULL
        );
        CREATE TABLE daily_pnl (
            account_id  TEXT NOT NULL,
            trade_date  TEXT NOT NULL,
            pnl_usd     TEXT NOT NULL,
            qualifying  INTEGER NOT NULL,
            PRIMARY KEY (account_id, trade_date)
        );
        CREATE TABLE trades (
            id                 TEXT PRIMARY KEY,
            account_id         TEXT NOT NULL,
            strategy_id        TEXT NOT NULL,
            symbol             TEXT NOT NULL,
            direction          TEXT NOT NULL,
            magic_number       INTEGER NOT NULL,
            lot_size           TEXT NOT NULL,
            intended_entry     TEXT NOT NULL,
            actual_fill        TEXT NOT NULL,
            exit_price         TEXT,
            slippage_pips      TEXT NOT NULL,
            spread_points      INTEGER NOT NULL,
            gross_pnl_usd      TEXT NOT NULL,
            commission_usd     TEXT NOT NULL,
            swap_usd           TEXT NOT NULL,
            net_pnl_usd        TEXT NOT NULL,
            r_multiple         TEXT NOT NULL,
            session            TEXT NOT NULL,
            opened_at_utc      TEXT NOT NULL,
            closed_at_utc      TEXT
        );
        CREATE TABLE bridge_snapshots (
            account_id          TEXT PRIMARY KEY,
            connected           INTEGER NOT NULL,
            last_heartbeat_utc  TEXT,
            mt5_login           INTEGER NOT NULL DEFAULT 0,
            mt5_server          TEXT NOT NULL DEFAULT '',
            trade_mode          TEXT NOT NULL DEFAULT 'unknown',
            balance             TEXT NOT NULL DEFAULT '0.00',
            equity              TEXT NOT NULL DEFAULT '0.00',
            server_tz           TEXT NOT NULL DEFAULT '',
            open_positions_json TEXT NOT NULL DEFAULT '[]',
            symbol_specs_json   TEXT NOT NULL DEFAULT '[]'
        );
        "#,
    )
    .unwrap();
}

fn add_v3_compliance_columns(conn: &Connection) {
    conn.execute_batch(
        r#"
        ALTER TABLE account_compliance_state ADD COLUMN eod_balance_hwm TEXT;
        ALTER TABLE account_compliance_state ADD COLUMN mll_locked_at_usd TEXT;
        ALTER TABLE account_compliance_state ADD COLUMN soft_dll_tripped INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE account_compliance_state ADD COLUMN eval_passed INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE account_compliance_state ADD COLUMN payout_count INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE account_compliance_state ADD COLUMN cycle_start_date TEXT;
        ALTER TABLE account_compliance_state ADD COLUMN cycle_profit_usd TEXT NOT NULL DEFAULT '0.00';
        ALTER TABLE account_compliance_state ADD COLUMN cycle_daily_pnl_json TEXT;
        ALTER TABLE account_compliance_state ADD COLUMN last_nonzero_trade_date TEXT;
        ALTER TABLE account_compliance_state ADD COLUMN microscalp_profit_usd TEXT NOT NULL DEFAULT '0.00';
        ALTER TABLE account_compliance_state ADD COLUMN total_positive_trade_profit_usd TEXT NOT NULL DEFAULT '0.00';
        ALTER TABLE account_compliance_state ADD COLUMN microscalp_halt_latched INTEGER NOT NULL DEFAULT 0;
        "#,
    )
    .unwrap();
}

fn call_tool(ctx: &McpContext, name: &str, args: Value) -> (Option<Value>, Option<Value>) {
    let req = McpRequest {
        jsonrpc: "2.0".to_owned(),
        id: json!(1),
        method: "tools/call".to_owned(),
        params: json!({ "name": name, "arguments": args }),
    };
    let res = dispatch_mcp_request_with_ctx(&req, ctx);
    (res.result, res.error)
}

const _: () = assert!(!EXPOSES_LIVE_ORDER_TOOLS);

#[test]
fn read_only_security_boundary_remains_intact() {
    for forbidden in [
        "pg_place_order",
        "pg_modify_sl",
        "pg_close_position",
        "pg_cancel_order",
        "pg_flatten_all",
        "pg_execute_trade",
        "pg_disable_guard",
        "pg_edit_limits",
    ] {
        assert!(
            validate_tool_allowed(forbidden).is_err(),
            "expected '{forbidden}' to be blocked"
        );
    }
    for spec in ALLOWED_TOOLS {
        assert!(validate_tool_allowed(spec.name).is_ok());
    }

    let tmp = TempDirGuard::new("ro_boundary");
    let db_path = tmp.path.join("protogen.db");
    let conn = Connection::open(&db_path).unwrap();
    create_v2_schema(&conn);
    drop(conn);

    let ctx = McpContext {
        db_path,
        config_dir: repo_config_dir(),
        raw_data_dir: tmp.path.join("raw"),
        snapshots_dir: tmp.path.join("snapshots"),
    };

    let init_res = dispatch_mcp_request_with_ctx(
        &McpRequest {
            jsonrpc: "2.0".to_owned(),
            id: json!(1),
            method: "initialize".to_owned(),
            params: json!({}),
        },
        &ctx,
    );
    assert_eq!(
        init_res.result.unwrap()["serverInfo"]["exposesLiveOrderTools"],
        json!(false)
    );

    let (ok, err) = call_tool(&ctx, "pg_system_health", json!({}));
    assert!(err.is_none());
    let content = &ok.unwrap()["structuredContent"];
    assert_eq!(content["read_only"], json!(true));
    assert_eq!(content["exposes_live_order_tools"], json!(false));
}

#[test]
fn missing_or_invalid_firm_profile_id_is_rejected_without_defaulting() {
    let tmp = TempDirGuard::new("missing_firm");
    let ctx = McpContext {
        db_path: tmp.path.join("protogen.db"),
        config_dir: repo_config_dir(),
        raw_data_dir: tmp.path.join("raw"),
        snapshots_dir: tmp.path.join("snapshots"),
    };

    for tool in [
        "pg_run_backtest",
        "pg_run_walk_forward",
        "pg_simulate_prop_survival",
    ] {
        let (ok, err) = call_tool(&ctx, tool, json!({}));
        assert!(
            ok.is_none(),
            "{tool} must fail when firm_profile_id omitted"
        );
        let msg = err.unwrap()["message"].as_str().unwrap().to_owned();
        assert!(
            msg.contains("firm_profile_id"),
            "{tool} error should mention firm_profile_id, got: {msg}"
        );

        let (ok_empty, err_empty) = call_tool(&ctx, tool, json!({ "firm_profile_id": "   " }));
        assert!(ok_empty.is_none());
        assert!(err_empty.unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("firm_profile_id"));
    }

    // Path traversal must be rejected.
    let (ok_bad, err_bad) = call_tool(
        &ctx,
        "pg_simulate_prop_survival",
        json!({ "firm_profile_id": "../fundingpips_zero_25k" }),
    );
    assert!(ok_bad.is_none());
    assert!(err_bad.unwrap()["message"]
        .as_str()
        .unwrap()
        .contains("invalid firm_profile_id"));

    // Explicit Lucid profile succeeds.
    let (ok_lucid, err_lucid) = call_tool(
        &ctx,
        "pg_simulate_prop_survival",
        json!({
            "firm_profile_id": "lucid_flex_50k_funded",
            "r_multiples": ["1.5", "-1.0", "2.0"],
            "simulations": 10
        }),
    );
    assert!(err_lucid.is_none(), "unexpected error: {err_lucid:?}");
    assert!(ok_lucid.is_some());
}

#[test]
fn legacy_v2_database_reads_cleanly_and_serializes_lucid_fields() {
    let tmp = TempDirGuard::new("legacy_v2");
    let db_path = tmp.path.join("protogen.db");
    let snapshots_dir = tmp.path.join("snapshots");
    let conn = Connection::open(&db_path).unwrap();
    create_v2_schema(&conn);

    let fp_path = repo_config_dir().join("prop_firms/fundingpips_zero_25k.toml");
    let fp = PropFirmProfile::from_toml_file(&fp_path).unwrap();
    let now = Utc::now();
    let today = trading_date_in_tz(now, fp.reset_tz().unwrap());
    let today_s = today.format("%Y-%m-%d").to_string();

    conn.execute(
        "INSERT INTO accounts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            "fp_acc_1",
            "FundingPips Demo",
            "FundingPips",
            "instant",
            "fundingpips_zero_25k",
            "demo",
            12345,
            "DemoServer",
            "Etc/GMT-3",
            "25000.00",
            now.to_rfc3339()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO account_compliance_state VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            "fp_acc_1",
            "25400.00",
            "25400.00",
            0,
            0,
            today_s,
            now.to_rfc3339()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO daily_pnl VALUES (?1, ?2, ?3, ?4)",
        params!["fp_acc_1", today_s, "120.00", 1],
    )
    .unwrap();
    drop(conn);

    let ctx = McpContext {
        db_path,
        config_dir: repo_config_dir(),
        raw_data_dir: tmp.path.join("raw"),
        snapshots_dir: snapshots_dir.clone(),
    };

    let (ok, err) = call_tool(
        &ctx,
        "pg_account_compliance",
        json!({ "account_id": "fp_acc_1" }),
    );
    assert!(err.is_none(), "legacy v2 db failed: {err:?}");
    let sc = &ok.unwrap()["structuredContent"];
    assert_eq!(sc["account_id"], json!("fp_acc_1"));
    assert_eq!(sc["sod_equity"], json!("25400.00"));
    assert_eq!(sc["consistency_enabled"], json!(true));
    assert_eq!(sc["soft_dll_tripped"], json!(false));
    assert_eq!(sc["microscalp_halt_latched"], json!(false));
    assert!(sc.get("eod_balance_hwm_usd").is_some());
    assert!(sc.get("mll_locked_at_usd").is_some());
    assert!(sc.get("active_daily_loss_limit_usd").is_some());
    assert!(sc.get("in_entry_halt_window").is_some());
    assert!(sc.get("in_force_flat_window").is_some());
    assert!(sc.get("seconds_until_flat_cutoff").is_some());
    assert!(sc.get("lifetime_best_day_share_pct").is_some());
    assert!(sc.get("payout_buffer_met").is_some());
    assert!(sc.get("withdrawable_payout_usd").is_some());
    assert!(sc.get("payout_count").is_some());
    assert!(sc.get("eval_passed").is_some());
    assert!(sc.get("microscalp_profit_share_pct").is_some());
    assert!(sc.get("days_until_inactivity_deletion").is_some());
    assert!(sc.get("scaling_cap_micros").is_some());
    assert_eq!(sc["scaling_cap_micros"], Value::Null);

    let (exp_ok, exp_err) = call_tool(
        &ctx,
        "pg_currency_exposure",
        json!({ "account_id": "fp_acc_1" }),
    );
    assert!(exp_err.is_none());
    assert!(exp_ok.unwrap()["structuredContent"]
        .get("correlation_exposure")
        .is_some());

    let (_, brief_err) = call_tool(
        &ctx,
        "pg_export_daily_brief",
        json!({ "account_id": "fp_acc_1" }),
    );
    assert!(brief_err.is_none());
    let brief_json: DailyBrief =
        serde_json::from_str(&fs::read_to_string(snapshots_dir.join("daily_brief.json")).unwrap())
            .unwrap();
    assert_eq!(brief_json.account_id, "fp_acc_1");
    assert_eq!(brief_json.eod_balance_hwm_usd, dec!(25400.00));
    assert_eq!(brief_json.scaling_cap_micros, None);
}

#[test]
fn v3_lucid_flex_state_hydrates_all_wave2a_fields_and_exports_brief() {
    let tmp = TempDirGuard::new("v3_lucid_flex");
    let db_path = tmp.path.join("protogen.db");
    let snapshots_dir = tmp.path.join("snapshots");
    let conn = Connection::open(&db_path).unwrap();
    create_v2_schema(&conn);
    add_v3_compliance_columns(&conn);

    let now = Utc::now();
    let today = cme_trading_date(now);
    let today_s = today.format("%Y-%m-%d").to_string();
    let last_trade_s = (today - Duration::days(5)).format("%Y-%m-%d").to_string();

    conn.execute(
        "INSERT INTO accounts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            "lucid_flex_1",
            "LucidFlex 50K Funded",
            "Lucid Trading",
            "futures_funded",
            "lucid_flex_50k_funded",
            "demo",
            99901,
            "NT8_SIM",
            "America/New_York",
            "50000.00",
            now.to_rfc3339()
        ],
    )
    .unwrap();
    conn.execute(
        r#"INSERT INTO account_compliance_state (
            account_id, sod_equity, high_water_mark, trailing_locked, daily_profit_locked,
            last_trade_date, updated_at_utc, eod_balance_hwm, mll_locked_at_usd,
            soft_dll_tripped, eval_passed, payout_count, cycle_start_date,
            cycle_profit_usd, last_nonzero_trade_date, microscalp_profit_usd,
            total_positive_trade_profit_usd, microscalp_halt_latched
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"#,
        params![
            "lucid_flex_1",
            "51200.00",
            "51600.00",
            1,
            0,
            today_s,
            now.to_rfc3339(),
            "51500.00",
            "50100.00",
            1,
            0,
            1,
            today_s,
            "1200.00",
            last_trade_s,
            "200.00",
            "1000.00",
            1
        ],
    )
    .unwrap();

    let positions = vec![OpenPosition {
        symbol: "MES".to_owned(),
        base_currency: Currency::USD,
        quote_currency: Currency::USD,
        direction: Direction::Long,
        risk_pct: dec!(0.0015),
        correlation_group: Some(CorrelationGroup::UsEquityIndex),
        micro_equivalent_count: 2,
    }];
    conn.execute(
        "INSERT INTO bridge_snapshots (account_id, connected, open_positions_json) VALUES (?1, 1, ?2)",
        params!["lucid_flex_1", serde_json::to_string(&positions).unwrap()],
    )
    .unwrap();
    drop(conn);

    let ctx = McpContext {
        db_path,
        config_dir: repo_config_dir(),
        raw_data_dir: tmp.path.join("raw"),
        snapshots_dir: snapshots_dir.clone(),
    };

    let (ok, err) = call_tool(
        &ctx,
        "pg_account_compliance",
        json!({ "account_id": "lucid_flex_1" }),
    );
    assert!(err.is_none(), "v3 lucid db failed: {err:?}");
    let sc = &ok.unwrap()["structuredContent"];
    assert_eq!(sc["firm_profile_id"], json!("lucid_flex_50k_funded"));
    assert_eq!(sc["broker_kind"], json!("nt8"));
    assert_eq!(sc["drawdown_mode"], json!("eod_trailing"));
    assert_eq!(sc["eod_balance_hwm_usd"], json!("51500.00"));
    assert_eq!(sc["mll_locked_at_usd"], json!("50100.00"));
    assert_eq!(sc["trailing_floor_usd"], json!("50100.00"));
    assert_eq!(sc["trailing_locked"], json!(true));
    assert_eq!(sc["active_daily_loss_limit_usd"], json!("1200.00"));
    assert_eq!(sc["soft_dll_tripped"], json!(true));
    assert_eq!(sc["can_open_new_entry"], json!(false));
    assert_eq!(sc["consistency_enabled"], json!(false));
    assert_eq!(sc["payout_buffer_met"], json!(true));
    assert_eq!(sc["withdrawable_payout_usd"], json!("600.00"));
    assert_eq!(sc["payout_count"], json!(1));
    assert_eq!(sc["eval_passed"], json!(false));
    assert_eq!(sc["microscalp_profit_share_pct"], json!("0.20"));
    assert_eq!(sc["microscalp_halt_latched"], json!(true));
    assert_eq!(sc["days_until_inactivity_deletion"], json!(25));
    assert_eq!(sc["scaling_cap_micros"], json!(30));

    let (exp_ok, exp_err) = call_tool(
        &ctx,
        "pg_currency_exposure",
        json!({ "account_id": "lucid_flex_1" }),
    );
    assert!(exp_err.is_none());
    let exp_sc = &exp_ok.unwrap()["structuredContent"];
    assert_eq!(
        exp_sc["correlation_exposure"]["by_group"]["us_equity_index"]["micro_equivalents"],
        json!(2)
    );
    assert_eq!(
        exp_sc["correlation_exposure"]["by_group"]["us_equity_index"]["long_risk_pct"],
        json!("0.0015")
    );

    let (_, brief_err) = call_tool(
        &ctx,
        "pg_export_daily_brief",
        json!({ "account_id": "lucid_flex_1" }),
    );
    assert!(brief_err.is_none());

    let raw_json = fs::read_to_string(snapshots_dir.join("daily_brief.json")).unwrap();
    let brief: DailyBrief = serde_json::from_str(&raw_json).unwrap();
    assert_eq!(brief.eod_balance_hwm_usd, dec!(51500.00));
    assert_eq!(brief.mll_locked_at_usd, Some(dec!(50100.00)));
    assert_eq!(brief.active_daily_loss_limit_usd, dec!(1200.00));
    assert!(brief.soft_dll_tripped);
    assert!(!brief.consistency_enabled);
    assert!(brief.payout_buffer_met);
    assert_eq!(brief.withdrawable_payout_usd, dec!(600.00));
    assert_eq!(brief.payout_count, 1);
    assert!(!brief.eval_passed);
    assert_eq!(brief.microscalp_profit_share_pct, dec!(0.2));
    assert!(brief.microscalp_halt_latched);
    assert_eq!(brief.days_until_inactivity_deletion, Some(25));
    assert_eq!(brief.scaling_cap_micros, Some(30));
    assert_eq!(
        brief
            .correlation_exposure
            .group(CorrelationGroup::UsEquityIndex)
            .micro_equivalents,
        2
    );

    let md = fs::read_to_string(snapshots_dir.join("daily_brief.md")).unwrap();
    assert!(md.contains("EOD HWM / Trailing Floor"));
    assert!(md.contains("Locked at `$50100.00`"));
    assert!(md.contains("30 micros"));
    assert!(md.contains("25d"));
    assert!(md.contains("## Correlation Exposure"));
    assert!(md.contains("us_equity_index"));
}

#[test]
fn v3_lucid_pro_hydrates_lucidscale_dll_and_cycle_json() {
    let tmp = TempDirGuard::new("v3_lucid_pro");
    let db_path = tmp.path.join("protogen.db");
    let conn = Connection::open(&db_path).unwrap();
    create_v2_schema(&conn);
    add_v3_compliance_columns(&conn);

    let now = Utc::now();
    let today = cme_trading_date(now);
    let today_s = today.format("%Y-%m-%d").to_string();
    let cycle_json = format!(r#"{{"{today_s}":"400.00"}}"#);

    conn.execute(
        "INSERT INTO accounts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            "lucid_pro_1",
            "LucidPro 50K Funded",
            "Lucid Trading",
            "futures_funded",
            "lucid_pro_50k_funded",
            "demo",
            99902,
            "NT8_SIM",
            "America/New_York",
            "50000.00",
            now.to_rfc3339()
        ],
    )
    .unwrap();
    conn.execute(
        r#"INSERT INTO account_compliance_state (
            account_id, sod_equity, high_water_mark, trailing_locked, daily_profit_locked,
            last_trade_date, updated_at_utc, eod_balance_hwm, mll_locked_at_usd,
            soft_dll_tripped, eval_passed, payout_count, cycle_start_date,
            cycle_profit_usd, cycle_daily_pnl_json, last_nonzero_trade_date,
            microscalp_profit_usd, total_positive_trade_profit_usd, microscalp_halt_latched
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, 0, 0, 0, ?9, ?10, ?11, ?12, '0.00', '0.00', 0)"#,
        params![
            "lucid_pro_1",
            "55100.00",
            "55100.00",
            0,
            0,
            today_s,
            now.to_rfc3339(),
            "55100.00",
            today_s,
            "1500.00",
            cycle_json,
            today_s
        ],
    )
    .unwrap();
    drop(conn);

    let ctx = McpContext {
        db_path,
        config_dir: repo_config_dir(),
        raw_data_dir: tmp.path.join("raw"),
        snapshots_dir: tmp.path.join("snapshots"),
    };

    let (ok, err) = call_tool(
        &ctx,
        "pg_account_compliance",
        json!({ "account_id": "lucid_pro_1" }),
    );
    assert!(err.is_none(), "lucid pro db failed: {err:?}");
    let sc = &ok.unwrap()["structuredContent"];
    // LucidScale: max(1200, (55100 - 52100) * 0.60) = 1800.00
    assert_eq!(sc["active_daily_loss_limit_usd"], json!("1800.00"));
    assert_eq!(sc["consistency_enabled"], json!(true));
    assert_eq!(sc["payout_buffer_met"], json!(true));
    assert_eq!(sc["scaling_cap_micros"], Value::Null);
}

#[test]
fn legacy_daily_brief_json_deserializes_with_defaults() {
    let legacy = json!({
        "generated_at_utc": "2026-06-15T12:00:00Z",
        "account_id": "fp1",
        "account_name": "FP Legacy",
        "reset_timezone": "Etc/GMT-3",
        "sod_equity_usd": "25000.00",
        "equity_usd": "25000.00",
        "high_water_mark_usd": "25000.00",
        "trailing_floor_usd": "23750.00",
        "trailing_locked": false,
        "daily_loss_room_usd": "750.00",
        "overall_dd_room_usd": "1250.00",
        "best_day_share_pct": "0",
        "daily_profit_locked": false,
        "qualifying_days": 0,
        "required_qualifying_days": 7,
        "net_exposure": {},
        "upcoming_news": [],
        "alerts": []
    });
    let brief: DailyBrief = serde_json::from_value(legacy).unwrap();
    assert_eq!(brief.account_id, "fp1");
    assert_eq!(brief.eod_balance_hwm_usd, dec!(0));
    assert_eq!(brief.mll_locked_at_usd, None);
    assert!(!brief.soft_dll_tripped);
    assert_eq!(brief.scaling_cap_micros, None);
    assert_eq!(brief.correlation_exposure.position_count, 0);
}
