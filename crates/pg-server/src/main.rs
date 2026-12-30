//! Loopback `axum` + `tokio` HTTP/WebSocket server (`127.0.0.1:8787`) backed by
//! persistent SQLite (WAL) serving the ProtoGen Operating Center (`ui/`), with
//! optional embedded MT5 DEMO (`--bridge-port 19090`), NinjaTrader 8 (`--broker nt8`),
//! or deterministic SIM replay (`--broker sim`) runner.
//!
//! Usage:
//!   pg-server [--db data/protogen.db] [--host 127.0.0.1] [--port 8787] [--serve-ui]
//!             [--broker mt5|nt8|sim] [--account-id <id>]
//!             [--bridge-port 19090] [--server-tz Europe/Athens] [--symbols USDJPY,XAUUSD]
//!             [--nt8-host 127.0.0.1] [--nt8-port 5559] [--nt8-account Sim101]
//!             [--contracts MESM26,MGCM26] [--require-sim] [--allow-live-account]
//!             [--strategy donchian_trend] [--tf H4]

use std::env;
use std::path::PathBuf;

use pg_server::{
    build_router, check_mt5_allowlist, load_or_create_secret, parse_mt5_allowlist,
    spawn_demo_bridge_loop, spawn_nt8_bridge_loop, spawn_sim_replay_loop, validate_loopback_bind,
    AppState, BridgeRunnerConfig, Nt8RunnerConfig, SqliteStateStore, DEFAULT_BIND_HOST,
    DEFAULT_PORT,
};

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let mut db_path = PathBuf::from("data/protogen.db");
    let mut host = DEFAULT_BIND_HOST.to_owned();
    let mut port = DEFAULT_PORT;
    let mut serve_ui = false;
    let mut broker: Option<String> = None;
    let mut bridge_port: Option<u16> = None;
    let mut nt8_host = String::from("127.0.0.1");
    let mut nt8_port: u16 = 5559;
    let mut nt8_account = String::new();
    let mut contracts: Vec<String> = Vec::new();
    let mut require_sim = true;
    let mut allow_live_account = false;
    let mut account_id: Option<String> = None;
    let mut strategy_id = String::from("donchian_trend");
    let mut strategy_explicit = false;
    let mut timeframe = String::from("H4");
    let mut tf_explicit = false;
    let mut server_tz = String::from("Europe/Athens");
    let mut tz_explicit = false;
    let mut symbols: Vec<String> = vec![
        "USDJPY".to_owned(),
        "EURJPY".to_owned(),
        "GBPJPY".to_owned(),
        "XAUUSD".to_owned(),
    ];
    let mut mt5_login: i64 = 0;
    let mut mt5_server = String::new();
    let mut mt5_allowlist_raw = env::var("PROTOGEN_MT5_ALLOWLIST").unwrap_or_default();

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
            "--broker" if i + 1 < args.len() => {
                broker = Some(args[i + 1].trim().to_ascii_lowercase());
                i += 2;
            }
            "--bridge-port" if i + 1 < args.len() => {
                bridge_port = args[i + 1].parse::<u16>().ok();
                i += 2;
            }
            "--nt8-host" if i + 1 < args.len() => {
                nt8_host = args[i + 1].clone();
                i += 2;
            }
            "--nt8-port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse::<u16>() {
                    nt8_port = p;
                }
                i += 2;
            }
            "--nt8-account" if i + 1 < args.len() => {
                nt8_account = args[i + 1].trim().to_owned();
                i += 2;
            }
            "--contracts" if i + 1 < args.len() => {
                contracts = args[i + 1]
                    .split(',')
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--require-sim" => {
                require_sim = true;
                i += 1;
            }
            "--allow-live-account" => {
                allow_live_account = true;
                require_sim = false;
                i += 1;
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
                strategy_explicit = true;
                i += 2;
            }
            "--tf" if i + 1 < args.len() => {
                timeframe = args[i + 1].to_ascii_uppercase();
                tf_explicit = true;
                i += 2;
            }
            "--server-tz" if i + 1 < args.len() => {
                server_tz = args[i + 1].clone();
                tz_explicit = true;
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
            "--mt5-allowlist" if i + 1 < args.len() => {
                mt5_allowlist_raw = args[i + 1].clone();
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

    let effective_broker = match broker.as_deref() {
        Some(b) => Some(b.to_owned()),
        None if bridge_port.is_some() => Some("mt5".to_owned()),
        None => None,
    };

    if matches!(effective_broker.as_deref(), Some("nt8" | "sim")) && bridge_port.is_some() {
        eprintln!(
            "ambiguous flags: --bridge-port is MT5-only and cannot be used with --broker nt8|sim"
        );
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

    let db_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let api_token =
        match load_or_create_secret("PROTOGEN_API_TOKEN", &db_dir.join(".protogen_api_token")) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("failed to load/create API token: {err}");
                std::process::exit(1);
            }
        };
    let bridge_token = match load_or_create_secret(
        "PROTOGEN_BRIDGE_TOKEN",
        &db_dir.join(".protogen_bridge_token"),
    ) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("failed to load/create bridge token: {err}");
            std::process::exit(1);
        }
    };

    let state = AppState::new(store).with_api_token(api_token);
    state.seed_defaults();

    match effective_broker.as_deref() {
        Some("mt5") => {
            let Some(b_port) = bridge_port else {
                eprintln!("refused to start mt5 bridge: --bridge-port <port> is required");
                std::process::exit(1);
            };
            let Some(explicit_account_id) = account_id else {
                eprintln!(
                    "refused to start bridge: --account-id <id> is required with --bridge-port"
                );
                std::process::exit(1);
            };
            let allowlist = match parse_mt5_allowlist(&mt5_allowlist_raw) {
                Ok(a) => a,
                Err(err) => {
                    eprintln!("refused to start mt5 bridge: {err}");
                    std::process::exit(1);
                }
            };
            if let Err(err) = check_mt5_allowlist(&allowlist, mt5_login, &mt5_server) {
                eprintln!("refused to start mt5 bridge: {err}");
                std::process::exit(1);
            }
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
                    auth_token: Some(bridge_token),
                },
            );
        }
        Some(kind @ ("nt8" | "sim")) => {
            let Some(explicit_account_id) = account_id else {
                eprintln!(
                    "refused to start {kind} bridge: --account-id <id> is required with --broker {kind}"
                );
                std::process::exit(1);
            };
            if kind == "nt8" && nt8_account.trim().is_empty() {
                eprintln!("refused to start nt8 bridge: --nt8-account <name> is required");
                std::process::exit(1);
            }
            if allow_live_account {
                eprintln!(
                    "WARNING: --allow-live-account is ENABLED for --broker {kind} (account '{nt8_account}'). Live capital is at risk!"
                );
            }
            let nt8_cfg = Nt8RunnerConfig {
                host: nt8_host,
                port: nt8_port,
                account_id: explicit_account_id,
                nt8_account,
                require_sim,
                allow_live_account,
                server_tz: if tz_explicit {
                    server_tz
                } else {
                    "America/New_York".to_owned()
                },
                contracts: if contracts.is_empty() {
                    symbols
                } else {
                    contracts
                },
                strategy_id: if strategy_explicit {
                    strategy_id
                } else {
                    "ny_orb_trend".to_owned()
                },
                timeframe: if tf_explicit {
                    timeframe
                } else {
                    "M15".to_owned()
                },
                max_contracts_cap: 20,
                stops_level_ticks: 2,
                poll_interval_ms: 1000,
                auth_token: Some(bridge_token),
            };
            let res = if kind == "nt8" {
                spawn_nt8_bridge_loop(state.clone(), nt8_cfg)
            } else {
                spawn_sim_replay_loop(state.clone(), nt8_cfg)
            };
            if let Err(err) = res {
                eprintln!("refused to start {kind} bridge: {err}");
                std::process::exit(1);
            }
        }
        Some(other) => {
            eprintln!("unknown --broker value '{other}' (expected mt5, nt8, or sim)");
            std::process::exit(1);
        }
        None => {}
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
