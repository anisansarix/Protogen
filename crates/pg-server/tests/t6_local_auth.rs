//! Regression tests for T6: per-install secret authentication on mutating REST routes
//! and both broker handshakes, plus explicit MT5 account login/server allowlist.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use pg_mt5_bridge::{
    decode_frame as mt5_decode_frame, encode_frame as mt5_encode_frame, verify_handshake_binding,
    BridgeClient, BridgeCommand, BridgeRequest, BridgeResponse, HandshakeAck, HandshakePolicy,
    SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_nt8_bridge::{
    decode_frame as nt8_decode_frame, encode_frame as nt8_encode_frame, Nt8BridgeClient,
    Nt8Command, Nt8HandshakeAck, Nt8HandshakePolicy, Nt8Request, Nt8Response,
    SCHEMA_VERSION as NT8_SCHEMA_VERSION,
};
use pg_server::{
    build_router, check_mt5_allowlist, load_or_create_secret, parse_mt5_allowlist, run_mt5_session,
    AppState, BridgeRunnerConfig, SqliteStateStore, StoredAccountRecord,
};
use rust_decimal_macros::dec;
use tower::ServiceExt;

const TEST_TOKEN: &str = "t6-valid-secret-token-0123456789abcdef";

fn test_state(with_token: bool) -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t6_test_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&dir);
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_in_memory().unwrap();
    let mut state =
        AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"));
    if with_token {
        state = state.with_api_token(TEST_TOKEN);
    }
    state
        .seed_account(StoredAccountRecord {
            id: "fp_demo".to_owned(),
            name: "FP Demo".to_owned(),
            firm: "FundingPips".to_owned(),
            program_type: "instant".to_owned(),
            firm_profile_id: "fundingpips_zero_25k".to_owned(),
            execution_mode: "demo".to_owned(),
            mt5_login: 12345,
            mt5_server: "FundingPips-Demo".to_owned(),
            reset_timezone: "Etc/GMT-3".to_owned(),
            initial_balance: "25000.00".to_owned(),
            broker_kind: "mt5".to_owned(),
            account_phase: "instant".to_owned(),
        })
        .unwrap();
    (state, dir)
}

#[tokio::test]
async fn unauthenticated_rest_mutations_are_rejected_with_401() {
    // 1. Even when no token is configured on AppState, mutations fail closed (401).
    let (state_no_tok, dir1) = test_state(false);
    let app_no_tok = build_router(state_no_tok, false);
    let res = app_no_tok
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts/fp_demo/kill-switch")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"engaged":false,"reason":"spoofed"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(&dir1);

    // 2. When token is configured: missing/wrong token -> 401; GET works; valid token -> 200.
    let (state, dir2) = test_state(true);
    let app = build_router(state, false);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    for (method, uri, body) in [
        (
            "POST",
            "/api/v1/accounts/fp_demo/kill-switch",
            r#"{"engaged":false,"reason":"spoofed"}"#,
        ),
        (
            "PUT",
            "/api/v1/news",
            r#"{"events":[],"allow_empty_week":true}"#,
        ),
        ("POST", "/api/v1/ops/export-brief", ""),
    ] {
        let missing = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED, "{method} {uri}");

        let wrong = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .header("x-protogen-token", "wrong-token")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED, "{method} {uri}");
    }

    let ok_req = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts/fp_demo/kill-switch")
                .header("content-type", "application/json")
                .header("x-protogen-token", TEST_TOKEN)
                .body(Body::from(r#"{"engaged":true,"reason":"authorized"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_req.status(), StatusCode::OK);

    let ok_bearer = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ops/export-brief")
                .header("authorization", format!("Bearer {TEST_TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_bearer.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn mt5_handshake_rejects_bad_token_and_enforces_explicit_allowlist() {
    let policy = HandshakePolicy {
        expected_login: 12345,
        expected_server: "FundingPips-Demo".to_owned(),
        require_demo: true,
        auth_token: Some(TEST_TOKEN.to_owned()),
    };
    let bad_ack = HandshakeAck {
        account_login: 12345,
        account_server: "FundingPips-Demo".to_owned(),
        is_demo: true,
        currency: "USD".to_owned(),
        balance: dec!(25000.00),
        equity: dec!(25000.00),
        server_time_raw: "2026-06-15T12:00:00".to_owned(),
        auth_token: "spoofed".to_owned(),
    };
    assert!(verify_handshake_binding(&policy, &bad_ack).is_err());

    let missing_ack = HandshakeAck {
        auth_token: String::new(),
        ..bad_ack.clone()
    };
    assert!(verify_handshake_binding(&policy, &missing_ack).is_err());

    let good_ack = HandshakeAck {
        auth_token: TEST_TOKEN.to_owned(),
        ..bad_ack
    };
    assert!(verify_handshake_binding(&policy, &good_ack).is_ok());

    // Explicit allowlist check: empty / wrong login / wrong server rejected.
    let list = parse_mt5_allowlist("12345@FundingPips-Demo, 67890@Other-Demo").unwrap();
    assert!(check_mt5_allowlist(&[], 12345, "FundingPips-Demo").is_err());
    assert!(check_mt5_allowlist(&list, 99999, "FundingPips-Demo").is_err());
    assert!(check_mt5_allowlist(&list, 12345, "Wrong-Server").is_err());
    assert!(check_mt5_allowlist(&list, 12345, "FundingPips-Demo").is_ok());

    // run_mt5_session also refuses wildcard login=0 or empty server before connecting.
    let (state, dir) = test_state(true);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) > 0 {
            let req: BridgeRequest = mt5_decode_frame(line.as_bytes()).unwrap();
            assert!(matches!(req.cmd, BridgeCommand::Handshake { .. }));
            let resp = BridgeResponse {
                kind: "response".to_owned(),
                schema_version: MT5_SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(serde_json::json!({
                    "account_login": 12345,
                    "account_server": "FundingPips-Demo",
                    "is_demo": true,
                    "currency": "USD",
                    "balance": "25000.00",
                    "equity": "25000.00",
                    "server_time_raw": "2026-06-15T12:00:00",
                    "auth_token": ""
                })),
                error: None,
            };
            let _ = stream.write_all(&mt5_encode_frame(&resp).unwrap());
        }
    });
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut client = BridgeClient::from_stream(s, Duration::from_secs(2)).unwrap();
    let res = run_mt5_session(
        &state,
        &BridgeRunnerConfig {
            port,
            account_id: "fp_demo".to_owned(),
            expected_login: 12345,
            expected_server: "FundingPips-Demo".to_owned(),
            server_tz: "Europe/Athens".to_owned(),
            symbols: vec!["EURUSD".to_owned()],
            strategy_id: "donchian_trend".to_owned(),
            timeframe: "H4".to_owned(),
            auth_token: Some(TEST_TOKEN.to_owned()),
        },
        &mut client,
        None,
        Duration::from_millis(50),
    );
    assert!(
        res.is_err(),
        "MT5 session must reject peer with missing/invalid bridge auth_token"
    );
    drop(client);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nt8_handshake_rejects_bad_token_and_secret_persists_across_loads() {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t6_secret_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let secret_path = dir.join(".protogen_bridge_token");
    let created = load_or_create_secret("PROTOGEN_TEST_UNSET_T6_VAR", &secret_path).unwrap();
    assert!(created.len() >= 32);
    let reloaded = load_or_create_secret("PROTOGEN_TEST_UNSET_T6_VAR", &secret_path).unwrap();
    assert_eq!(created, reloaded);
    let _ = std::fs::remove_dir_all(&dir);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) > 0 {
            let req: Nt8Request = nt8_decode_frame(line.as_bytes()).unwrap();
            assert!(matches!(req.cmd, Nt8Command::Handshake { .. }));
            let ack = Nt8HandshakeAck {
                account_name: "Sim101".to_owned(),
                is_sim: true,
                connection_name: "Simulator".to_owned(),
                currency: "USD".to_owned(),
                balance: dec!(50000.00),
                equity: dec!(50000.00),
                protocol_version: NT8_SCHEMA_VERSION,
                timestamp_utc: Utc::now(),
                auth_token: "wrong-nt8-token".to_owned(),
            };
            let resp = Nt8Response {
                kind: "response".to_owned(),
                schema_version: NT8_SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(serde_json::to_value(ack).unwrap()),
                error: None,
            };
            let _ = stream.write_all(&nt8_encode_frame(&resp).unwrap());
        }
    });

    let mut client = Nt8BridgeClient::connect("127.0.0.1", port, Duration::from_secs(2)).unwrap();
    let policy = Nt8HandshakePolicy::sim_only("Sim101").with_auth_token(TEST_TOKEN);
    let res = client.handshake(&policy);
    assert!(
        res.is_err(),
        "NT8 handshake must reject peer with invalid bridge auth_token"
    );
    let _ = handle.join();
}
