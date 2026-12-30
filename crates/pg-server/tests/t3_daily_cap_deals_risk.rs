//! Regression tests for T3: persistent daily trade caps across restarts,
//! exact-once MT5 closing deal ingestion (including commission & swap),
//! exact-once NT8 fill deduplication, and real open-position risk calculation
//! replacing the hardcoded `0.0025`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::{Datelike, TimeZone, Utc, Weekday};
use pg_core::Direction;
use pg_engine::{CrossAccountCoordinator, Nt8ExecutionAdapter, StateStore};
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, BridgeClient,
    BridgeCommand, BridgeEvent, BridgeEventEnvelope, BridgeRequest, BridgeResponse,
    SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_nt8_bridge::{
    decode_frame as nt8_decode_frame, encode_frame as nt8_encode_frame, Nt8Bar, Nt8BridgeClient,
    Nt8Command, Nt8Event, Nt8EventEnvelope, Nt8ExecutionFill, Nt8HandshakeAck, Nt8Request,
    Nt8Response, Nt8SymbolSpec, SCHEMA_VERSION as NT8_SCHEMA_VERSION,
};
use pg_server::{
    run_mt5_session, run_nt8_port_session, AppState, BridgeRunnerConfig, Nt8RunnerConfig,
    SqliteStateStore, StoredAccountRecord, StoredTicketRecord,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn make_file_state(dir: &Path, account_rec: StoredAccountRecord, seed_account: bool) -> AppState {
    let _ = std::fs::create_dir_all(dir.join("data"));
    let _ = std::fs::create_dir_all(dir.join("snapshots"));
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let db_path = dir.join("protogen_t3.db");
    let store = SqliteStateStore::open_file(&db_path).unwrap();
    let state = AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"));
    {
        let mut s = state.store.lock().unwrap();
        let _ = s.save_news_events(&[], Utc::now(), "test");
    }
    if seed_account {
        state.seed_account(account_rec).unwrap();
    }
    state
}

fn temp_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "protogen_t3_{label}_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ))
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

fn build_ny_orb_bars() -> (Vec<Nt8Bar>, Vec<Nt8Bar>) {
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
    (m15, h1)
}

fn spawn_mt5_peer(
    positions: Vec<serde_json::Value>,
    deals: Vec<serde_json::Value>,
    balance: &'static str,
    equity: &'static str,
    extra_symbol_spec: Option<(&'static str, serde_json::Value)>,
) -> (u16, Arc<AtomicUsize>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let order_count = Arc::new(AtomicUsize::new(0));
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
                    "balance": balance,
                    "equity": equity,
                    "server_time_raw": athens_raw(Utc::now())
                }),
                BridgeCommand::ReconcileState { .. } => serde_json::json!({
                    "balance": balance,
                    "equity": equity,
                    "positions": positions,
                    "deals": deals,
                    "server_time_raw": athens_raw(Utc::now())
                }),
                BridgeCommand::GetSymbolSpec { symbol } => {
                    if let Some((extra_sym, ref spec)) = extra_symbol_spec {
                        if symbol.eq_ignore_ascii_case(extra_sym) {
                            let mut s = spec.clone();
                            s["server_time_raw"] = serde_json::json!(athens_raw(Utc::now()));
                            s
                        } else {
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
                    } else {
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
                }
                BridgeCommand::FetchBars {
                    symbol, timeframe, ..
                } => {
                    if symbol == "XAUUSD" && timeframe == "H1" {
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
                    serde_json::json!({ "balance": balance, "equity": equity })
                }
                BridgeCommand::OrderSend { .. } => {
                    let n = oc.fetch_add(1, Ordering::SeqCst) + 1;
                    serde_json::json!({ "order": n, "deal": n, "retcode": 10009 })
                }
                _ => serde_json::json!({ "retcode": 10009 }),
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
    (port, order_count, handle)
}

#[test]
fn mt5_daily_trade_cap_persists_across_restart() {
    let dir = temp_dir("mt5_cap");
    let rec = mt5_account("t3_mt5_cap");
    // Session 1: seed one sent_demo XAUUSD ticket executed today (max_trades_per_day = 1).
    {
        let state = make_file_state(&dir, rec.clone(), true);
        state
            .store
            .lock()
            .unwrap()
            .upsert_ticket(&StoredTicketRecord {
                id: "pg-XAUUSD-prior-1".to_owned(),
                account_id: "t3_mt5_cap".to_owned(),
                strategy_id: "donchian_trend".to_owned(),
                symbol: "XAUUSD".to_owned(),
                direction: "long".to_owned(),
                magic_number: 777,
                entry_price: "2300.00".to_owned(),
                stop_loss: "2290.00".to_owned(),
                take_profit: Some("2324.00".to_owned()),
                final_lot_size: "0.05".to_owned(),
                loss_per_lot_usd: "1000.00".to_owned(),
                actual_risk_usd: "50.00".to_owned(),
                actual_risk_pct: "0.0020".to_owned(),
                status: "sent_demo".to_owned(),
                skip_reason: None,
                created_at_utc: Utc::now().to_rfc3339(),
                fees_usd: "0.25".to_owned(),
                hold_duration_secs: 0,
                correlation_group: Some("metals".to_owned()),
            })
            .unwrap();
    }

    // Session 2 (restart): reopen SQLite from disk, broker is now flat, feed breakout bars.
    let state2 = make_file_state(&dir, rec, false);
    let (port, orders, handle) = spawn_mt5_peer(vec![], vec![], "25000.00", "25000.00", None);
    let cfg = BridgeRunnerConfig {
        port,
        account_id: "t3_mt5_cap".to_owned(),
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
        &state2,
        &cfg,
        &mut client,
        Some(&stop),
        Duration::from_millis(50),
    )
    .unwrap();
    drop(client);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        orders.load(Ordering::SeqCst),
        0,
        "XAUUSD max_trades_per_day=1 must hold across restart"
    );
}

#[test]
fn mt5_closing_deal_ingestion_deduplicates_across_polls_and_restart() {
    let dir = temp_dir("mt5_deals");
    let rec = mt5_account("t3_mt5_deals");
    let deal = serde_json::json!({
        "deal_ticket": 5001,
        "position_id": 88,
        "symbol": "EURUSD",
        "magic_number": 555,
        "volume": "0.10",
        "price": "1.09000",
        "profit": "150.00",
        "commission": "-2.00",
        "swap": "-1.50",
        "broker_time_raw": athens_raw(Utc::now())
    });

    // Run 1: broker replays deal #5001 on every poll.
    let state1 = make_file_state(&dir, rec.clone(), true);
    let (port1, _orders1, handle1) =
        spawn_mt5_peer(vec![], vec![deal.clone()], "25146.50", "25146.50", None);
    let cfg1 = BridgeRunnerConfig {
        port: port1,
        account_id: "t3_mt5_deals".to_owned(),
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
    let stop1 = Arc::new(AtomicBool::new(false));
    let sc1 = Arc::clone(&stop1);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        sc1.store(true, Ordering::Relaxed);
    });
    run_mt5_session(
        &state1,
        &cfg1,
        &mut c1,
        Some(&stop1),
        Duration::from_millis(50),
    )
    .unwrap();
    drop(c1);
    let _ = handle1.join();
    drop(state1);

    // Run 2 (restart): reopen DB and replay the exact same deal #5001 again!
    let state2 = make_file_state(&dir, rec, false);
    let (port2, _orders2, handle2) =
        spawn_mt5_peer(vec![], vec![deal], "25146.50", "25146.50", None);
    let cfg2 = BridgeRunnerConfig {
        port: port2,
        account_id: "t3_mt5_deals".to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["XAUUSD".to_owned()],
        strategy_id: "donchian_trend".to_owned(),
        timeframe: "H1".to_owned(),
        auth_token: None,
    };
    let s2 = TcpStream::connect(("127.0.0.1", port2)).unwrap();
    let mut c2 = BridgeClient::from_stream(s2, Duration::from_secs(3)).unwrap();
    let stop2 = Arc::new(AtomicBool::new(false));
    let sc2 = Arc::clone(&stop2);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        sc2.store(true, Ordering::Relaxed);
    });
    run_mt5_session(
        &state2,
        &cfg2,
        &mut c2,
        Some(&stop2),
        Duration::from_millis(50),
    )
    .unwrap();
    drop(c2);
    let _ = handle2.join();

    let (trades, comp) = {
        let store = state2.store.lock().unwrap();
        (
            store.list_trades(Some("t3_mt5_deals"), None).unwrap(),
            store
                .load_compliance_state("t3_mt5_deals")
                .unwrap()
                .unwrap(),
        )
    };
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(trades.len(), 1, "deal #5001 must be ingested exactly once");
    assert_eq!(trades[0].commission_usd, "-2.00");
    assert_eq!(trades[0].swap_usd, "-1.50");
    assert_eq!(trades[0].net_pnl_usd, "146.50");
    assert_eq!(
        comp.cycle_profit_usd,
        dec!(146.50),
        "replaying deal #5001 must not double-count compliance PnL"
    );
}

#[test]
fn mt5_open_position_risk_uses_entry_sl_volume_not_hardcoded_quarter_pct() {
    let dir = temp_dir("mt5_open_risk");
    let state = make_file_state(&dir, mt5_account("t3_mt5_risk"), true);

    // Open EURUSD long: 0.50 lots, entry 1.09000, SL 1.08000 => 100 pips * $5/pip = $500 = 2.0% risk!
    // Exceeds FundingPips max_total_open_risk_pct (1.0%), so a new XAUUSD entry must be rejected.
    let open_eur = serde_json::json!({
        "ticket": 101,
        "symbol": "EURUSD",
        "direction": "long",
        "magic_number": 999,
        "volume": "0.50",
        "open_price": "1.09000",
        "stop_loss": "1.08000",
        "take_profit": "1.11000",
        "profit": "0.00",
        "swap": "0.00"
    });
    let eur_spec = serde_json::json!({
        "symbol": "EURUSD",
        "tick_size": "0.00001",
        "tick_value": "1.00",
        "contract_size": "100000",
        "volume_min": "0.01",
        "volume_max": "100.00",
        "volume_step": "0.01",
        "stops_level_points": 0,
        "digits": 5,
        "bid": "1.09000",
        "ask": "1.09004"
    });

    let (port, orders, handle) = spawn_mt5_peer(
        vec![open_eur],
        vec![],
        "25000.00",
        "25000.00",
        Some(("EURUSD", eur_spec)),
    );
    let cfg = BridgeRunnerConfig {
        port,
        account_id: "t3_mt5_risk".to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["EURUSD".to_owned(), "XAUUSD".to_owned()],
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

    assert_eq!(
        orders.load(Ordering::SeqCst),
        0,
        "real open EURUSD risk (2.0%) must block new XAUUSD entry (hardcoded 0.25% would allow it)"
    );
}

#[test]
fn nt8_daily_cap_and_fill_dedup_hold_across_restart() {
    let dir = temp_dir("nt8_cap_dedup");
    let rec = nt8_account("t3_nt8_cap");
    let state = make_file_state(&dir, rec.clone(), true);

    // Seed 2 sent_demo tickets on MESM26 today (MES max_trades_per_day = 2).
    {
        let mut store = state.store.lock().unwrap();
        for i in 1..=2 {
            store
                .upsert_ticket(&StoredTicketRecord {
                    id: format!("nt8-MESM26-seed-{i}"),
                    account_id: "t3_nt8_cap".to_owned(),
                    strategy_id: "ny_orb_trend".to_owned(),
                    symbol: "MESM26".to_owned(),
                    direction: "long".to_owned(),
                    magic_number: 1,
                    entry_price: "5860.00".to_owned(),
                    stop_loss: "5850.00".to_owned(),
                    take_profit: Some("5880.00".to_owned()),
                    final_lot_size: "1".to_owned(),
                    loss_per_lot_usd: "50.00".to_owned(),
                    actual_risk_usd: "50.00".to_owned(),
                    actual_risk_pct: "0.0010".to_owned(),
                    status: "sent_demo".to_owned(),
                    skip_reason: None,
                    created_at_utc: Utc::now().to_rfc3339(),
                    fees_usd: "1.00".to_owned(),
                    hold_duration_secs: 0,
                    correlation_group: Some("us_equity_index".to_owned()),
                })
                .unwrap();
        }
    }
    drop(state);

    let state2 = make_file_state(&dir, rec, false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let order_count = Arc::new(AtomicUsize::new(0));
    let oc = Arc::clone(&order_count);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut sent_fill = false;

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
                    balance: dec!(50098.00),
                    equity: dec!(50098.00),
                    protocol_version: NT8_SCHEMA_VERSION,
                    timestamp_utc: Utc::now(),
                    auth_token: String::new(),
                })
                .unwrap(),
                Nt8Command::ReconcileState { .. } => serde_json::json!({
                    "account_name": "Sim101",
                    "balance": "50098.00",
                    "equity": "50098.00",
                    "positions": [],
                    "fills": [],
                    "timestamp_utc": Utc::now().to_rfc3339(),
                }),
                Nt8Command::GetSymbolSpec { symbol } => {
                    if !sent_fill {
                        sent_fill = true;
                        // Emit the exact same fill_id twice to verify NT8 fill deduplication.
                        let fill = Nt8ExecutionFill {
                            fill_id: "exec-dup-99".to_owned(),
                            position_id: "pos-99".to_owned(),
                            symbol: "MESM26".to_owned(),
                            signal_tag: "ny_orb_trend".to_owned(),
                            direction: Direction::Long,
                            quantity: 2,
                            price: dec!(5870.00),
                            opened_at_utc: Some(Utc::now() - chrono::Duration::seconds(60)),
                            closed_at_utc: Utc::now(),
                            hold_duration_secs: 60,
                            gross_pnl_usd: dec!(100.00),
                            commission_usd: dec!(-2.00),
                            fees_usd: dec!(0.00),
                        };
                        for _ in 0..2 {
                            let ev = Nt8EventEnvelope {
                                kind: "event".to_owned(),
                                schema_version: NT8_SCHEMA_VERSION,
                                event: Nt8Event::ExecutionFill(fill.clone()),
                            };
                            let _ = stream.write_all(&nt8_encode_frame(&ev).unwrap());
                        }
                    }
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
                    .unwrap()
                }
                Nt8Command::FetchBars { timeframe, .. } => {
                    let (m15, h1) = build_ny_orb_bars();
                    if timeframe == "M15" {
                        serde_json::to_value(m15).unwrap()
                    } else {
                        serde_json::to_value(h1).unwrap()
                    }
                }
                Nt8Command::SubmitEntryBracket { .. } => {
                    oc.fetch_add(1, Ordering::SeqCst);
                    serde_json::json!({ "order_id": "bad" })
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
        account_id: "t3_nt8_cap".to_owned(),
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
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let client = Nt8BridgeClient::from_stream(s, Duration::from_secs(3)).unwrap();
    let mut adapter = Nt8ExecutionAdapter::new(
        client,
        cfg.handshake_policy(),
        &cfg.server_tz,
        7,
        Utc::now(),
    );
    let mut coordinator = CrossAccountCoordinator::new(30);
    let stop = Arc::new(AtomicBool::new(false));
    let sc = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(350));
        sc.store(true, Ordering::Relaxed);
    });
    run_nt8_port_session(&state2, &cfg, &mut adapter, &mut coordinator, Some(&stop)).unwrap();
    let _ = handle.join();

    let (trades, comp) = {
        let store = state2.store.lock().unwrap();
        (
            store.list_trades(Some("t3_nt8_cap"), None).unwrap(),
            store.load_compliance_state("t3_nt8_cap").unwrap().unwrap(),
        )
    };
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        order_count.load(Ordering::SeqCst),
        0,
        "NT8 MES max_trades_per_day=2 must hold across restart"
    );
    assert_eq!(trades.len(), 1, "replayed NT8 fill must be stored once");
    assert_eq!(
        comp.cycle_profit_usd,
        dec!(98.00),
        "replayed NT8 fill must not double-count compliance PnL"
    );
}
