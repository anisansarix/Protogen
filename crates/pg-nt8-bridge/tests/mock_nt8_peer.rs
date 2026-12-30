//! Integration tests exercising `Nt8BridgeClient` against an in-process mock
//! NinjaTrader 8 loopback TCP peer covering safety interlocks, framing, events,
//! reconciliation, and disconnect fail-closed semantics.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use pg_core::{CorrelationGroup, Direction};
use pg_nt8_bridge::{
    decode_frame, encode_frame, BracketEntryRequest, HandshakePolicy, ModifySlRequest, Nt8Bar,
    Nt8BridgeClient, Nt8BridgeError, Nt8Command, Nt8Event, Nt8EventEnvelope, Nt8ExecutionFill,
    Nt8HandshakeAck, Nt8Position, Nt8ReconciliationSnapshot, Nt8Request, Nt8Response,
    Nt8SymbolSpec, SCHEMA_VERSION,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn utc(h: u32, m: u32, s: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, h, m, s).unwrap()
}

fn spawn_mock_peer<F>(handler: F) -> (u16, thread::JoinHandle<()>)
where
    F: FnOnce(BufReader<TcpStream>, TcpStream) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        handler(reader, stream);
    });
    (port, handle)
}

fn read_req(reader: &mut BufReader<TcpStream>) -> Nt8Request {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    decode_frame(line.as_bytes()).unwrap()
}

fn send_ok(stream: &mut TcpStream, req_id: String, data: serde_json::Value) {
    let resp = Nt8Response {
        kind: "response".to_owned(),
        schema_version: SCHEMA_VERSION,
        request_id: req_id,
        ok: true,
        data: Some(data),
        error: None,
    };
    stream.write_all(&encode_frame(&resp).unwrap()).unwrap();
    stream.flush().unwrap();
}

fn send_event(stream: &mut TcpStream, event: Nt8Event) {
    let env = Nt8EventEnvelope {
        kind: "event".to_owned(),
        schema_version: SCHEMA_VERSION,
        event,
    };
    stream.write_all(&encode_frame(&env).unwrap()).unwrap();
    stream.flush().unwrap();
}

fn sample_entry() -> BracketEntryRequest {
    BracketEntryRequest {
        idempotency_key: "idem-nt8-1".to_owned(),
        symbol: "MESM26".to_owned(),
        direction: Direction::Long,
        quantity: 2,
        reference_price: dec!(5850.00),
        stop_loss: dec!(5840.00),
        take_profit: Some(dec!(5870.00)),
        min_stop_ticks: 4,
        tick_size: dec!(0.25),
        signal_tag: "ny_orb_trend".to_owned(),
        oco_group: "oco-nt8-1".to_owned(),
    }
}

#[test]
fn rejects_non_loopback_connect() {
    let err = Nt8BridgeClient::connect("0.0.0.0", 5559, Duration::from_secs(1));
    assert!(matches!(err, Err(Nt8BridgeError::NonLoopbackHost { .. })));

    let err2 = Nt8BridgeClient::connect("localhost", 5559, Duration::from_secs(1));
    assert!(matches!(err2, Err(Nt8BridgeError::NonLoopbackHost { .. })));
}

#[test]
fn handshake_enforces_sim_interlock_and_account_binding() {
    let (port, peer) = spawn_mock_peer(|mut reader, mut writer| {
        let req = read_req(&mut reader);
        assert!(matches!(
            req.cmd,
            Nt8Command::Handshake {
                require_sim: true,
                ..
            }
        ));
        let ack = Nt8HandshakeAck {
            account_name: "Sim101".to_owned(),
            is_sim: false, // live/funded account!
            connection_name: "Tradovate".to_owned(),
            currency: "USD".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(50000.00),
            protocol_version: SCHEMA_VERSION,
            timestamp_utc: utc(14, 0, 0),
            auth_token: String::new(),
        };
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(ack).unwrap(),
        );
    });

    let mut client = Nt8BridgeClient::connect("127.0.0.1", port, Duration::from_secs(2)).unwrap();
    let policy = HandshakePolicy::sim_only("Sim101");
    let res = client.handshake(&policy);
    assert!(matches!(res, Err(Nt8BridgeError::HandshakeRejected { .. })));
    assert!(!client.is_reconciled());
    peer.join().unwrap();
}

#[test]
fn full_happy_path_handshake_reconcile_spec_bars_entry_modify_close_and_events() {
    let (port, peer) = spawn_mock_peer(|mut reader, mut writer| {
        // 1. Handshake
        let req = read_req(&mut reader);
        let ack = Nt8HandshakeAck {
            account_name: "Sim101".to_owned(),
            is_sim: true,
            connection_name: "Simulator".to_owned(),
            currency: "USD".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(50000.00),
            protocol_version: SCHEMA_VERSION,
            timestamp_utc: utc(14, 0, 0),
            auth_token: String::new(),
        };
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(ack).unwrap(),
        );

        // 2. Reconcile (clean) with interleaved heartbeat, tick, bar_closed, execution_fill
        let req = read_req(&mut reader);
        send_event(
            &mut writer,
            Nt8Event::Heartbeat {
                account_name: "Sim101".to_owned(),
                balance: dec!(50000.00),
                equity: dec!(50000.00),
                positions_count: 0,
                timestamp_utc: utc(14, 0, 1),
            },
        );
        send_event(
            &mut writer,
            Nt8Event::Tick {
                symbol: "MESM26".to_owned(),
                bid: dec!(5850.00),
                ask: dec!(5850.25),
                last: dec!(5850.25),
                spread_ticks: 1,
                timestamp_utc: utc(14, 0, 2),
            },
        );
        send_event(
            &mut writer,
            Nt8Event::BarClosed(Nt8Bar {
                symbol: "MESM26".to_owned(),
                timeframe: "M5".to_owned(),
                timestamp_utc: utc(14, 5, 0),
                open: dec!(5848.00),
                high: dec!(5852.00),
                low: dec!(5847.50),
                close: dec!(5850.25),
                volume: 1420,
            }),
        );
        send_event(
            &mut writer,
            Nt8Event::ExecutionFill(Nt8ExecutionFill {
                fill_id: "fill-1".to_owned(),
                position_id: "pos-1".to_owned(),
                symbol: "MESM26".to_owned(),
                signal_tag: "ny_orb_trend".to_owned(),
                direction: Direction::Long,
                quantity: 1,
                price: dec!(5855.00),
                opened_at_utc: Some(utc(13, 50, 0)),
                closed_at_utc: utc(14, 0, 0),
                hold_duration_secs: 600,
                gross_pnl_usd: dec!(50.00),
                commission_usd: dec!(-0.50),
                fees_usd: dec!(-0.74),
            }),
        );
        let snap = Nt8ReconciliationSnapshot {
            account_name: "Sim101".to_owned(),
            balance: dec!(50048.76),
            equity: dec!(50048.76),
            positions: Vec::new(),
            fills: Vec::new(),
            timestamp_utc: utc(14, 5, 1),
        };
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(snap).unwrap(),
        );

        // 3. Get symbol spec
        let req = read_req(&mut reader);
        let spec = Nt8SymbolSpec {
            symbol: "MESM26".to_owned(),
            root_symbol: "MES".to_owned(),
            exchange: "CME".to_owned(),
            tick_size: dec!(0.25),
            tick_value_usd: dec!(1.25),
            point_value_usd: dec!(5.00),
            micro_equivalent_weight: 1,
            bid: dec!(5850.00),
            ask: dec!(5850.25),
        };
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(spec).unwrap(),
        );

        // 4. Fetch bars
        let req = read_req(&mut reader);
        let bars = vec![Nt8Bar {
            symbol: "MESM26".to_owned(),
            timeframe: "M5".to_owned(),
            timestamp_utc: utc(14, 5, 0),
            open: dec!(5848.00),
            high: dec!(5852.00),
            low: dec!(5847.50),
            close: dec!(5850.25),
            volume: 1420,
        }];
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(bars).unwrap(),
        );

        // 5. Submit entry bracket
        let req = read_req(&mut reader);
        assert!(matches!(
            req.cmd,
            Nt8Command::SubmitEntryBracket { quantity: 2, .. }
        ));
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::json!({ "order_id": "ord-101" }),
        );

        // 6. Modify SL (favorable ratchet)
        let req = read_req(&mut reader);
        assert!(matches!(req.cmd, Nt8Command::ModifySl { .. }));
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::json!({ "updated": true }),
        );

        // 7. Close position
        let req = read_req(&mut reader);
        assert!(matches!(req.cmd, Nt8Command::ClosePosition { .. }));
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::json!({ "closed": true }),
        );
    });

    let mut client = Nt8BridgeClient::connect("127.0.0.1", port, Duration::from_secs(2)).unwrap();
    let ack = client
        .handshake(&HandshakePolicy::sim_only("Sim101"))
        .unwrap();
    assert!(ack.is_sim);
    assert!(!client.is_reconciled()); // Must reconcile before entries!

    let report = client.reconcile_state(7).unwrap();
    assert!(report.safe_to_resume_entries);
    assert!(client.is_reconciled());

    let events = client.drain_events();
    assert_eq!(events.len(), 4);
    assert!(matches!(events[0], Nt8Event::Heartbeat { .. }));
    assert!(matches!(events[1], Nt8Event::Tick { .. }));
    assert!(matches!(events[2], Nt8Event::BarClosed(_)));
    assert!(matches!(events[3], Nt8Event::ExecutionFill(_)));
    if let Nt8Event::ExecutionFill(fill) = &events[3] {
        assert_eq!(fill.hold_duration_secs, 600);
        assert_eq!(fill.gross_pnl_usd, dec!(50.00));
        assert_eq!(fill.commission_usd, dec!(-0.50));
        assert_eq!(fill.fees_usd, dec!(-0.74));
        assert_eq!(fill.net_pnl_usd(), dec!(48.76));
    }

    let spec = client.get_symbol_spec("MESM26").unwrap();
    assert_eq!(spec.tick_value_usd, dec!(1.25));

    let bars = client.fetch_bars("MESM26", "M5", 10).unwrap();
    assert_eq!(bars.len(), 1);

    let entry_resp = client.submit_entry_bracket(&sample_entry()).unwrap();
    assert!(entry_resp.ok);

    // Widening SL must be rejected locally BEFORE touching the wire.
    let bad_mod = ModifySlRequest {
        position_id: "pos-101".to_owned(),
        symbol: "MESM26".to_owned(),
        signal_tag: "ny_orb_trend".to_owned(),
        direction: Direction::Long,
        current_stop_loss: dec!(5840.00),
        new_stop_loss: dec!(5835.00),
    };
    assert!(matches!(
        client.modify_sl(&bad_mod),
        Err(Nt8BridgeError::OrderRejected { .. })
    ));

    // Tightening SL succeeds.
    let good_mod = ModifySlRequest {
        new_stop_loss: dec!(5845.00),
        ..bad_mod
    };
    assert!(client.modify_sl(&good_mod).unwrap().ok);

    assert!(
        client
            .close_position("pos-101", "MESM26", "ny_orb_trend", false)
            .unwrap()
            .ok
    );

    peer.join().unwrap();
}

#[test]
fn unprotected_manual_position_halts_entries_but_allows_flatten_all() {
    let (port, peer) = spawn_mock_peer(|mut reader, mut writer| {
        let req = read_req(&mut reader);
        let snap = Nt8ReconciliationSnapshot {
            account_name: "Sim101".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(49975.00),
            positions: vec![Nt8Position {
                position_id: "manual-77".to_owned(),
                symbol: "MESM26".to_owned(),
                direction: Direction::Long,
                quantity: 1,
                open_price: dec!(5850.00),
                stop_loss: Decimal::ZERO, // unprotected manual trade!
                take_profit: None,
                opened_at_utc: utc(14, 0, 0),
                signal_tag: String::new(),
                correlation_group: Some(CorrelationGroup::UsEquityIndex),
                micro_equivalent_count: 1,
                manual: true,
                unrealized_pnl_usd: dec!(-25.00),
            }],
            fills: Vec::new(),
            timestamp_utc: utc(14, 1, 0),
        };
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(snap).unwrap(),
        );

        let req = read_req(&mut reader);
        assert!(matches!(req.cmd, Nt8Command::FlattenAll { .. }));
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::json!({ "flattened": true }),
        );
    });

    let mut client = Nt8BridgeClient::connect("127.0.0.1", port, Duration::from_secs(2)).unwrap();
    let report = client.reconcile_state(7).unwrap();
    assert!(!report.safe_to_resume_entries);
    assert_eq!(report.unprotected_ids, vec!["manual-77".to_owned()]);
    assert!(!client.is_reconciled());

    // Missing SL entry is rejected by validation guard.
    let mut no_sl = sample_entry();
    no_sl.stop_loss = Decimal::ZERO;
    assert!(matches!(
        client.submit_entry_bracket(&no_sl),
        Err(Nt8BridgeError::OrderRejected { .. })
    ));

    // Even a valid entry is blocked because bridge is not safely reconciled.
    assert!(matches!(
        client.submit_entry_bracket(&sample_entry()),
        Err(Nt8BridgeError::NotReconciled { .. })
    ));

    // Emergency flatten is ALWAYS permitted.
    assert!(
        client
            .flatten_all("unprotected_manual_position")
            .unwrap()
            .ok
    );
    peer.join().unwrap();
}

#[test]
fn disconnect_resets_reconciled_state_fail_closed() {
    let (port, peer) = spawn_mock_peer(|mut reader, mut writer| {
        let req = read_req(&mut reader);
        let snap = Nt8ReconciliationSnapshot {
            account_name: "Sim101".to_owned(),
            balance: dec!(50000.00),
            equity: dec!(50000.00),
            positions: Vec::new(),
            fills: Vec::new(),
            timestamp_utc: utc(14, 0, 0),
        };
        send_ok(
            &mut writer,
            req.request_id,
            serde_json::to_value(snap).unwrap(),
        );
        drop(writer);
        drop(reader);
    });

    let mut client = Nt8BridgeClient::connect("127.0.0.1", port, Duration::from_secs(2)).unwrap();
    assert!(client.reconcile_state(1).unwrap().safe_to_resume_entries);
    assert!(client.is_reconciled());

    let err = client.flatten_all("test_after_drop");
    assert!(matches!(err, Err(Nt8BridgeError::Connection { .. })));
    assert!(!client.is_reconciled());
    peer.join().unwrap();
}
