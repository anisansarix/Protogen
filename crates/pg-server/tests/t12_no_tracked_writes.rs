//! Regression test for T12: `PUT /api/v1/news` writes runtime news state into
//! `data_dir` and never mutates the tracked `config/news/calendar.json` file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use pg_server::{build_router, AppState, SqliteStateStore};
use tower::ServiceExt;

#[tokio::test]
async fn put_news_never_modifies_tracked_config_calendar() {
    let dir = std::env::temp_dir().join(format!(
        "protogen_t12_news_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let config_dir = dir.join("config");
    let data_dir = dir.join("data");
    let snapshots_dir = dir.join("snapshots");
    std::fs::create_dir_all(config_dir.join("news")).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&snapshots_dir).unwrap();

    let tracked_path = config_dir.join("news").join("calendar.json");
    let sentinel = r#"{"sentinel":"do-not-overwrite"}"#;
    std::fs::write(&tracked_path, sentinel).unwrap();

    let store = SqliteStateStore::open_in_memory().unwrap();
    let state = AppState::with_dirs(store, config_dir, data_dir.clone(), snapshots_dir)
        .with_api_token("t12-secret");
    assert!(
        state.news_calendar_path().starts_with(&data_dir),
        "runtime news calendar must live in data_dir, got {:?}",
        state.news_calendar_path()
    );

    let app = build_router(state, false);
    let body = serde_json::json!({
        "source": "t12_test",
        "events": [],
        "allow_empty_week": true
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/news")
                .header("content-type", "application/json")
                .header("x-protogen-token", "t12-secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let after = std::fs::read_to_string(&tracked_path).unwrap();
    assert_eq!(
        after, sentinel,
        "tracked config/news/calendar.json was modified!"
    );
    let runtime_path = PathBuf::from(&data_dir).join("news_calendar.json");
    assert!(
        runtime_path.exists(),
        "expected runtime copy at {:?}",
        runtime_path
    );
    let _ = std::fs::remove_dir_all(&dir);
}
