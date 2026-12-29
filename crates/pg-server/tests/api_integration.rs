//! Integration tests for `pg-server` `axum` REST endpoints.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use pg_server::{build_router, AppState, SqliteStateStore};
use tower::ServiceExt;

fn test_state() -> (AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "protogen_axum_test_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&dir);
    let repo_config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let store = SqliteStateStore::open_in_memory().unwrap();
    let state = AppState::with_dirs(
        store,
        repo_config,
        dir.join("data"),
        dir.join("snapshots"),
    );
    state.seed_defaults();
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

    // 3. Export daily brief writes real JSON + MD using SSOT compliance state.
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ops/export-brief")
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
