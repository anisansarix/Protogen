//! Regression tests for T4: completed H4 bucket evaluation, sufficient H1 history fetch
//! for H4 `donchian_trend`, `last_bar_ts` initialization from the evaluated timeframe,
//! closed-only HTF inputs, and incremental-live vs batch-backtest signal parity.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::{TimeZone, Timelike, Utc};
use pg_data::resample_h1_to_h4;
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, BridgeClient,
    BridgeCommand, BridgeEvent, BridgeEventEnvelope, BridgeRequest, BridgeResponse,
    SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_server::{
    run_mt5_session, AppState, BridgeRunnerConfig, SqliteStateStore, StoredAccountRecord,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn make_temp_state(id: &str) -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t4_{id}_{}",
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

#[test]
fn mt5_h4_fetches_enough_history_and_skips_partial_bucket() {
    let (state, dir) = make_temp_state("t4_mt5_h4");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let max_h1_count = Arc::new(AtomicU32::new(0));
    let order_count = Arc::new(AtomicUsize::new(0));
    let mc = Arc::clone(&max_h1_count);
    let oc = Arc::clone(&order_count);

    // Construct a sequence of H1 bars ending in a PARTIAL current H4 bucket!
    // Align end to the current UTC 4-hour bucket start (so at least 1 H1 bar inside the
    // currently-forming H4 bucket exists right now; skip forward if now is exact H4 boundary).
    let now = Utc::now();
    let h4_start_ts = now.timestamp().div_euclid(14_400) * 14_400;
    let partial_bucket_start = Utc.timestamp_opt(h4_start_ts, 0).single().unwrap();
    let latest_partial_h1 = if now.hour() % 4 == 0 {
        partial_bucket_start
    } else {
        partial_bucket_start + chrono::Duration::hours(i64::from(now.hour() % 4))
    };
    let bar_count_total: i64 = 960;

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut h1_fetches = 0usize;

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
                    "bid": "2950.00",
                    "ask": "2950.10",
                    "server_time_raw": athens_raw(Utc::now())
                }),
                BridgeCommand::FetchBars {
                    timeframe, count, ..
                } => {
                    if timeframe == "H1" {
                        mc.fetch_max(count, Ordering::SeqCst);
                        h1_fetches += 1;
                    }
                    let n = i64::from(count.min(bar_count_total as u32));
                    let end_bar = if h1_fetches <= 1 {
                        latest_partial_h1 - chrono::Duration::hours(4)
                    } else {
                        latest_partial_h1
                    };
                    let bars: Vec<_> = (0..n)
                        .map(|idx| {
                            let i = bar_count_total - n + idx;
                            let ts = end_bar - chrono::Duration::hours(n - 1 - idx);
                            let c = dec!(2000) + Decimal::from(i);
                            serde_json::json!({
                                "broker_time_raw": athens_raw(ts),
                                "open": (c - dec!(0.50)).to_string(),
                                "high": (c + dec!(0.50)).to_string(),
                                "low": (c - dec!(0.70)).to_string(),
                                "close": c.to_string(),
                                "tick_volume": 100,
                                "spread_points": 10
                            })
                        })
                        .collect();
                    serde_json::json!({ "bars": bars })
                }
                BridgeCommand::Ping => {
                    let ev = BridgeEventEnvelope {
                        kind: "event".to_owned(),
                        schema_version: MT5_SCHEMA_VERSION,
                        event: BridgeEvent::Tick {
                            symbol: "XAUUSD".to_owned(),
                            bid: dec!(2950.00),
                            ask: dec!(2950.10),
                            spread_points: 10,
                            server_time_raw: athens_raw(Utc::now()),
                        },
                    };
                    let _ = stream.write_all(&mt5_encode_frame(&ev).unwrap());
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
        account_id: "t4_mt5_h4".to_owned(),
        expected_login: 1,
        expected_server: "Demo".to_owned(),
        server_tz: "Europe/Athens".to_owned(),
        symbols: vec!["XAUUSD".to_owned()],
        strategy_id: "donchian_trend".to_owned(),
        timeframe: "H4".to_owned(),
        auth_token: None,
    };
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut c = BridgeClient::from_stream(s, Duration::from_secs(3)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sc = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        sc.store(true, Ordering::Relaxed);
    });
    run_mt5_session(&state, &cfg, &mut c, Some(&stop), Duration::from_millis(50)).unwrap();
    drop(c);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        max_h1_count.load(Ordering::SeqCst) >= 850,
        "H4 donchian_trend needs >=202 H4 bars (>=808 H1 bars), got max count {}",
        max_h1_count.load(Ordering::SeqCst)
    );
    // Keep reference to resample_h1_to_h4 to demonstrate bug on unmodified code.
    let _ = resample_h1_to_h4(&[]);
    assert_eq!(
        order_count.load(Ordering::SeqCst),
        0,
        "incomplete H4 bucket must NOT trigger an entry order"
    );
}

#[test]
fn h1_to_h4_closed_incremental_live_matches_batch_backtest_signals() {
    use chrono::Datelike;
    use pg_core::{Direction, InstrumentConfig};
    use pg_data::{resample_h1_to_h4_closed, Timeframe, UtcBar};
    use pg_strategy::{DonchianTrendStrategy, Strategy, StrategyContext, StrategyDecision};

    // Build 1150 weekday H1 bars starting on Monday 2026-01-05 00:00 UTC (skipping Sat/Sun
    // and Friday >= 22:00 UTC / Sunday < 22:00 UTC to model a realistic FX weekend gap!).
    let mut h1: Vec<UtcBar> = Vec::new();
    let mut ts = Utc.with_ymd_and_hms(2026, 1, 5, 0, 0, 0).unwrap();
    let mut price = dec!(2000.00);
    while h1.len() < 1150 {
        let wd = ts.weekday();
        let hr = ts.hour();
        let closed_market = wd == chrono::Weekday::Sat
            || (wd == chrono::Weekday::Fri && hr >= 22)
            || (wd == chrono::Weekday::Sun && hr < 22);
        if !closed_market {
            let drift = if h1.len() % 11 == 0 {
                dec!(-0.60)
            } else {
                dec!(1.40)
            };
            price += drift;
            h1.push(UtcBar::new(
                "XAUUSD".to_owned(),
                Timeframe::H1,
                ts,
                price - dec!(0.50),
                price + dec!(1.10),
                price - dec!(0.90),
                price,
                150,
                12,
            ));
        }
        ts += chrono::Duration::hours(1);
    }

    let inst_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/instruments/XAUUSD.toml");
    let inst = InstrumentConfig::from_toml_file(&inst_path).unwrap();

    // 1. Batch backtest: resample full history once, evaluate each closed H4 bar sequentially.
    let final_now = h1.last().unwrap().open_time_utc + chrono::Duration::hours(4);
    let batch_h4 = resample_h1_to_h4_closed(&h1, final_now);
    assert!(batch_h4.len() > 210, "need >210 H4 bars for donchian_trend");
    let mut batch_strat = DonchianTrendStrategy::default();
    let mut batch_signals: Vec<(chrono::DateTime<Utc>, Direction, Decimal, Decimal)> = Vec::new();
    for i in 0..batch_h4.len() {
        let slice = &batch_h4[..=i];
        let bar_close_now = batch_h4[i].open_time_utc + chrono::Duration::hours(4);
        let d = batch_strat.on_closed_bar(&StrategyContext {
            now_utc: bar_close_now,
            instrument: &inst,
            ltf_bars: slice,
            htf_bars: slice,
            open_position: None,
        });
        if let StrategyDecision::Enter(intent) = d {
            batch_signals.push((
                batch_h4[i].open_time_utc,
                intent.direction,
                intent.entry_price,
                intent.stop_loss,
            ));
        }
    }

    // 2. Incremental live loop: feed one H1 bar at a time, evaluate only on newly completed H4 buckets.
    let mut live_strat = DonchianTrendStrategy::default();
    let mut live_h4_emitted: Vec<UtcBar> = Vec::new();
    let mut live_signals: Vec<(chrono::DateTime<Utc>, Direction, Decimal, Decimal)> = Vec::new();
    let mut last_ts: Option<chrono::DateTime<Utc>> = None;
    for end in 1..=h1.len() {
        let now_utc = h1[end - 1].open_time_utc + chrono::Duration::hours(1);
        let h4 = resample_h1_to_h4_closed(&h1[..end], now_utc);
        let Some(newest) = h4.last() else {
            continue;
        };
        if last_ts == Some(newest.open_time_utc) {
            continue;
        }
        last_ts = Some(newest.open_time_utc);
        live_h4_emitted.push(newest.clone());
        let d = live_strat.on_closed_bar(&StrategyContext {
            now_utc,
            instrument: &inst,
            ltf_bars: &h4,
            htf_bars: &h4,
            open_position: None,
        });
        if let StrategyDecision::Enter(intent) = d {
            live_signals.push((
                newest.open_time_utc,
                intent.direction,
                intent.entry_price,
                intent.stop_loss,
            ));
        }
    }

    // Note: if final H1 bar falls inside an incomplete trailing H4 bucket, drop it from batch comparison.
    let last_h1_close = h1.last().unwrap().open_time_utc + chrono::Duration::hours(1);
    let batch_completed_at_last_h1 = resample_h1_to_h4_closed(&h1, last_h1_close);
    assert_eq!(live_h4_emitted, batch_completed_at_last_h1);
    let batch_signals_completed: Vec<_> = batch_signals
        .into_iter()
        .filter(|(t, _, _, _)| {
            batch_completed_at_last_h1
                .last()
                .is_some_and(|b| *t <= b.open_time_utc)
        })
        .collect();
    assert!(
        !live_signals.is_empty(),
        "expected at least one donchian_trend signal"
    );
    assert_eq!(live_signals, batch_signals_completed);
}
