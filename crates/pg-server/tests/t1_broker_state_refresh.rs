//! Regression tests for T1: broker state refresh, NT8 balance/equity propagation,
//! fail-closed refresh errors, and in-flight order de-duplication across both MT5 and NT8 paths.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::{Datelike, TimeZone, Utc, Weekday};
use pg_core::CorrelationGroup;
use pg_engine::{CrossAccountCoordinator, Nt8ExecutionAdapter, StateStore};
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, BridgeClient,
    BridgeCommand, BridgeEvent, BridgeEventEnvelope, BridgeRequest, BridgeResponse,
    SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_nt8_bridge::{
    decode_frame as nt8_decode_frame, encode_frame as nt8_encode_frame, Nt8Bar, Nt8BridgeClient,
    Nt8Command, Nt8Event, Nt8EventEnvelope, Nt8HandshakeAck, Nt8Position, Nt8Request, Nt8Response,
    Nt8SymbolSpec, SCHEMA_VERSION as NT8_SCHEMA_VERSION,
};
use pg_server::{
    run_mt5_session, run_nt8_port_session, AppState, BridgeRunnerConfig, Nt8RunnerConfig,
    SqliteStateStore, StoredAccountRecord,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn make_temp_state(account_rec: StoredAccountRecord) -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t1_test_{}_{}",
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

fn prev_weekday_ny(now_utc: chrono::DateTime<Utc>) -> chrono::NaiveDate {
    let ny = pg_core::parse_tz("America/New_York").unwrap();
    let mut d = now_utc.with_timezone(&ny).date_naive() - chrono::Duration::days(1);
    while matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
        d -= chrono::Duration::days(1);
    }
    d
}

fn ny_local_to_utc(date: chrono::NaiveDate, hour: u32, min: u32) -> chrono::DateTime<Utc> {
    let ny = pg_core::parse_tz("America/New_York").unwrap();
    let naive = date.and_hms_opt(hour, min, 0).unwrap();
    ny.from_local_datetime(&naive)
        .single()
        .unwrap()
        .with_timezone(&Utc)
}

/// Builds synthetic M15 + H1 bars on the previous weekday that trigger `ny_orb_trend`
/// on breakout bar 10:00 ET, pull back on 10:15 ET, and break out again on 10:30 ET.
fn build_ny_orb_bars(stage: usize) -> (Vec<Nt8Bar>, Vec<Nt8Bar>) {
    let day = prev_weekday_ny(Utc::now());
    let mut h1 = Vec::new();
    let h1_end = ny_local_to_utc(day, 9, 0);
    for i in 0..60 {
        let ts = h1_end - chrono::Duration::hours(60 - i as i64);
        let base = dec!(5800.00) + Decimal::from(i as i64) * dec!(1.00);
        h1.push(Nt8Bar {
            symbol: "MESM26".to_owned(),
            timeframe: "H1".to_owned(),
            timestamp_utc: ts,
            open: base,
            high: base + dec!(1.50),
            low: base - dec!(0.50),
            close: base + dec!(1.00),
            volume: 1000,
        });
    }

    let mut m15 = Vec::new();
    let rth_open = ny_local_to_utc(day, 9, 30);
    for i in 0..20 {
        let ts = rth_open - chrono::Duration::minutes((20 - i as i64) * 15);
        m15.push(Nt8Bar {
            symbol: "MESM26".to_owned(),
            timeframe: "M15".to_owned(),
            timestamp_utc: ts,
            open: dec!(5858.00),
            high: dec!(5860.00),
            low: dec!(5857.50),
            close: dec!(5858.50),
            volume: 500,
        });
    }
    m15.push(Nt8Bar {
        symbol: "MESM26".to_owned(),
        timeframe: "M15".to_owned(),
        timestamp_utc: ny_local_to_utc(day, 9, 30),
        open: dec!(5858.00),
        high: dec!(5861.00),
        low: dec!(5856.00),
        close: dec!(5859.00),
        volume: 800,
    });
    m15.push(Nt8Bar {
        symbol: "MESM26".to_owned(),
        timeframe: "M15".to_owned(),
        timestamp_utc: ny_local_to_utc(day, 9, 45),
        open: dec!(5859.00),
        high: dec!(5862.00),
        low: dec!(5857.00),
        close: dec!(5861.50),
        volume: 900,
    });
    m15.push(Nt8Bar {
        symbol: "MESM26".to_owned(),
        timeframe: "M15".to_owned(),
        timestamp_utc: ny_local_to_utc(day, 10, 0),
        open: dec!(5861.50),
        high: dec!(5864.50),
        low: dec!(5861.00),
        close: dec!(5864.00),
        volume: 1200,
    });
    if stage >= 1 {
        m15.push(Nt8Bar {
            symbol: "MESM26".to_owned(),
            timeframe: "M15".to_owned(),
            timestamp_utc: ny_local_to_utc(day, 10, 15),
            open: dec!(5864.00),
            high: dec!(5864.25),
            low: dec!(5860.50),
            close: dec!(5861.00),
            volume: 900,
        });
    }
    if stage >= 2 {
        m15.push(Nt8Bar {
            symbol: "MESM26".to_owned(),
            timeframe: "M15".to_owned(),
            timestamp_utc: ny_local_to_utc(day, 10, 30),
            open: dec!(5861.25),
            high: dec!(5865.50),
            low: dec!(5861.00),
            close: dec!(5865.00),
            volume: 1300,
        });
    }
    (m15, h1)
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

fn run_mt5_scenario(
    account_id: &str,
    slow_position_update: bool,
    drop_equity_after_order: bool,
    run_ms: u64,
) -> (usize, usize, usize, String, usize) {
    let (state, dir) = make_temp_state(mt5_account(account_id));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let reconcile_count = Arc::new(AtomicUsize::new(0));
    let order_count = Arc::new(AtomicUsize::new(0));
    let close_count = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&reconcile_count);
    let oc = Arc::clone(&order_count);
    let cc = Arc::clone(&close_count);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let positions: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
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
                BridgeCommand::ReconcileState { .. } => {
                    rc.fetch_add(1, Ordering::SeqCst);
                    let pos = if slow_position_update {
                        Vec::new()
                    } else {
                        positions.lock().unwrap().clone()
                    };
                    let eq = if drop_equity_after_order && oc.load(Ordering::SeqCst) >= 1 {
                        "23000.00"
                    } else {
                        "25000.00"
                    };
                    serde_json::json!({
                        "balance": "25000.00",
                        "equity": eq,
                        "positions": pos,
                        "deals": [],
                        "server_time_raw": athens_raw(Utc::now())
                    })
                }
                BridgeCommand::GetSymbolSpec { symbol } => {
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
                        "server_time_raw": athens_raw(Utc::now())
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
                    let p = 2000 + 299 + step;
                    let ev = BridgeEventEnvelope {
                        kind: "event".to_owned(),
                        schema_version: MT5_SCHEMA_VERSION,
                        event: BridgeEvent::Tick {
                            symbol: "XAUUSD".to_owned(),
                            bid: Decimal::from(p),
                            ask: Decimal::from(p) + dec!(0.10),
                            spread_points: 10,
                            server_time_raw: athens_raw(Utc::now()),
                        },
                    };
                    let _ = stream.write_all(&mt5_encode_frame(&ev).unwrap());
                    // Intentionally leave ping equity stale at 25000.00 to prove reconcile_state wins!
                    serde_json::json!({ "balance": "25000.00", "equity": "25000.00" })
                }
                BridgeCommand::OrderSend {
                    symbol,
                    direction,
                    volume,
                    stop_loss,
                    take_profit,
                    magic_number,
                    ..
                } => {
                    let n = oc.fetch_add(1, Ordering::SeqCst) + 1;
                    positions.lock().unwrap().push(serde_json::json!({
                        "ticket": n,
                        "symbol": symbol,
                        "direction": direction,
                        "magic_number": magic_number,
                        "volume": volume.to_string(),
                        "open_price": "2300.00",
                        "stop_loss": stop_loss.to_string(),
                        "take_profit": take_profit.unwrap_or(Decimal::ZERO).to_string(),
                        "profit": "0.00",
                        "swap": "0.00"
                    }));
                    serde_json::json!({ "order": n, "deal": n, "retcode": 10009 })
                }
                BridgeCommand::ClosePosition { .. } => {
                    cc.fetch_add(1, Ordering::SeqCst);
                    positions.lock().unwrap().clear();
                    serde_json::json!({ "retcode": 10009 })
                }
                BridgeCommand::ModifySltp { .. } => serde_json::json!({ "retcode": 10009 }),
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
        account_id: account_id.to_owned(),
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
        thread::sleep(Duration::from_millis(run_ms));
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

    let snap = state
        .store
        .lock()
        .unwrap()
        .load_bridge_snapshot(account_id)
        .unwrap()
        .unwrap();
    let open_pos_len = serde_json::from_str::<Vec<serde_json::Value>>(&snap.open_positions_json)
        .unwrap()
        .len();
    let _ = std::fs::remove_dir_all(&dir);
    (
        reconcile_count.load(Ordering::SeqCst),
        order_count.load(Ordering::SeqCst),
        close_count.load(Ordering::SeqCst),
        snap.equity,
        open_pos_len,
    )
}

#[test]
fn mt5_does_not_stack_second_entry_while_first_position_open() {
    // 800ms at 50ms poll => ~15 bars (> donchian_trend cooldown_bars = 6).
    let (recs, orders, _closes, _eq, open_pos_len) =
        run_mt5_scenario("t1_mt5_stack", false, false, 800);
    assert!(
        recs >= 10,
        "expected reconcile_state every cycle + after order, got {recs}"
    );
    assert_eq!(
        orders, 1,
        "expected exactly 1 MT5 entry while position #1 is open, got {orders}"
    );
    assert_eq!(
        open_pos_len, 1,
        "expected persisted MT5 snapshot to reflect 1 open position"
    );
}

#[test]
fn mt5_blocks_duplicate_entry_when_broker_position_update_is_slow() {
    let (recs, orders, _closes, _eq, _open_pos_len) =
        run_mt5_scenario("t1_mt5_inflight", true, false, 800);
    assert!(recs >= 10, "expected repeated reconciles, got {recs}");
    assert_eq!(
        orders, 1,
        "in-flight order guard must prevent duplicate MT5 entry while broker positions lag, got {orders}"
    );
}

#[test]
fn mt5_floating_loss_from_refreshed_state_reaches_compliance_and_flattens() {
    let (_recs, orders, closes, eq, _open_pos_len) =
        run_mt5_scenario("t1_mt5_loss", false, true, 500);
    assert_eq!(orders, 1, "expected initial MT5 entry to open");
    assert_eq!(
        eq, "23000.00",
        "expected reconcile_state equity to override stale ping equity"
    );
    assert!(
        closes >= 1,
        "expected floating loss from refreshed broker state to trigger emergency ClosePosition"
    );
}

fn run_nt8_stack_scenario(account_id: &str, slow_position_update: bool) -> (usize, usize, usize) {
    let (state, dir) = make_temp_state(nt8_account(account_id));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let order_count = Arc::new(AtomicUsize::new(0));
    let reconcile_count = Arc::new(AtomicUsize::new(0));
    let oc = Arc::clone(&order_count);
    let rc = Arc::clone(&reconcile_count);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut positions: Vec<Nt8Position> = Vec::new();
        let mut m15_fetches = 0usize;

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
                    rc.fetch_add(1, Ordering::SeqCst);
                    let reported = if slow_position_update {
                        Vec::new()
                    } else {
                        positions.clone()
                    };
                    serde_json::json!({
                        "account_name": "Sim101",
                        "balance": "50000.00",
                        "equity": "50000.00",
                        "positions": reported,
                        "fills": [],
                        "timestamp_utc": Utc::now().to_rfc3339(),
                    })
                }
                Nt8Command::GetSymbolSpec { symbol } => serde_json::to_value(Nt8SymbolSpec {
                    symbol,
                    root_symbol: "MES".to_owned(),
                    exchange: "CME".to_owned(),
                    tick_size: dec!(0.25),
                    tick_value_usd: dec!(1.25),
                    point_value_usd: dec!(5.00),
                    micro_equivalent_weight: 1,
                    bid: dec!(5864.00),
                    ask: dec!(5864.25),
                })
                .unwrap(),
                Nt8Command::FetchBars { timeframe, .. } => {
                    if timeframe == "M15" {
                        let stage = m15_fetches.min(2);
                        m15_fetches += 1;
                        let (m15, _) = build_ny_orb_bars(stage);
                        serde_json::to_value(m15).unwrap()
                    } else {
                        let (_, h1) = build_ny_orb_bars(0);
                        serde_json::to_value(h1).unwrap()
                    }
                }
                Nt8Command::SubmitEntryBracket {
                    symbol,
                    direction,
                    quantity,
                    reference_price,
                    stop_loss,
                    take_profit,
                    signal_tag,
                    ..
                } => {
                    let n = oc.fetch_add(1, Ordering::SeqCst) + 1;
                    let pid = format!("pos-{n}");
                    positions.push(Nt8Position {
                        position_id: pid.clone(),
                        symbol,
                        direction,
                        quantity,
                        open_price: reference_price,
                        stop_loss,
                        take_profit,
                        opened_at_utc: Utc::now(),
                        signal_tag,
                        correlation_group: Some(CorrelationGroup::UsEquityIndex),
                        micro_equivalent_count: quantity,
                        manual: false,
                        unrealized_pnl_usd: Decimal::ZERO,
                    });
                    serde_json::json!({ "order_id": pid })
                }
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
        port,
        account_id: account_id.to_owned(),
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
        thread::sleep(Duration::from_millis(450));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, Some(&stop)).unwrap();
    let _ = handle.join();

    let saved_pos = state
        .store
        .lock()
        .unwrap()
        .load_open_positions(account_id)
        .unwrap()
        .len();
    let _ = std::fs::remove_dir_all(&dir);
    (
        reconcile_count.load(Ordering::SeqCst),
        order_count.load(Ordering::SeqCst),
        saved_pos,
    )
}

#[test]
fn nt8_does_not_stack_second_entry_while_first_position_open() {
    let (recs, orders, saved_pos) = run_nt8_stack_scenario("t1_nt8_stack", false);
    assert!(
        recs >= 3,
        "expected NT8 broker state to be reconciled every cycle, got {recs}"
    );
    assert_eq!(
        orders, 1,
        "expected exactly 1 NT8 entry while position #1 is open, got {orders}"
    );
    assert_eq!(saved_pos, 1, "expected 1 persisted NT8 open position");
}

#[test]
fn nt8_blocks_duplicate_entry_when_broker_position_update_is_slow() {
    let (recs, orders, _saved_pos) = run_nt8_stack_scenario("t1_nt8_inflight", true);
    assert!(recs >= 3, "expected repeated NT8 reconciles, got {recs}");
    assert_eq!(
        orders, 1,
        "in-flight order guard must prevent duplicate NT8 entry while broker positions lag, got {orders}"
    );
}

#[test]
fn nt8_heartbeat_floating_loss_reaches_compliance_and_flattens() {
    let (state, dir) = make_temp_state(nt8_account("t1_nt8_eq"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let flatten_count = Arc::new(AtomicUsize::new(0));
    let fc = Arc::clone(&flatten_count);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut sent_hb = false;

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
                    let eq = if sent_hb { "48700.00" } else { "50000.00" };
                    serde_json::json!({
                        "account_name": "Sim101",
                        "balance": "50000.00",
                        "equity": eq,
                        "positions": [{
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
                            "unrealized_pnl_usd": if sent_hb { "-1300.00" } else { "0.00" }
                        }],
                        "fills": [],
                        "timestamp_utc": Utc::now().to_rfc3339(),
                    })
                }
                Nt8Command::GetSymbolSpec { symbol } => {
                    if !sent_hb {
                        sent_hb = true;
                        let hb = Nt8EventEnvelope {
                            kind: "event".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            event: Nt8Event::Heartbeat {
                                account_name: "Sim101".to_owned(),
                                balance: dec!(50000.00),
                                equity: dec!(48700.00),
                                positions_count: 1,
                                timestamp_utc: Utc::now(),
                            },
                        };
                        let _ = stream.write_all(&nt8_encode_frame(&hb).unwrap());
                    }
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
                    .unwrap()
                }
                Nt8Command::FetchBars { .. } => serde_json::json!([]),
                Nt8Command::FlattenAll { .. } => {
                    fc.fetch_add(1, Ordering::SeqCst);
                    serde_json::json!({ "ok": true })
                }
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
        port,
        account_id: "t1_nt8_eq".to_owned(),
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
        thread::sleep(Duration::from_millis(350));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, Some(&stop)).unwrap();
    let _ = handle.join();

    let snap = state
        .store
        .lock()
        .unwrap()
        .load_bridge_snapshot("t1_nt8_eq")
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        snap.equity, "48700.00",
        "expected NT8 broker equity from heartbeat/reconcile to reach snapshot, got {}",
        snap.equity
    );
    assert!(
        flatten_count.load(Ordering::SeqCst) >= 1,
        "expected floating loss from NT8 heartbeat/reconcile to trigger compliance FlattenAll"
    );
}

#[test]
fn nt8_failed_refresh_blocks_new_entries_but_allows_protective_exits() {
    let (state, dir) = make_temp_state(nt8_account("t1_nt8_fail_refresh"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let order_count = Arc::new(AtomicUsize::new(0));
    let flatten_count = Arc::new(AtomicUsize::new(0));
    let oc = Arc::clone(&order_count);
    let fc = Arc::clone(&flatten_count);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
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
                            equity: dec!(50000.00),
                            protocol_version: NT8_SCHEMA_VERSION,
                            timestamp_utc: Utc::now(),
                            auth_token: String::new(),
                        })
                        .unwrap(),
                    ),
                },
                Nt8Command::ReconcileState { .. } => {
                    reconcile_calls += 1;
                    if reconcile_calls == 1 {
                        Nt8Response {
                            kind: "response".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            request_id: req.request_id,
                            ok: true,
                            error: None,
                            data: Some(serde_json::json!({
                                "account_name": "Sim101",
                                "balance": "50000.00",
                                "equity": "50000.00",
                                "positions": [],
                                "fills": [],
                                "timestamp_utc": Utc::now().to_rfc3339(),
                            })),
                        }
                    } else {
                        // Fail subsequent refreshes while emitting a heartbeat equity breach.
                        let hb = Nt8EventEnvelope {
                            kind: "event".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            event: Nt8Event::Heartbeat {
                                account_name: "Sim101".to_owned(),
                                balance: dec!(50000.00),
                                equity: dec!(48700.00),
                                positions_count: 1,
                                timestamp_utc: Utc::now(),
                            },
                        };
                        let _ = stream.write_all(&nt8_encode_frame(&hb).unwrap());
                        Nt8Response {
                            kind: "response".to_owned(),
                            schema_version: NT8_SCHEMA_VERSION,
                            request_id: req.request_id,
                            ok: false,
                            error: Some("transient reconcile error".to_owned()),
                            data: None,
                        }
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
                            bid: dec!(5864.00),
                            ask: dec!(5864.25),
                        })
                        .unwrap(),
                    ),
                },
                Nt8Command::FetchBars { timeframe, .. } => {
                    let data = if timeframe == "M15" {
                        serde_json::to_value(build_ny_orb_bars(0).0).unwrap()
                    } else {
                        serde_json::to_value(build_ny_orb_bars(0).1).unwrap()
                    };
                    Nt8Response {
                        kind: "response".to_owned(),
                        schema_version: NT8_SCHEMA_VERSION,
                        request_id: req.request_id,
                        ok: true,
                        error: None,
                        data: Some(data),
                    }
                }
                Nt8Command::SubmitEntryBracket { .. } => {
                    oc.fetch_add(1, Ordering::SeqCst);
                    Nt8Response {
                        kind: "response".to_owned(),
                        schema_version: NT8_SCHEMA_VERSION,
                        request_id: req.request_id,
                        ok: true,
                        error: None,
                        data: Some(serde_json::json!({ "order_id": "bad-entry" })),
                    }
                }
                Nt8Command::FlattenAll { .. } => {
                    fc.fetch_add(1, Ordering::SeqCst);
                    Nt8Response {
                        kind: "response".to_owned(),
                        schema_version: NT8_SCHEMA_VERSION,
                        request_id: req.request_id,
                        ok: true,
                        error: None,
                        data: Some(serde_json::json!({ "ok": true })),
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
        account_id: "t1_nt8_fail_refresh".to_owned(),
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
        thread::sleep(Duration::from_millis(350));
        stop_clone.store(true, Ordering::Relaxed);
    });

    run_nt8_port_session(&state, &cfg, &mut adapter, &mut coordinator, Some(&stop)).unwrap();
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        order_count.load(Ordering::SeqCst),
        0,
        "failed refresh must block NEW entries fail-closed"
    );
    assert!(
        flatten_count.load(Ordering::SeqCst) >= 1,
        "failed refresh must STILL allow protective FlattenAll exits"
    );
}
