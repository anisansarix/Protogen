//! Loopback HTTP API server (`127.0.0.1:8787`) backed by persistent SQLite (WAL)
//! serving the browser-first ProtoGen Operating Center (`ui/`).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;

use chrono::Utc;
use pg_compliance::AccountComplianceState;
use pg_core::{Currency, PropFirmProfile};
use pg_engine::{AuditEvent, StateStore};
use pg_mcp::{write_daily_brief_files, DailyBrief};
use pg_server::{
    validate_loopback_bind, ApiEnvelope, HealthDto, KillSwitchRequest, SqliteStateStore,
    StoredAccountRecord, API_ROUTES, DEFAULT_BIND_HOST, DEFAULT_PORT,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

const DEFAULT_ACCOUNT_ID: &str = "fp_zero_25k_demo";
const MAX_BODY_BYTES: usize = 65_536;

fn main() {
    if let Err(err) = validate_loopback_bind(DEFAULT_BIND_HOST) {
        eprintln!("refused to start pg-server: {err}");
        std::process::exit(1);
    }

    let db_path = Path::new("data/protogen.db");
    let mut store = match SqliteStateStore::open_file(db_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "failed to open SQLite WAL db at {}: {err}",
                db_path.display()
            );
            std::process::exit(1);
        }
    };

    seed_default_account(&mut store);

    let addr = format!("{DEFAULT_BIND_HOST}:{DEFAULT_PORT}");
    let Ok(listener) = TcpListener::bind(&addr) else {
        eprintln!("failed to bind {addr}");
        std::process::exit(1);
    };
    eprintln!(
        "pg-server listening on http://{addr} (SQLite WAL: {})",
        db_path.display()
    );

    for stream in listener.incoming().flatten() {
        let _ = handle_connection(stream, &mut store);
    }
}

fn seed_default_account(store: &mut SqliteStateStore) {
    if let Ok(accounts) = store.list_accounts() {
        if accounts.is_empty() {
            let _ = store.upsert_account(&StoredAccountRecord {
                id: DEFAULT_ACCOUNT_ID.to_owned(),
                name: "FundingPips Zero $25K".to_owned(),
                firm: "FundingPips".to_owned(),
                program_type: "instant".to_owned(),
                firm_profile_id: "fundingpips_zero_25k".to_owned(),
                execution_mode: "demo".to_owned(),
                mt5_login: 0,
                mt5_server: "FundingPips-Demo".to_owned(),
                reset_timezone: "Etc/GMT-3".to_owned(),
                initial_balance: "25000.00".to_owned(),
            });
        }
    }
    if let Ok(None) = store.load_compliance_state(DEFAULT_ACCOUNT_ID) {
        let profile_path = Path::new("config/prop_firms/fundingpips_zero_25k.toml");
        if let Ok(profile) = PropFirmProfile::from_toml_file(profile_path) {
            if let Ok(state) = AccountComplianceState::new(DEFAULT_ACCOUNT_ID, &profile, Utc::now())
            {
                let _ = store.save_compliance_state(&state);
            }
        }
    }
}

fn handle_connection(mut stream: TcpStream, store: &mut SqliteStateStore) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");

    let mut allow_origin = "http://127.0.0.1:5173";
    let mut content_length: usize = 0;
    loop {
        let mut header_line = String::new();
        let n = reader.read_line(&mut header_line)?;
        if n == 0 || header_line == "\r\n" || header_line == "\n" {
            break;
        }
        if let Some((name, val)) = header_line.split_once(':') {
            let key = name.trim();
            let v = val.trim();
            if key.eq_ignore_ascii_case("origin")
                && (v == "http://127.0.0.1:5173" || v == "http://localhost:5173")
            {
                allow_origin = if v == "http://localhost:5173" {
                    "http://localhost:5173"
                } else {
                    "http://127.0.0.1:5173"
                };
            } else if key.eq_ignore_ascii_case("content-length") {
                content_length = v.parse::<usize>().unwrap_or(0).min(MAX_BODY_BYTES);
            }
        }
    }

    let mut body_bytes = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body_bytes);
    }

    if method == "OPTIONS" {
        return write_http(
            &mut stream,
            "204 No Content",
            "text/plain",
            "",
            allow_origin,
        );
    }

    let (status, body) = route(method, path, &body_bytes, store);
    write_http(&mut stream, status, "application/json", &body, allow_origin)
}

fn route(
    method: &str,
    path: &str,
    body_bytes: &[u8],
    store: &mut SqliteStateStore,
) -> (&'static str, String) {
    if method == "GET" && path == "/api/v1/health" {
        let mode = store
            .journal_mode()
            .unwrap_or_else(|_| "unknown".to_owned());
        return ok_json(HealthDto {
            service: "pg-server".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            db_mode: format!("sqlite_{mode}"),
            bridge_status: "disconnected".to_owned(),
            news_status: "unavailable".to_owned(),
        });
    }

    if method == "GET" && path == "/api/v1/accounts" {
        return match store.list_accounts() {
            Ok(accounts) => ok_json(accounts),
            Err(err) => err_json("500 Internal Server Error", &err),
        };
    }

    if method == "GET" && path == "/api/v1/routes" {
        return ok_json(API_ROUTES);
    }

    if method == "GET" && path.starts_with("/api/v1/accounts/") && path.ends_with("/compliance") {
        let trimmed = path
            .trim_start_matches("/api/v1/accounts/")
            .trim_end_matches("/compliance");
        return match store.load_compliance_state(trimmed) {
            Ok(Some(state)) => ok_json(state),
            Ok(None) => err_json("404 Not Found", "account compliance state not found"),
            Err(err) => err_json("500 Internal Server Error", &err),
        };
    }

    if method == "POST" && path.starts_with("/api/v1/accounts/") && path.ends_with("/kill-switch") {
        let account_id = path
            .trim_start_matches("/api/v1/accounts/")
            .trim_end_matches("/kill-switch");
        let req = match serde_json::from_slice::<KillSwitchRequest>(body_bytes) {
            Ok(r) => r,
            Err(err) => return err_json("400 Bad Request", &format!("invalid JSON body: {err}")),
        };
        let now = Utc::now();
        let event_type = if req.engaged {
            "kill_switch_engaged"
        } else {
            "kill_switch_cleared"
        };
        if let Err(err) = store.append_audit(AuditEvent {
            account_id: account_id.to_owned(),
            event_type: event_type.to_owned(),
            detail: req.reason.clone(),
            created_at_utc: now,
        }) {
            return err_json("500 Internal Server Error", &err);
        }
        return ok_json(serde_json::json!({
            "account_id": account_id,
            "engaged": req.engaged,
            "reason": req.reason,
            "logged_at_utc": now.to_rfc3339()
        }));
    }

    if method == "POST" && path == "/api/v1/ops/export-brief" {
        return handle_export_brief(store);
    }

    err_json("404 Not Found", "route not wired yet")
}

fn handle_export_brief(store: &mut SqliteStateStore) -> (&'static str, String) {
    let accounts = match store.list_accounts() {
        Ok(a) => a,
        Err(err) => return err_json("500 Internal Server Error", &err),
    };
    let Some(acc) = accounts.first() else {
        return err_json("404 Not Found", "no account configured in SQLite");
    };
    let state = match store.load_compliance_state(&acc.id) {
        Ok(Some(s)) => s,
        Ok(None) => return err_json("404 Not Found", "compliance state missing for account"),
        Err(err) => return err_json("500 Internal Server Error", &err),
    };

    let now = Utc::now();
    let initial = acc
        .initial_balance
        .parse::<Decimal>()
        .unwrap_or(dec!(25000));
    let trailing_floor = if state.trailing_locked {
        initial
    } else {
        state.high_water_mark - initial * dec!(0.05)
    };
    let mut net_exposure = BTreeMap::new();
    for cur in Currency::ALL {
        net_exposure.insert(cur, Decimal::ZERO);
    }

    let brief = DailyBrief {
        generated_at_utc: now,
        account_id: acc.id.clone(),
        account_name: acc.name.clone(),
        reset_timezone: acc.reset_timezone.clone(),
        sod_equity_usd: state.sod_equity,
        equity_usd: state.sod_equity,
        high_water_mark_usd: state.high_water_mark,
        trailing_floor_usd: trailing_floor,
        trailing_locked: state.trailing_locked,
        daily_loss_room_usd: state.sod_equity * dec!(0.03),
        overall_dd_room_usd: (state.sod_equity - trailing_floor).max(Decimal::ZERO),
        best_day_share_pct: Decimal::ZERO,
        daily_profit_locked: state.daily_profit_locked,
        qualifying_days: 0,
        required_qualifying_days: 7,
        net_exposure,
        upcoming_news: Vec::new(),
        alerts: Vec::new(),
    };

    let snap_dir = Path::new("ops/snapshots");
    if let Err(err) = write_daily_brief_files(snap_dir, &brief) {
        return err_json("500 Internal Server Error", &err.to_string());
    }
    let _ = store.append_audit(AuditEvent {
        account_id: acc.id.clone(),
        event_type: "daily_brief_exported".to_owned(),
        detail: "wrote ops/snapshots/daily_brief.{json,md}".to_owned(),
        created_at_utc: now,
    });

    ok_json(serde_json::json!({
        "json_path": "ops/snapshots/daily_brief.json",
        "md_path": "ops/snapshots/daily_brief.md",
        "generated_at_utc": now.to_rfc3339()
    }))
}

fn ok_json<T: serde::Serialize>(data: T) -> (&'static str, String) {
    let envelope = ApiEnvelope {
        ok: true,
        timestamp_utc: Utc::now(),
        data,
    };
    (
        "200 OK",
        serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_owned()),
    )
}

fn err_json(status: &'static str, msg: &str) -> (&'static str, String) {
    (
        status,
        serde_json::json!({ "ok": false, "error": msg }).to_string(),
    )
}

fn write_http(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
    allow_origin: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: {allow_origin}\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}
