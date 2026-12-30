//! Integration tests for `pg-server` `axum` REST endpoints.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use pg_server::{build_router, AppState, SqliteStateStore, StoredAccountRecord};
use tower::ServiceExt;

fn test_state() -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_axum_test_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&dir);
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_in_memory().unwrap();
    let state = AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"))
        .with_api_token("test-api-token-0123456789abcdef");
    state
        .seed_account(StoredAccountRecord {
            id: "fp_zero_25k_demo".to_owned(),
            name: "FundingPips Zero $25K".to_owned(),
            firm: "FundingPips".to_owned(),
            program_type: "instant".to_owned(),
            firm_profile_id: "fundingpips_zero_25k".to_owned(),
            execution_mode: "demo".to_owned(),
            mt5_login: 0,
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
async fn health_compliance_kill_switch_and_export_brief_work_end_to_end() {
    let (state, dir) = test_state();
    let app = build_router(state, false);

    // 1. Health reports sqlite and unavailable news initially (fail-closed).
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
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let health: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["data"]["news_status"], "unavailable");

    // 2. Engage kill switch -> compliance reflects EntryHalted + 0.00 risk multiplier.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts/fp_zero_25k_demo/kill-switch")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{"engaged":true,"reason":"integration test halt"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/accounts/fp_zero_25k_demo/compliance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let comp: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(comp["data"]["kill_switch_active"], true);
    assert_eq!(comp["data"]["can_open_new_entry"], false);
    assert_eq!(comp["data"]["drawdown_mode"], "intraday_trailing");
    assert_eq!(comp["data"]["daily_loss_kind"], "hard_breach");
    assert_eq!(comp["data"]["broker_kind"], "mt5");
    assert_eq!(comp["data"]["consistency_enabled"], true);

    // 3. Export daily brief writes real JSON + MD using SSOT compliance state.
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ops/export-brief")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(dir.join("snapshots/daily_brief.json").exists());
    assert!(dir.join("snapshots/daily_brief.md").exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn omitting_firm_profile_id_returns_400_without_defaulting() {
    let (state, dir) = test_state();
    let app = build_router(state, false);

    // POST /api/v1/quant/run missing firm_profile_id -> 400.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/quant/run")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{"strategy_id":"london_pullback","symbols":["EURUSD"]}"#,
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
    assert_eq!(err["ok"], false);
    assert!(err["error"].as_str().unwrap().contains("firm_profile_id"));

    // POST /api/v1/accounts missing firm_profile_id -> 400.
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{"id":"no_prof","name":"Bad","firm":"Lucid","execution_mode":"demo"}"#,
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
    assert_eq!(err["ok"], false);
    assert!(err["error"].as_str().unwrap().contains("firm_profile_id"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn lucid_futures_account_creation_exposes_lucid_compliance_dto_and_requires_brief_account_id()
{
    let (state, dir) = test_state();
    let app = build_router(state, false);

    // Create LucidFlex 50K Eval account explicitly (broker_kind/phase/tz derived from profile).
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/accounts")
                .header("content-type", "application/json")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::from(
                    r#"{
                        "id": "lucid_flex_eval_1",
                        "name": "LucidFlex 50K Eval",
                        "firm": "Lucid Trading",
                        "firm_profile_id": "lucid_flex_50k_eval",
                        "execution_mode": "demo"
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
    let created: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(created["data"]["program_type"], "futures_eval");
    assert_eq!(created["data"]["broker_kind"], "nt8");
    assert_eq!(created["data"]["reset_timezone"], "America/New_York");
    assert_eq!(created["data"]["initial_balance"], "50000.00");

    // Compliance DTO exposes all Lucid fields.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/accounts/lucid_flex_eval_1/compliance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let comp: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let data = &comp["data"];
    assert_eq!(data["drawdown_mode"], "eod_trailing");
    assert_eq!(data["daily_loss_kind"], "soft_pause");
    assert_eq!(data["active_daily_loss_limit_usd"], "1200.00");
    assert_eq!(data["soft_dll_tripped"], false);
    assert_eq!(data["eod_balance_hwm"], "50000.00");
    assert!(data["mll_locked_at_usd"].is_null());
    assert_eq!(data["scaling_cap_micros"], 20);
    assert_eq!(data["consistency_enabled"], true);
    assert_eq!(data["payout_count"], 0);
    assert_eq!(data["eval_passed"], false);
    assert_eq!(data["microscalp_halt_latched"], false);
    assert_eq!(data["broker_kind"], "nt8");
    assert!(data.get("in_entry_halt_window").is_some());
    assert!(data.get("in_force_flat_window").is_some());
    assert!(data.get("seconds_until_flat_cutoff").is_some());
    assert!(data.get("lifetime_best_day_share_pct").is_some());
    assert!(data.get("payout_buffer_met").is_some());
    assert!(data.get("withdrawable_payout_usd").is_some());
    assert!(data.get("microscalp_profit_share_pct").is_some());
    assert!(data.get("days_until_inactivity_deletion").is_some());

    // With 2 accounts, export-brief without account_id returns 400.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ops/export-brief")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Explicit ?account_id=lucid_flex_eval_1 succeeds.
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ops/export-brief?account_id=lucid_flex_eval_1")
                .header("x-protogen-token", "test-api-token-0123456789abcdef")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_db_seed_defaults_does_not_create_fundingpips_account() {
    let dir = std::env::temp_dir().join(format!(
        "protogen_no_seed_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&dir);
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_in_memory().unwrap();
    let state = AppState::with_dirs(store, repo_config, dir.join("data"), dir.join("snapshots"))
        .with_api_token("test-api-token-0123456789abcdef");
    state.seed_defaults();
    let accounts = state.store.lock().unwrap().list_accounts().unwrap();
    assert!(accounts.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
