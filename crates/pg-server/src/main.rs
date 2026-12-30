//! Loopback `axum` + `tokio` HTTP/WebSocket server (`127.0.0.1:8787`) backed by
//! persistent SQLite (WAL) serving the ProtoGen Operating Center (`ui/`), with
//! optional embedded MT5 DEMO bridge runner (`--bridge-port 19090`).
//!
//! Usage:
//!   pg-server [--db data/protogen.db] [--host 127.0.0.1] [--port 8787] [--serve-ui]
//!             [--bridge-port 19090 --account-id <id>] [--strategy donchian_trend] [--tf H4]
//!             [--symbols USDJPY,EURJPY,GBPJPY,XAUUSD] [--server-tz Europe/Athens]
//!             [--mt5-login 0] [--mt5-server ""]

use std::env;
use std::path::PathBuf;

use pg_server::{
    build_router, spawn_demo_bridge_loop, validate_loopback_bind, AppState, BridgeRunnerConfig,
    SqliteStateStore, DEFAULT_BIND_HOST, DEFAULT_PORT,
};

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let mut db_path = PathBuf::from("data/protogen.db");
    let mut host = DEFAULT_BIND_HOST.to_owned();
    let mut port = DEFAULT_PORT;
    let mut serve_ui = false;
    let mut bridge_port: Option<u16> = None;
    let mut account_id: Option<String> = None;
    let mut strategy_id = String::from("donchian_trend");
    let mut timeframe = String::from("H4");
    let mut server_tz = String::from("Europe/Athens");
    let mut symbols: Vec<String> = vec![
        "USDJPY".to_owned(),
        "EURJPY".to_owned(),
        "GBPJPY".to_owned(),
        "XAUUSD".to_owned(),
    ];
    let mut mt5_login: i64 = 0;
    let mut mt5_server = String::new();

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--db" if i + 1 < args.len() => {
                db_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--host" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse::<u16>() {
                    port = p;
                }
                i += 2;
            }
            "--serve-ui" => {
                serve_ui = true;
                i += 1;
            }
            "--bridge-port" if i + 1 < args.len() => {
                bridge_port = args[i + 1].parse::<u16>().ok();
                i += 2;
            }
            "--account-id" if i + 1 < args.len() => {
                let raw = args[i + 1].trim();
                if !raw.is_empty() {
                    account_id = Some(raw.to_owned());
                }
                i += 2;
            }
            "--strategy" if i + 1 < args.len() => {
                strategy_id = args[i + 1].clone();
                i += 2;
            }
            "--tf" if i + 1 < args.len() => {
                timeframe = args[i + 1].to_ascii_uppercase();
                i += 2;
            }
            "--server-tz" if i + 1 < args.len() => {
                server_tz = args[i + 1].clone();
                i += 2;
            }
            "--symbols" if i + 1 < args.len() => {
                symbols = args[i + 1]
                    .split(',')
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--mt5-login" if i + 1 < args.len() => {
                mt5_login = args[i + 1].parse::<i64>().unwrap_or(0);
                i += 2;
            }
            "--mt5-server" if i + 1 < args.len() => {
                mt5_server = args[i + 1].clone();
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    if let Err(err) = validate_loopback_bind(&host) {
        eprintln!("refused to start pg-server: {err}");
        std::process::exit(1);
    }

    let store = match SqliteStateStore::open_file(&db_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "failed to open SQLite WAL db at {}: {err}",
                db_path.display()
            );
            std::process::exit(1);
        }
    };

    let state = AppState::new(store);
    state.seed_defaults();

    if let Some(b_port) = bridge_port {
        let Some(explicit_account_id) = account_id else {
            eprintln!("refused to start bridge: --account-id <id> is required with --bridge-port");
            std::process::exit(1);
        };
        spawn_demo_bridge_loop(
            state.clone(),
            BridgeRunnerConfig {
                port: b_port,
                account_id: explicit_account_id,
                expected_login: mt5_login,
                expected_server: mt5_server,
                server_tz,
                symbols,
                strategy_id,
                timeframe,
            },
        );
    }

    let app = build_router(state, serve_ui);
    let addr = format!("{host}:{port}");
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("failed to bind {addr}: {err}");
            std::process::exit(1);
        }
    };

    eprintln!(
        "pg-server listening on http://{addr} (SQLite WAL: {}, serve_ui={serve_ui})",
        db_path.display()
    );
    if let Err(err) = axum::serve(listener, app).await {
        eprintln!("pg-server error: {err}");
        std::process::exit(1);
    }
}
