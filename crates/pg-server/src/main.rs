//! Loopback `axum` + `tokio` HTTP/WebSocket server (`127.0.0.1:8787`) backed by
//! persistent SQLite (WAL) serving the ProtoGen Operating Center (`ui/`).
//!
//! Usage:
//!   pg-server [--db data/protogen.db] [--host 127.0.0.1] [--port 8787] [--serve-ui]

use std::env;
use std::path::PathBuf;

use pg_server::{
    build_router, validate_loopback_bind, AppState, SqliteStateStore, DEFAULT_BIND_HOST,
    DEFAULT_PORT,
};

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let mut db_path = PathBuf::from("data/protogen.db");
    let mut host = DEFAULT_BIND_HOST.to_owned();
    let mut port = DEFAULT_PORT;
    let mut serve_ui = false;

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
