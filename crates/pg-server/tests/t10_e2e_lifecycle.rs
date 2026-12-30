//! End-to-end stateful fake-broker lifecycle tests (T10):
//! stop-out, disconnect, and restart recovery on disk-backed SQLite for both MT5 and NT8.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::Utc;
use pg_core::Direction;
use pg_engine::{CrossAccountCoordinator, Nt8ExecutionAdapter};
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, BridgeClient,
    BridgeCommand, BridgeRequest, BridgeResponse, SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_nt8_bridge::{
    decode_frame as nt8_decode_frame, encode_frame as nt8_encode_frame, Nt8BridgeClient,
    Nt8Command, Nt8Event, Nt8EventEnvelope, Nt8ExecutionFill, Nt8HandshakeAck, Nt8Position,
    Nt8Request, Nt8Response, Nt8SymbolSpec, SCHEMA_VERSION as NT8_SCHEMA_VERSION,
};
use pg_server::{
    run_mt5_session, run_nt8_port_session, AppState, BridgeRunnerConfig, Nt8RunnerConfig,
    SqliteStateStore, StoredAccountRecord,
};
use rust_decimal_macros::dec;

fn make_disk_state(account_rec: StoredAccountRecord) -> (AppState, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t10_e2e_{}_{}",
        account_rec.id,
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(dir.join("data"));
    let _ = std::fs::create_dir_all(dir.join("snapshots"));
    let db_path = dir.join("data").join("protogen.db");
    let state = reopen_disk_state(&db_path, &dir);
    {
        let mut s = state.store.lock().unwrap();
        let _ = s.save_news_events(&[], Utc::now(), "test");
    }
    state.seed_account(account_rec).unwrap();
    (state, db_path, dir)
}

fn reopen_disk_state(db_path: &Path, dir: &Path) -> AppState {
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_file(db_path).unwrap();
    AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"))
}

fn athens_raw(utc: chrono::DateTime<Utc>) -> String {
    let tz = pg_core::parse_tz("Europe/Athens").unwrap();
    utc.with_timezone(&tz)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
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
fn mt5_stop_out_disconnect_and_restart_recover_cleanly() {
    let acc = StoredAccountRecord {
        id: "t10_mt5".to_owned(),
        name: "t10_mt5".to_owned(),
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
    };
    let (state, db_path, dir) = make_disk_state(acc);

    // Session 1: Broker reports an open position, then stops it out with a closing
    // deal, then abruptly disconnects.
    let listener1 = TcpListener::bind("127.0.0.1:0").unwrap();
    let port1 = listener1.local_addr().unwrap().port();
    let reconcile_calls = Arc::new(AtomicUsize::new(0));
    let rc1 = Arc::clone(&reconcile_calls);
    let h1 = thread::spawn(move || {
        let (mut stream, _) = listener1.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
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
                    "server_time_raw": athens_raw(Utc::now()),
                }),
                BridgeCommand::ReconcileState { .. } => {
                    let n = rc1.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        serde_json::json!({
                            "balance": "25000.00",
                            "equity": "24990.00",
                            "positions": [{
                                "ticket": 7001,
                                "symbol": "XAUUSD",
                                "direction": "long",
                                "magic_number": 9001,
                                "volume": "0.10",
                                "open_price": "2300.00",
                                "stop_loss": "2290.00",
                                "take_profit": null,
                                "profit": "-10.00",
                                "swap": "0.00"
                            }],
                            "deals": [],
                            "server_time_raw": athens_raw(Utc::now()),
                        })
                    } else if n == 2 {
                        serde_json::json!({
                            "balance": "24899.50",
                            "equity": "24899.50",
                            "positions": [],
                            "deals": [{
                                "deal_ticket": 8001,
                                "position_id": 7001,
                                "symbol": "XAUUSD",
                                "magic_number": 9001,
                                "volume": "0.10",
                                "price": "2290.00",
                                "profit": "-100.00",
                                "commission": "-0.50",
                                "swap": "0.00",
                                "broker_time_raw": athens_raw(Utc::now())
                            }],
                            "server_time_raw": athens_raw(Utc::now()),
                        })
                    } else {
                        break;
                    }
                }
                BridgeCommand::Ping => serde_json::json!({
                    "balance": "24899.50",
                    "equity": "24899.50"
                }),
                BridgeCommand::GetSymbolSpec { ref symbol } => serde_json::json!({
                    "symbol": symbol,
                    "tick_size": "0.01",
                    "tick_value": "1.00",
                    "contract_size": "100",
                    "volume_min": "0.01",
                    "volume_max": "50.00",
                    "volume_step": "0.01",
                    "stops_level_points": 0,
                    "digits": 2,
                    "bid": "2290.00",
                    "ask": "2290.10",
                    "quote_time_raw": athens_raw(Utc::now()),
                    "server_time_raw": athens_raw(Utc::now()),
                }),
                BridgeCommand::FetchBars { .. } => static_mt5_bars(),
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

    let cfg1 = BridgeRunnerConfig {
        port: port1,
        account_id: "t10_mt5".to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["XAUUSD".to_owned()],
        strategy_id: "donchian_trend".to_owned(),
        timeframe: "H1".to_owned(),
        auth_token: None,
    };
    let s1 = TcpStream::connect(("127.0.0.1", port1)).unwrap();
    let mut c1 = BridgeClient::from_stream(s1, Duration::from_secs(3)).unwrap();
    let res1 = run_mt5_session(&state, &cfg1, &mut c1, None, Duration::from_millis(40));
    let _ = h1.join();
    assert!(
        res1.is_err(),
        "expected clean disconnect error from session 1"
    );
    drop(state);

    // Session 2: Restart on the same SQLite DB; broker replays the same closing deal #8001.
    let state2 = reopen_disk_state(&db_path, &dir);
    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let port2 = listener2.local_addr().unwrap().port();
    let h2 = thread::spawn(move || {
        let (mut stream, _) = listener2.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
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
                    "balance": "24899.50",
                    "equity": "24899.50",
                    "server_time_raw": athens_raw(Utc::now()),
                }),
                BridgeCommand::ReconcileState { .. } => serde_json::json!({
                    "balance": "24899.50",
                    "equity": "24899.50",
                    "positions": [],
                    "deals": [{
                        "deal_ticket": 8001,
                        "position_id": 7001,
                        "symbol": "XAUUSD",
                        "magic_number": 9001,
                        "volume": "0.10",
                        "price": "2290.00",
                        "profit": "-100.00",
                        "commission": "-0.50",
                        "swap": "0.00",
                        "broker_time_raw": athens_raw(Utc::now())
                    }],
                    "server_time_raw": athens_raw(Utc::now()),
                }),
                BridgeCommand::Ping => serde_json::json!({
                    "balance": "24899.50",
                    "equity": "24899.50"
                }),
                BridgeCommand::GetSymbolSpec { ref symbol } => serde_json::json!({
                    "symbol": symbol,
                    "tick_size": "0.01",
                    "tick_value": "1.00",
                    "contract_size": "100",
                    "volume_min": "0.01",
                    "volume_max": "50.00",
                    "volume_step": "0.01",
                    "stops_level_points": 0,
                    "digits": 2,
                    "bid": "2290.00",
                    "ask": "2290.10",
                    "quote_time_raw": athens_raw(Utc::now()),
                    "server_time_raw": athens_raw(Utc::now()),
                }),
                BridgeCommand::FetchBars { .. } => static_mt5_bars(),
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

    let cfg2 = BridgeRunnerConfig {
        port: port2,
        ..cfg1
    };
    let s2 = TcpStream::connect(("127.0.0.1", port2)).unwrap();
    let mut c2 = BridgeClient::from_stream(s2, Duration::from_secs(3)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sc = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        sc.store(true, Ordering::Relaxed);
    });
    run_mt5_session(
        &state2,
        &cfg2,
        &mut c2,
        Some(&stop),
        Duration::from_millis(40),
    )
    .unwrap();
    drop(c2);
    let _ = h2.join();

    // Verify stop-out deal was recorded exactly ONCE across disconnect + restart.
    let s = state2.store.lock().unwrap();
    assert!(s.trade_exists("mt5-t10_mt5-deal-8001").unwrap());
    let trades = s.list_trades(Some("t10_mt5"), Some(10)).unwrap();
    assert_eq!(
        trades.len(),
        1,
        "replaying deal #8001 across restart must not double-count"
    );
    assert_eq!(trades[0].net_pnl_usd, "-100.50");
    drop(s);
    drop(state2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nt8_stop_out_disconnect_and_restart_recover_cleanly() {
    let acc = StoredAccountRecord {
        id: "t10_nt8".to_owned(),
        name: "t10_nt8".to_owned(),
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
    };
    let (state, db_path, dir) = make_disk_state(acc);

    let listener1 = TcpListener::bind("127.0.0.1:0").unwrap();
    let port1 = listener1.local_addr().unwrap().port();
    let h1 = thread::spawn(move || {
        let (mut stream, _) = listener1.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut reconcile_calls = 0usize;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(req) = nt8_decode_frame::<Nt8Request>(line.as_bytes()) else {
                break;
            };
            let data = match req.cmd {
                Nt8Command::Handshake { .. } => serde_json::to_value(Nt8HandshakeAck {
                    account_name: "Sim101".to_owned(),
                    is_sim: true,
                    connection_name: "Simulator".to_owned(),
                    currency: "USD".to_owned(),
                    balance: dec!(50000.00),
                    equity: dec!(50000.00),
                    protocol_version: NT8_SCHEMA_VERSION,
                    timestamp_utc: Utc::now(),
                    auth_token: String::new(),
                })
                .unwrap(),
                Nt8Command::ReconcileState { .. } => {
                    reconcile_calls += 1;
                    if reconcile_calls == 1 {
                        serde_json::json!({
                            "account_name": "Sim101",
                            "balance": "50000.00",
                            "equity": "50000.00",
                            "positions": [Nt8Position {
                                position_id: "pos-9001".to_owned(),
                                symbol: "MESM26".to_owned(),
                                direction: Direction::Long,
                                quantity: 1,
                                open_price: dec!(5850.00),
                                stop_loss: dec!(5840.00),
                                take_profit: None,
                                opened_at_utc: Utc::now() - chrono::Duration::minutes(5),
                                signal_tag: "ny_orb_trend".to_owned(),
                                correlation_group: None,
                                micro_equivalent_count: 1,
                                manual: false,
                                unrealized_pnl_usd: dec!(0.00),
                            }],
                            "fills": [],
                            "timestamp_utc": Utc::now().to_rfc3339(),
                        })
                    } else if reconcile_calls == 2 {
                        let ev = Nt8EventEnvelope {
                            kind: "event".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            event: Nt8Event::ExecutionFill(Nt8ExecutionFill {
                                fill_id: "nt8-stopout-9001".to_owned(),
                                position_id: "pos-9001".to_owned(),
                                symbol: "MESM26".to_owned(),
                                signal_tag: "ny_orb_trend".to_owned(),
                                direction: Direction::Long,
                                quantity: 1,
                                price: dec!(5840.00),
                                opened_at_utc: Some(Utc::now() - chrono::Duration::minutes(5)),
                                closed_at_utc: Utc::now(),
                                hold_duration_secs: 300,
                                gross_pnl_usd: dec!(-50.00),
                                commission_usd: dec!(-1.00),
                                fees_usd: dec!(0.00),
                            }),
                        };
                        let _ = stream.write_all(&nt8_encode_frame(&ev).unwrap());
                        let _ = stream.flush();
                        serde_json::json!({
                            "account_name": "Sim101",
                            "balance": "49949.00",
                            "equity": "49949.00",
                            "positions": [],
                            "fills": [],
                            "timestamp_utc": Utc::now().to_rfc3339(),
                        })
                    } else {
                        break;
                    }
                }
                Nt8Command::GetSymbolSpec { symbol } => serde_json::to_value(Nt8SymbolSpec {
                    symbol,
                    root_symbol: "MES".to_owned(),
                    exchange: "CME".to_owned(),
                    tick_size: dec!(0.25),
                    tick_value_usd: dec!(1.25),
                    point_value_usd: dec!(5.00),
                    micro_equivalent_weight: 1,
                    bid: dec!(5840.00),
                    ask: dec!(5840.25),
                })
                .unwrap(),
                Nt8Command::FetchBars { .. } => serde_json::json!([]),
                _ => serde_json::json!({ "ok": true }),
            };
            let resp = Nt8Response {
                kind: "response".to_owned(),
                schema_version: NT8_SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(data),
                error: None,
            };
            if stream.write_all(&nt8_encode_frame(&resp).unwrap()).is_err() {
                break;
            }
            let _ = stream.flush();
        }
    });

    let cfg = Nt8RunnerConfig {
        host: "127.0.0.1".to_owned(),
        port: port1,
        account_id: "t10_nt8".to_owned(),
        nt8_account: "Sim101".to_owned(),
        require_sim: true,
        allow_live_account: false,
        server_tz: "America/New_York".to_owned(),
        contracts: vec!["MESM26".to_owned()],
        strategy_id: "ny_orb_trend".to_owned(),
        timeframe: "M15".to_owned(),
        max_contracts_cap: 10,
        stops_level_ticks: 2,
        poll_interval_ms: 40,
        auth_token: None,
    };
    let s1 = TcpStream::connect(("127.0.0.1", port1)).unwrap();
    let c1 = Nt8BridgeClient::from_stream(s1, Duration::from_secs(3)).unwrap();
    let mut adapter =
        Nt8ExecutionAdapter::new(c1, cfg.handshake_policy(), &cfg.server_tz, 7, Utc::now());
    let mut coord = CrossAccountCoordinator::new(30);
    let stop = Arc::new(AtomicBool::new(false));
    let res1 = run_nt8_port_session(&state, &cfg, &mut adapter, &mut coord, Some(&stop));
    let _ = h1.join();
    // Disconnect during session returns cleanly without panicking.
    let _ = res1;
    drop(state);

    // Reopen disk DB and verify persisted stop-out trade survived restart cleanly.
    let state2 = reopen_disk_state(&db_path, &dir);
    let s = state2.store.lock().unwrap();
    let trades = s.list_trades(Some("t10_nt8"), Some(10)).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].id, "nt8-stopout-9001");
    assert_eq!(trades[0].net_pnl_usd, "-51.00");
    let snap = s.load_bridge_snapshot("t10_nt8").unwrap().unwrap();
    assert!(
        !snap.connected,
        "disconnected session must mark snapshot disconnected"
    );
    drop(s);
    drop(state2);
    let _ = std::fs::remove_dir_all(&dir);
}
