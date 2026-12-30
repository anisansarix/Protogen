//! Regression tests for T2: bar-independent timer compliance evaluation on MT5,
//! verified flatten-from-fresh-state, retry until flat, and audit/WS visibility of
//! rejected order/modify/close/flatten commands across both MT5 and NT8 paths.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;
use pg_engine::CrossAccountCoordinator;
use pg_engine::Nt8ExecutionAdapter;
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, BridgeClient,
    BridgeCommand, BridgeRequest, BridgeResponse, SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_nt8_bridge::{
    decode_frame as nt8_decode_frame, encode_frame as nt8_encode_frame, Nt8BridgeClient,
    Nt8Command, Nt8HandshakeAck, Nt8Request, Nt8Response, Nt8SymbolSpec,
    SCHEMA_VERSION as NT8_SCHEMA_VERSION,
};
use pg_server::{
    run_mt5_session, run_nt8_port_session, AppState, BridgeRunnerConfig, Nt8RunnerConfig,
    SqliteStateStore, StoredAccountRecord,
};
use rust_decimal_macros::dec;

fn make_temp_state(account_rec: StoredAccountRecord) -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t2_test_{}_{}",
        account_rec.id,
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
    state.seed_account(account_rec).unwrap();
    (state, dir)
}

fn athens_raw(utc: chrono::DateTime<Utc>) -> String {
    let tz = pg_core::parse_tz("Europe/Athens").unwrap();
    utc.with_timezone(&tz)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

fn mt5_account(id: &str) -> StoredAccountRecord {
    StoredAccountRecord {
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
    }
}

fn nt8_account(id: &str) -> StoredAccountRecord {
    StoredAccountRecord {
        id: id.to_owned(),
        name: id.to_owned(),
        firm: "Lucid Trading".to_owned(),
        program_type: "futures_funded".to_owned(),
        firm_profile_id: "lucid_flex_50k_funded".to_owned(),
        execution_mode: "demo".to_owned(),
        mt5_login: 0,
        mt5_server: "Sim101".to_owned(),
        reset_timezone: "America/New_York".to_owned(),
        initial_balance: "50000.00".to_owned(),
        broker_kind: "nt8".to_owned(),
        account_phase: "futures_funded".to_owned(),
    }
}

fn static_mt5_bars() -> serde_json::Value {
    let base = Utc::now() - chrono::Duration::hours(310);
    let bars: Vec<_> = (0..300)
        .map(|i| {
            serde_json::json!({
                "broker_time_raw": athens_raw(base + chrono::Duration::hours(i)),
                "open": "2300.00",
                "high": "2301.00",
                "low": "2299.00",
                "close": "2300.50",
                "tick_volume": 100,
                "spread_points": 10
            })
        })
        .collect();
    serde_json::json!({ "bars": bars })
}

#[test]
fn mt5_equity_drop_without_new_bar_closes_all_positions_within_one_poll() {
    let (state, dir) = make_temp_state(mt5_account("t2_mt5_timer"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let close_count = Arc::new(AtomicUsize::new(0));
    let emergency_flag = Arc::new(AtomicBool::new(false));
    let first_close_elapsed_ms = Arc::new(Mutex::new(None::<u128>));
    let cc = Arc::clone(&close_count);
    let ef = Arc::clone(&emergency_flag);
    let fce = Arc::clone(&first_close_elapsed_ms);
    let started = Instant::now();

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut open = true;
        let mut rec_calls = 0usize;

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
                BridgeCommand::ReconcileState { .. } => {
                    rec_calls += 1;
                    // Drop equity 8% on the very first poll after startup, with NO new bar!
                    let eq = if rec_calls >= 2 {
                        "23000.00"
                    } else {
                        "25000.00"
                    };
                    let pos = if open {
                        vec![serde_json::json!({
                            "ticket": 42,
                            "symbol": "XAUUSD",
                            "direction": "long",
                            "magic_number": 777,
                            "volume": "0.10",
                            "open_price": "2300.00",
                            "stop_loss": "2250.00",
                            "take_profit": "2380.00",
                            "profit": if rec_calls >= 2 { "-2000.00" } else { "0.00" },
                            "swap": "0.00"
                        })]
                    } else {
                        Vec::new()
                    };
                    serde_json::json!({
                        "balance": "25000.00",
                        "equity": eq,
                        "positions": pos,
                        "deals": [],
                        "server_time_raw": athens_raw(Utc::now())
                    })
                }
                BridgeCommand::GetSymbolSpec { symbol } => serde_json::json!({
                    "symbol": symbol,
                    "tick_size": "0.01",
                    "tick_value": "1.00",
                    "contract_size": "100",
                    "volume_min": "0.01",
                    "volume_max": "50.00",
                    "volume_step": "0.01",
                    "stops_level_points": 0,
                    "digits": 2,
                    "bid": "2300.00",
                    "ask": "2300.10",
                    "server_time_raw": athens_raw(Utc::now())
                }),
                BridgeCommand::FetchBars { .. } => static_mt5_bars(),
                BridgeCommand::Ping => serde_json::json!({
                    "balance": "25000.00",
                    "equity": "23000.00"
                }),
                BridgeCommand::ClosePosition {
                    ticket,
                    emergency_flatten,
                    ..
                } => {
                    assert_eq!(ticket, 42);
                    if emergency_flatten {
                        ef.store(true, Ordering::SeqCst);
                    }
                    let n = cc.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        *fce.lock().unwrap() = Some(started.elapsed().as_millis());
                    }
                    open = false;
                    serde_json::json!({ "retcode": 10009 })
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
        account_id: "t2_mt5_timer".to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["XAUUSD".to_owned()],
        strategy_id: "donchian_trend".to_owned(),
        timeframe: "H1".to_owned(),
        auth_token: None,
    };
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut client = BridgeClient::from_stream(stream, Duration::from_secs(3)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(350));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_mt5_session(
        &state,
        &cfg,
        &mut client,
        Some(&stop),
        Duration::from_millis(50),
    )
    .unwrap();
    drop(client);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        close_count.load(Ordering::SeqCst) >= 1,
        "equity drop with NO new bar must close open positions on timer tick"
    );
    assert!(
        emergency_flag.load(Ordering::SeqCst),
        "close must carry emergency_flatten = true"
    );
    assert!(
        first_close_elapsed_ms.lock().unwrap().unwrap_or(u128::MAX) < 300,
        "expected close within one poll interval (<300ms)"
    );
}

#[test]
fn mt5_rejected_close_is_retried_and_logged_to_audit() {
    let (state, dir) = make_temp_state(mt5_account("t2_mt5_retry"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let close_attempts = Arc::new(AtomicUsize::new(0));
    let ca = Arc::clone(&close_attempts);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut open = true;

        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(req) = mt5_decode_frame::<BridgeRequest>(line.as_bytes()) else {
                break;
            };
            let resp = match req.cmd {
                BridgeCommand::Handshake { .. } => BridgeResponse {
                    kind: "response".to_owned(),
                    schema_version: MT5_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({
                        "account_login": 1,
                        "account_server": "Demo",
                        "is_demo": true,
                        "currency": "USD",
                        "balance": "25000.00",
                        "equity": "23000.00",
                        "server_time_raw": athens_raw(Utc::now())
                    })),
                },
                BridgeCommand::ReconcileState { .. } => {
                    let pos = if open {
                        vec![serde_json::json!({
                            "ticket": 99,
                            "symbol": "XAUUSD",
                            "direction": "long",
                            "magic_number": 777,
                            "volume": "0.10",
                            "open_price": "2300.00",
                            "stop_loss": "2250.00",
                            "take_profit": "2380.00",
                            "profit": "-2000.00",
                            "swap": "0.00"
                        })]
                    } else {
                        Vec::new()
                    };
                    BridgeResponse {
                        kind: "response".to_owned(),
                        schema_version: MT5_SCHEMA_VERSION,
                        request_id: req.request_id,
                        ok: true,
                        error: None,
                        data: Some(serde_json::json!({
                            "balance": "25000.00",
                            "equity": if open { "23000.00" } else { "25000.00" },
                            "positions": pos,
                            "deals": [],
                            "server_time_raw": athens_raw(Utc::now())
                        })),
                    }
                }
                BridgeCommand::GetSymbolSpec { symbol } => BridgeResponse {
                    kind: "response".to_owned(),
                    schema_version: MT5_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({
                        "symbol": symbol,
                        "tick_size": "0.01",
                        "tick_value": "1.00",
                        "contract_size": "100",
                        "volume_min": "0.01",
                        "volume_max": "50.00",
                        "volume_step": "0.01",
                        "stops_level_points": 0,
                        "digits": 2,
                        "bid": "2300.00",
                        "ask": "2300.10",
                        "server_time_raw": athens_raw(Utc::now())
                    })),
                },
                BridgeCommand::FetchBars { .. } => BridgeResponse {
                    kind: "response".to_owned(),
                    schema_version: MT5_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(static_mt5_bars()),
                },
                BridgeCommand::Ping => BridgeResponse {
                    kind: "response".to_owned(),
                    schema_version: MT5_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({
                        "balance": "25000.00",
                        "equity": if open { "23000.00" } else { "25000.00" }
                    })),
                },
                BridgeCommand::ClosePosition { .. } => {
                    let n = ca.fetch_add(1, Ordering::SeqCst) + 1;
                    if n <= 2 {
                        BridgeResponse {
                            kind: "response".to_owned(),
                            schema_version: MT5_SCHEMA_VERSION,
                            request_id: req.request_id,
                            ok: false,
                            error: Some("requote".to_owned()),
                            data: None,
                        }
                    } else {
                        open = false;
                        BridgeResponse {
                            kind: "response".to_owned(),
                            schema_version: MT5_SCHEMA_VERSION,
                            request_id: req.request_id,
                            ok: true,
                            error: None,
                            data: Some(serde_json::json!({ "retcode": 10009 })),
                        }
                    }
                }
                _ => BridgeResponse {
                    kind: "response".to_owned(),
                    schema_version: MT5_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({})),
                },
            };
            if stream.write_all(&mt5_encode_frame(&resp).unwrap()).is_err() {
                break;
            }
            let _ = stream.flush();
        }
    });

    let cfg = BridgeRunnerConfig {
        port,
        account_id: "t2_mt5_retry".to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["XAUUSD".to_owned()],
        strategy_id: "donchian_trend".to_owned(),
        timeframe: "H1".to_owned(),
        auth_token: None,
    };
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut client = BridgeClient::from_stream(stream, Duration::from_secs(3)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_mt5_session(
        &state,
        &cfg,
        &mut client,
        Some(&stop),
        Duration::from_millis(50),
    )
    .unwrap();
    drop(client);
    let _ = handle.join();

    let audits = state
        .store
        .lock()
        .unwrap()
        .list_audit_events(None, 50)
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        close_attempts.load(Ordering::SeqCst),
        3,
        "expected 2 rejected closes followed by 3rd succeeding close"
    );
    assert!(
        audits
            .iter()
            .any(|a| a.event_type == "flatten_failed" && a.detail.contains("requote")),
        "rejected close must be recorded in SQLite audit_events: {audits:?}"
    );
    assert!(
        audits
            .iter()
            .any(|a| a.event_type == "emergency_flatten_confirmed"),
        "confirmed flat must be recorded in SQLite audit_events: {audits:?}"
    );
}

#[test]
fn nt8_rejected_flatten_is_retried_and_logged_to_audit() {
    let (state, dir) = make_temp_state(nt8_account("t2_nt8_retry"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let flatten_attempts = Arc::new(AtomicUsize::new(0));
    let fa = Arc::clone(&flatten_attempts);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut open = true;

        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(req) = nt8_decode_frame::<Nt8Request>(line.as_bytes()) else {
                break;
            };
            let resp = match req.cmd {
                Nt8Command::Handshake { .. } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: NT8_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(
                        serde_json::to_value(Nt8HandshakeAck {
                            account_name: "Sim101".to_owned(),
                            is_sim: true,
                            connection_name: "Simulator".to_owned(),
                            currency: "USD".to_owned(),
                            balance: dec!(50000.00),
                            equity: dec!(48700.00),
                            protocol_version: NT8_SCHEMA_VERSION,
                            timestamp_utc: Utc::now(),
                            auth_token: String::new(),
                        })
                        .unwrap(),
                    ),
                },
                Nt8Command::ReconcileState { .. } => {
                    let pos = if open {
                        serde_json::json!([{
                            "position_id": "pos-1",
                            "symbol": "MESM26",
                            "direction": "long",
                            "quantity": 1,
                            "open_price": "5860.00",
                            "stop_loss": "5800.00",
                            "take_profit": null,
                            "opened_at_utc": Utc::now().to_rfc3339(),
                            "signal_tag": "ny_orb_trend",
                            "correlation_group": "us_equity_index",
                            "micro_equivalent_count": 1,
                            "manual": false,
                            "unrealized_pnl_usd": "-1300.00"
                        }])
                    } else {
                        serde_json::json!([])
                    };
                    Nt8Response {
                        kind: "response".to_owned(),
                        schema_version: NT8_SCHEMA_VERSION,
                        request_id: req.request_id,
                        ok: true,
                        error: None,
                        data: Some(serde_json::json!({
                            "account_name": "Sim101",
                            "balance": "50000.00",
                            "equity": if open { "48700.00" } else { "50000.00" },
                            "positions": pos,
                            "fills": [],
                            "timestamp_utc": Utc::now().to_rfc3339(),
                        })),
                    }
                }
                Nt8Command::GetSymbolSpec { symbol } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: NT8_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(
                        serde_json::to_value(Nt8SymbolSpec {
                            symbol,
                            root_symbol: "MES".to_owned(),
                            exchange: "CME".to_owned(),
                            tick_size: dec!(0.25),
                            tick_value_usd: dec!(1.25),
                            point_value_usd: dec!(5.00),
                            micro_equivalent_weight: 1,
                            bid: dec!(5800.00),
                            ask: dec!(5800.25),
                        })
                        .unwrap(),
                    ),
                },
                Nt8Command::FetchBars { .. } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: NT8_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!([])),
                },
                Nt8Command::FlattenAll { .. } => {
                    let n = fa.fetch_add(1, Ordering::SeqCst) + 1;
                    if n <= 2 {
                        Nt8Response {
                            kind: "response".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            request_id: req.request_id,
                            ok: false,
                            error: Some("broker busy".to_owned()),
                            data: None,
                        }
                    } else {
                        open = false;
                        Nt8Response {
                            kind: "response".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            request_id: req.request_id,
                            ok: true,
                            error: None,
                            data: Some(serde_json::json!({ "ok": true })),
                        }
                    }
                }
                _ => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: NT8_SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({ "ok": true })),
                },
            };
            if stream.write_all(&nt8_encode_frame(&resp).unwrap()).is_err() {
                break;
            }
            let _ = stream.flush();
        }
    });

    let cfg = Nt8RunnerConfig {
        host: "127.0.0.1".to_owned(),
        port,
        account_id: "t2_nt8_retry".to_owned(),
        nt8_account: "Sim101".to_owned(),
        require_sim: true,
        allow_live_account: false,
        server_tz: "America/New_York".to_owned(),
        contracts: vec!["MESM26".to_owned()],
        strategy_id: "ny_orb_trend".to_owned(),
        timeframe: "M15".to_owned(),
        max_contracts_cap: 10,
        stops_level_ticks: 2,
        poll_interval_ms: 50,
        auth_token: None,
    };
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let client = Nt8BridgeClient::from_stream(stream, Duration::from_secs(3)).unwrap();
    let mut adapter = Nt8ExecutionAdapter::new(
        client,
        cfg.handshake_policy(),
        &cfg.server_tz,
        7,
        Utc::now(),
    );
    let mut coordinator = CrossAccountCoordinator::new(30);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, Some(&stop)).unwrap();
    let _ = handle.join();

    let audits = state
        .store
        .lock()
        .unwrap()
        .list_audit_events(None, 50)
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        flatten_attempts.load(Ordering::SeqCst),
        3,
        "expected 2 rejected FlattenAll calls followed by 3rd succeeding call"
    );
    assert!(
        audits
            .iter()
            .any(|a| a.event_type == "flatten_failed" && a.detail.contains("broker busy")),
        "rejected flatten must be recorded in SQLite audit_events: {audits:?}"
    );
    assert!(
        audits
            .iter()
            .any(|a| a.event_type == "emergency_flatten_confirmed"),
        "confirmed flat must be recorded in SQLite audit_events: {audits:?}"
    );
}
