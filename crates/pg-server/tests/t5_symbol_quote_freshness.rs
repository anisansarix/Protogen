//! Regression tests for T5: MT5 per-symbol quote refresh before evaluation
//! and strict use of broker quote timestamps (never request time).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::Utc;
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, BridgeClient,
    BridgeCommand, BridgeEvent, BridgeEventEnvelope, BridgeRequest, BridgeResponse,
    SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_server::{
    run_mt5_session, AppState, BridgeRunnerConfig, SqliteStateStore, StoredAccountRecord,
};
use rust_decimal_macros::dec;

fn make_temp_state(id: &str) -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t5_{id}_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(dir.join("data"));
    let _ = std::fs::create_dir_all(dir.join("snapshots"));
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_in_memory().unwrap();
    let state = AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"));
    {
        let mut s = state.store.lock().unwrap();
        let _ = s.save_news_events(&[], Utc::now(), "test");
    }
    state
        .seed_account(StoredAccountRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            firm: "FundingPips".to_owned(),
            program_type: "instant".to_owned(),
            firm_profile_id: "fundingpips_zero_25k".to_owned(),
            execution_mode: "demo".to_owned(),
            mt5_login: 1,
            mt5_server: "Demo".to_owned(),
            reset_timezone: "Etc/GMT-3".to_owned(),
            initial_balance: "25000.00".to_owned(),
            broker_kind: "mt5".to_owned(),
            account_phase: "funded".to_owned(),
        })
        .unwrap();
    (state, dir)
}

fn athens_raw(utc: chrono::DateTime<Utc>) -> String {
    let tz = pg_core::parse_tz("Europe/Athens").unwrap();
    utc.with_timezone(&tz)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

fn run_quote_scenario(
    id: &str,
    stale_after_startup: bool,
    emit_stale_ticks: bool,
) -> (usize, usize) {
    let (state, dir) = make_temp_state(id);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let spec_fetches = Arc::new(AtomicUsize::new(0));
    let order_count = Arc::new(AtomicUsize::new(0));
    let sf = Arc::clone(&spec_fetches);
    let oc = Arc::clone(&order_count);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let base = Utc::now() - chrono::Duration::hours(340);
        let mut step: i64 = 0;

        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(req) = mt5_decode_frame::<BridgeRequest>(line.as_bytes()) else {
                break;
            };
            let data = match req.cmd {
                BridgeCommand::Handshake { .. } => serde_json::json!({
                    "account_login": 1,
                    "account_server": "Demo",
                    "is_demo": true,
                    "currency": "USD",
                    "balance": "25000.00",
                    "equity": "25000.00",
                    "server_time_raw": athens_raw(Utc::now())
                }),
                BridgeCommand::ReconcileState { .. } => serde_json::json!({
                    "balance": "25000.00",
                    "equity": "25000.00",
                    "positions": [],
                    "deals": [],
                    "server_time_raw": athens_raw(Utc::now())
                }),
                BridgeCommand::GetSymbolSpec { symbol } => {
                    let n = sf.fetch_add(1, Ordering::SeqCst) + 1;
                    // First (startup) spec is 5 minutes old; later specs are fresh unless testing staleness.
                    let quote_ts = if n == 1 || stale_after_startup {
                        Utc::now() - chrono::Duration::seconds(600)
                    } else {
                        Utc::now()
                    };
                    let p = 2000 + 300 + step;
                    serde_json::json!({
                        "symbol": symbol,
                        "tick_size": "0.01",
                        "tick_value": "1.00",
                        "contract_size": "100",
                        "volume_min": "0.01",
                        "volume_max": "50.00",
                        "volume_step": "0.01",
                        "stops_level_points": 0,
                        "digits": 2,
                        "bid": format!("{p}.00"),
                        "ask": format!("{p}.10"),
                        "server_time_raw": athens_raw(quote_ts)
                    })
                }
                BridgeCommand::FetchBars { timeframe, .. } => {
                    if timeframe == "H1" {
                        step += 1;
                    }
                    let bars: Vec<_> = (step..step + 300)
                        .map(|i| {
                            let c = 2000 + i;
                            serde_json::json!({
                                "broker_time_raw": athens_raw(base + chrono::Duration::hours(i)),
                                "open": format!("{}.50", c - 1),
                                "high": format!("{c}.50"),
                                "low": format!("{}.30", c - 1),
                                "close": format!("{c}.00"),
                                "tick_volume": 100,
                                "spread_points": 10
                            })
                        })
                        .collect();
                    serde_json::json!({ "bars": bars })
                }
                BridgeCommand::Ping => {
                    if emit_stale_ticks {
                        // Emit a tick whose broker quote timestamp is 10 minutes stale!
                        let ev = BridgeEventEnvelope {
                            kind: "event".to_owned(),
                            schema_version: MT5_SCHEMA_VERSION,
                            event: BridgeEvent::Tick {
                                symbol: "XAUUSD".to_owned(),
                                bid: dec!(2300.00),
                                ask: dec!(2300.10),
                                spread_points: 10,
                                server_time_raw: athens_raw(
                                    Utc::now() - chrono::Duration::seconds(600),
                                ),
                            },
                        };
                        let _ = stream.write_all(&mt5_encode_frame(&ev).unwrap());
                    }
                    // Note: intentionally emit NO ticks for XAUUSD in non-chart scenario!
                    serde_json::json!({ "balance": "25000.00", "equity": "25000.00" })
                }
                BridgeCommand::OrderSend { .. } => {
                    oc.fetch_add(1, Ordering::SeqCst);
                    serde_json::json!({ "order": 1, "deal": 1, "retcode": 10009 })
                }
                _ => serde_json::json!({}),
            };
            let resp = BridgeResponse {
                kind: "response".to_owned(),
                schema_version: MT5_SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(data),
                error: None,
            };
            if stream.write_all(&mt5_encode_frame(&resp).unwrap()).is_err() {
                break;
            }
            let _ = stream.flush();
        }
    });

    let cfg = BridgeRunnerConfig {
        port,
        account_id: id.to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["XAUUSD".to_owned()],
        strategy_id: "donchian_trend".to_owned(),
        timeframe: "H1".to_owned(),
        auth_token: None,
    };
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut c = BridgeClient::from_stream(s, Duration::from_secs(3)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sc = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(350));
        sc.store(true, Ordering::Relaxed);
    });
    run_mt5_session(&state, &cfg, &mut c, Some(&stop), Duration::from_millis(50)).unwrap();
    drop(c);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);
    (
        spec_fetches.load(Ordering::SeqCst),
        order_count.load(Ordering::SeqCst),
    )
}

#[test]
fn mt5_non_chart_symbol_refreshes_spec_before_evaluation() {
    let (fetches, orders) = run_quote_scenario("t5_non_chart", false, false);
    assert!(
        fetches >= 2,
        "expected get_symbol_spec to be refreshed before evaluating non-chart symbol, got {fetches}"
    );
    assert_eq!(
        orders, 1,
        "non-chart symbol with fresh broker quote must be evaluated and enter"
    );
}

#[test]
fn mt5_truly_stale_quote_timestamp_is_rejected() {
    let (_fetches, orders) = run_quote_scenario("t5_stale", true, true);
    assert_eq!(
        orders, 0,
        "tick/spec carrying a 10-minute-old broker quote timestamp must be rejected as stale"
    );
}
