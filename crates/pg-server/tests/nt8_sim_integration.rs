//! Integration tests for futures Quant Lab API routing and the embedded NT8/Sim bridge runner.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{TimeZone, Utc};
use pg_core::{CorrelationGroup, Direction, FuturesInstrumentConfig};
use pg_data::{synthetic_databento_ohlcv_1m_csv, SyntheticFuturesConfig};
use pg_engine::{
    CrossAccountCoordinator, Nt8ExecutionAdapter, PortBrokerFill, SimExecutionPort, SimPortConfig,
    StateStore,
};
use pg_nt8_bridge::{
    decode_frame, encode_frame, Nt8BridgeClient, Nt8Command, Nt8HandshakeAck, Nt8Position,
    Nt8Response, Nt8SymbolSpec, SCHEMA_VERSION,
};
use pg_server::{
    build_router, run_nt8_port_session, AppState, Nt8RunnerConfig, SqliteStateStore,
    StoredAccountRecord,
};
use rust_decimal_macros::dec;
use tower::ServiceExt;

fn test_state() -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_nt8_sim_test_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(dir.join("data/futures"));
    let _ = std::fs::create_dir_all(dir.join("snapshots"));
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_in_memory().unwrap();
    let state = AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"))
        .with_api_token("test-api-token-0123456789abcdef");
    state
        .seed_account(StoredAccountRecord {
            id: "lucid_flex_sim101".to_owned(),
            name: "LucidFlex 50K Sim101".to_owned(),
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
        })
        .unwrap();
    (state, dir)
}

fn default_runner_cfg(port: u16) -> Nt8RunnerConfig {
    Nt8RunnerConfig {
        host: "127.0.0.1".to_owned(),
        port,
        account_id: "lucid_flex_sim101".to_owned(),
        nt8_account: "Sim101".to_owned(),
        require_sim: true,
        allow_live_account: false,
        server_tz: "America/New_York".to_owned(),
        contracts: vec!["MESM26".to_owned()],
        strategy_id: "ny_orb_trend".to_owned(),
        timeframe: "M15".to_owned(),
        max_contracts_cap: 20,
        stops_level_ticks: 2,
        poll_interval_ms: 50,
        auth_token: None,
    }
}

#[tokio::test]
async fn quant_strategies_lists_forex_and_futures_with_asset_class() {
    let (state, dir) = test_state();
    let app = build_router(state, false);

    let res = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/quant/strategies")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = json["data"].as_array().unwrap();

    assert!(items
        .iter()
        .any(|s| s["id"] == "donchian_trend" && s["asset_class"] == "forex"));
    for fut_id in ["ny_orb_trend", "vwap_prevday_fade", "gold_ny_pullback"] {
        assert!(
            items
                .iter()
                .any(|s| s["id"] == fut_id && s["asset_class"] == "futures"),
            "missing futures strategy {fut_id}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn quant_run_routes_futures_profile_to_databento_and_returns_clear_400_errors() {
    let (state, dir) = test_state();
    let mes_cfg = FuturesInstrumentConfig::from_toml_file(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures/MES.toml"),
    )
    .unwrap();
    let csv = synthetic_databento_ohlcv_1m_csv(&SyntheticFuturesConfig {
        root_symbol: "MES".to_owned(),
        front_contract: "MESM26".to_owned(),
        next_contract: "MESU26".to_owned(),
        roll_at: Some(600),
        start_utc: Utc.with_ymd_and_hms(2026, 6, 1, 13, 30, 0).unwrap(),
        bar_count: 1200,
        base_price: dec!(5800.00),
        tick_size: mes_cfg.tick_size,
        step_ticks: 1,
    });
    std::fs::write(dir.join("data/futures/MES.v.0.csv"), csv).unwrap();

    let app = build_router(state, false);

    // 1. Valid futures Quant Lab run returns 200 with report + persisted run.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/quant/run")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{
                        "strategy_id": "ny_orb_trend",
                        "symbols": ["MES"],
                        "firm_profile_id": "lucid_flex_50k_funded",
                        "mc_sims": 50
                    }"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let out: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["data"]["strategy_id"], "ny_orb_trend");
    assert_eq!(out["data"]["symbols"][0], "MES");
    assert!(out["data"]["monte_carlo"].is_object());
    assert!(out["data"]["monte_carlo"]["simulations"].is_number());
    assert_eq!(
        out["data"]["baseline_metrics"]["total_swap_usd"]
            .as_str()
            .and_then(|s| s.parse::<rust_decimal::Decimal>().ok()),
        Some(rust_decimal::Decimal::ZERO)
    );
    assert_eq!(
        out["data"]["promotion_gate"]["verdict_label"],
        "SINGLE_INSTRUMENT"
    );

    // 2. Missing Databento CSV returns clear HTTP 400.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/quant/run")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{
                        "strategy_id": "ny_orb_trend",
                        "symbols": ["MGC"],
                        "firm_profile_id": "lucid_flex_50k_funded"
                    }"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let err: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(err["error"].as_str().unwrap().contains("MGC"));

    // 3. Unknown futures strategy returns clear HTTP 400.
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/quant/run")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{
                        "strategy_id": "nonexistent_futures_strat",
                        "symbols": ["MES"],
                        "firm_profile_id": "lucid_flex_50k_funded"
                    }"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let err: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(err["error"].as_str().unwrap().contains("unknown"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Clone)]
struct MockNt8Behavior {
    account_name: String,
    is_sim: bool,
    positions: Vec<Nt8Position>,
    disconnect_immediately: bool,
}

fn spawn_mock_nt8_server(behavior: MockNt8Behavior) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;

        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(req) = decode_frame::<pg_nt8_bridge::Nt8Request>(line.as_bytes()) else {
                break;
            };
            let is_reconcile = matches!(req.cmd, Nt8Command::ReconcileState { .. });
            let resp = match req.cmd {
                Nt8Command::Handshake { .. } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: serde_json::to_value(Nt8HandshakeAck {
                        protocol_version: SCHEMA_VERSION,
                        account_name: behavior.account_name.clone(),
                        is_sim: behavior.is_sim,
                        connection_name: "MockSim".to_owned(),
                        currency: "USD".to_owned(),
                        balance: dec!(50000.00),
                        equity: dec!(50000.00),
                        timestamp_utc: Utc::now(),
                        auth_token: String::new(),
                    })
                    .ok(),
                },
                Nt8Command::ReconcileState { .. } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: serde_json::to_value(serde_json::json!({
                        "account_name": behavior.account_name,
                        "balance": "50000.00",
                        "equity": "50000.00",
                        "positions": behavior.positions,
                        "fills": [],
                        "timestamp_utc": Utc::now().to_rfc3339(),
                    }))
                    .ok(),
                },
                Nt8Command::GetSymbolSpec { symbol } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: serde_json::to_value(Nt8SymbolSpec {
                        symbol,
                        root_symbol: "MES".to_owned(),
                        tick_size: dec!(0.25),
                        tick_value_usd: dec!(1.25),
                        point_value_usd: dec!(5.00),
                        micro_equivalent_weight: 1,
                        bid: dec!(5800.00),
                        ask: dec!(5800.25),
                        exchange: "CME".to_owned(),
                    })
                    .ok(),
                },
                Nt8Command::FetchBars { .. } => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({ "bars": [] })),
                },
                _ => Nt8Response {
                    kind: "response".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    error: None,
                    data: Some(serde_json::json!({ "status": "ok" })),
                },
            };
            if let Ok(encoded) = encode_frame(&resp) {
                if writer.write_all(&encoded).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            if behavior.disconnect_immediately && is_reconcile {
                break;
            }
        }
    });
    (port, handle)
}

#[test]
fn nt8_session_rejects_non_sim_account_and_persists_disconnected_snapshot() {
    let (state, dir) = test_state();
    let (port, handle) = spawn_mock_nt8_server(MockNt8Behavior {
        account_name: "LIVE-9999".to_owned(),
        is_sim: false,
        positions: vec![],
        disconnect_immediately: false,
    });
    let cfg = default_runner_cfg(port);
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let client = Nt8BridgeClient::from_stream(stream, Duration::from_secs(3)).unwrap();
    let mut adapter = Nt8ExecutionAdapter::new(
        client,
        cfg.handshake_policy(),
        &cfg.server_tz,
        7,
        Utc::now(),
    );
    let mut coordinator = CrossAccountCoordinator::new(30);

    let err = run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, None)
        .expect_err("non-sim account must be rejected");
    assert!(
        err.to_ascii_lowercase().contains("sim"),
        "unexpected error: {err}"
    );

    let snap = state
        .store
        .lock()
        .unwrap()
        .load_bridge_snapshot("lucid_flex_sim101")
        .unwrap()
        .unwrap();
    assert!(!snap.connected);
    assert_eq!(snap.broker_kind, "nt8");

    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nt8_session_unprotected_manual_position_halts_and_marks_sibling_unhealthy() {
    let (state, dir) = test_state();
    let (port, handle) = spawn_mock_nt8_server(MockNt8Behavior {
        account_name: "Sim101".to_owned(),
        is_sim: true,
        positions: vec![Nt8Position {
            position_id: "manual-1".to_owned(),
            symbol: "MESM26".to_owned(),
            direction: Direction::Long,
            quantity: 1,
            open_price: dec!(5800.00),
            stop_loss: dec!(0), // UNPROTECTED!
            take_profit: None,
            opened_at_utc: Utc::now(),
            signal_tag: String::new(),
            correlation_group: Some(CorrelationGroup::UsEquityIndex),
            micro_equivalent_count: 1,
            manual: true,
            unrealized_pnl_usd: dec!(0),
        }],
        disconnect_immediately: false,
    });
    let cfg = default_runner_cfg(port);
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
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
        thread::sleep(Duration::from_millis(120));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, Some(&stop)).unwrap();

    // Unprotected manual position marks sibling exposure unhealthy fail-closed.
    let siblings = coordinator.sibling_exposures_for("other_account", Utc::now());
    assert_eq!(siblings.len(), 1);
    assert!(!siblings[0].healthy);

    // Persisted in shared_open_positions & bridge_snapshots with broker_kind = "nt8".
    let store = state.store.lock().unwrap();
    let saved_pos = store.load_open_positions("lucid_flex_sim101").unwrap();
    assert_eq!(saved_pos.len(), 1);
    assert_eq!(saved_pos[0].ticket_or_id, "manual-1");
    let snap = store
        .load_bridge_snapshot("lucid_flex_sim101")
        .unwrap()
        .unwrap();
    assert!(snap.connected);
    assert_eq!(snap.broker_kind, "nt8");
    drop(store);

    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sim_port_session_records_fills_persists_trade_and_hydrates_on_restart() {
    let (state, dir) = test_state();
    let mes_cfg = FuturesInstrumentConfig::from_toml_file(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures/MES.toml"),
    )
    .unwrap();
    let mut port = SimExecutionPort::new(SimPortConfig {
        account_name: "Sim101".to_owned(),
        server_tz: "America/New_York".to_owned(),
        initial_balance: dec!(50000.00),
        session_flat_window: None,
        slippage_ticks_per_side: dec!(1),
    });
    port.register_futures_instrument("MESM26", mes_cfg);

    // Submit a protected bracket entry and close it via SL/TP tick to produce a fill event.
    let opened_at = Utc.with_ymd_and_hms(2026, 6, 1, 14, 0, 0).unwrap();
    port.process_tick("MESM26", dec!(5800.00), dec!(5800.25), opened_at);
    let ticket = pg_core::SignalTicket {
        account_id: "lucid_flex_sim101".to_owned(),
        strategy_id: "ny_orb_trend".to_owned(),
        symbol: "MESM26".to_owned(),
        direction: Direction::Long,
        magic_number: 1001,
        entry_price: dec!(5800.25),
        stop_loss: dec!(5795.25),
        take_profit: Some(dec!(5810.25)),
        final_lot_size: dec!(1),
        loss_per_lot_usd: dec!(25.00),
        actual_risk_usd: dec!(25.00),
        actual_risk_pct: dec!(0.0005),
        estimated_rt_fees_usd: dec!(1.24),
        correlation_group: Some(CorrelationGroup::UsEquityIndex),
        created_at_utc: opened_at,
    };
    let _ = pg_engine::ExecutionPort::submit_bracket_entry(&mut port, &ticket).unwrap();
    // Hit TP 20s later (not a microscalp).
    let closed_at = Utc.with_ymd_and_hms(2026, 6, 1, 14, 0, 20).unwrap();
    port.process_tick("MESM26", dec!(5811.00), dec!(5811.25), closed_at);

    let cfg = default_runner_cfg(5559);
    let mut coordinator = CrossAccountCoordinator::new(30);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_nt8_port_session(&state, &cfg, &mut port, &mut coordinator, Some(&stop)).unwrap();

    // Verify fill persisted in trades table with hold_duration_secs & fees_usd & broker_kind="sim".
    let store = state.store.lock().unwrap();
    let trades = store.list_trades(Some("lucid_flex_sim101"), None).unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].hold_duration_secs, 20);
    assert_eq!(
        trades[0].correlation_group.as_deref(),
        Some("us_equity_index")
    );
    assert_ne!(trades[0].fees_usd, "0.00");

    let snap = store
        .load_bridge_snapshot("lucid_flex_sim101")
        .unwrap()
        .unwrap();
    assert!(snap.connected);
    assert_eq!(snap.broker_kind, "sim");
    let saved_comp = store.load_compliance_state("lucid_flex_sim101").unwrap();
    assert!(saved_comp.is_some());
    drop(store);

    // Restart check: new coordinator hydrates persisted state & starts fail-closed until reconcile.
    let mut restarted = CrossAccountCoordinator::new(30);
    let loaded = state
        .store
        .lock()
        .unwrap()
        .load_compliance_state("lucid_flex_sim101")
        .unwrap()
        .unwrap();
    assert_eq!(loaded.account_id, "lucid_flex_sim101");
    restarted.register_account("lucid_flex_sim101");
    let sib = restarted.sibling_exposures_for("other", Utc::now());
    assert!(!sib[0].healthy);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nt8_session_disconnect_fails_closed() {
    let (state, dir) = test_state();
    let (port, handle) = spawn_mock_nt8_server(MockNt8Behavior {
        account_name: "Sim101".to_owned(),
        is_sim: true,
        positions: vec![],
        disconnect_immediately: true,
    });
    let cfg = default_runner_cfg(port);
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let client = Nt8BridgeClient::from_stream(stream, Duration::from_secs(3)).unwrap();
    let mut adapter = Nt8ExecutionAdapter::new(
        client,
        cfg.handshake_policy(),
        &cfg.server_tz,
        7,
        Utc::now(),
    );
    let mut coordinator = CrossAccountCoordinator::new(30);

    let res = run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, None);
    assert!(res.is_err(), "disconnect must return Err fail-closed");

    // Disconnect marked bridge_snapshots & coordinator unhealthy fail-closed.
    let sib = coordinator.sibling_exposures_for("other", Utc::now());
    assert!(!sib[0].healthy);
    let store = state.store.lock().unwrap();
    let snap = store
        .load_bridge_snapshot("lucid_flex_sim101")
        .unwrap()
        .unwrap();
    assert!(!snap.connected);
    assert_eq!(snap.broker_kind, "nt8");
    drop(store);

    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);
}

#[allow(dead_code)]
fn _unused_check(_: PortBrokerFill) {}
