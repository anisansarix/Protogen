//! Production `axum` router wiring all REST endpoints, WebSocket push, strict
//! loopback CORS, and optional static serving of `ui/dist`.

pub mod accounts;
pub mod desk;
pub mod ops;
pub mod quant;

use axum::extract::Request;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Serialize;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeDir;

use crate::api::ApiEnvelope;
use crate::state::AppState;

/// Loopback browser origins permitted for CORS and WebSocket upgrades.
pub const ALLOWED_ORIGINS: &[&str] = &[
    "http://127.0.0.1:5173",
    "http://localhost:5173",
    "http://127.0.0.1:4173",
    "http://localhost:4173",
    "http://127.0.0.1:8787",
    "http://localhost:8787",
];

fn is_loopback_host_header(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return false;
    }
    let bare = if let Some(rest) = trimmed.strip_prefix('[') {
        match rest.split_once(']') {
            Some((ipv6, port_part))
                if port_part.is_empty()
                    || port_part
                        .strip_prefix(':')
                        .is_some_and(|p| p.parse::<u16>().is_ok()) =>
            {
                ipv6
            }
            _ => return false,
        }
    } else if let Some((h, p)) = trimmed.rsplit_once(':') {
        if p.parse::<u16>().is_err() {
            return false;
        }
        h
    } else {
        trimmed
    };
    matches!(bare, "127.0.0.1" | "localhost" | "::1")
}

async fn reject_non_loopback_host(req: Request, next: Next) -> Response {
    if let Some(host_val) = req.headers().get(header::HOST) {
        let Ok(host_str) = host_val.to_str() else {
            return err_response(StatusCode::FORBIDDEN, "invalid Host header");
        };
        if !is_loopback_host_header(host_str) {
            return err_response(
                StatusCode::FORBIDDEN,
                "forbidden: non-loopback Host header (DNS rebinding guard)",
            );
        }
    }
    next.run(req).await
}

/// Builds the complete `pg-server` HTTP + WebSocket router.
pub fn build_router(state: AppState, serve_ui: bool) -> Router {
    let allowed_origins: Vec<HeaderValue> = ALLOWED_ORIGINS
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    let cors = CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::PUT,
            Method::OPTIONS,
        ])
        .allow_headers(Any);

    let api = Router::new()
        .route("/api/v1/health", get(ops::health))
        .route("/api/v1/routes", get(ops::routes_manifest))
        .route(
            "/api/v1/accounts",
            get(accounts::list_accounts).post(accounts::create_account),
        )
        .route(
            "/api/v1/accounts/:account_id",
            axum::routing::patch(accounts::patch_account),
        )
        .route(
            "/api/v1/accounts/:account_id/compliance",
            get(accounts::get_compliance),
        )
        .route(
            "/api/v1/accounts/:account_id/exposure",
            get(accounts::get_exposure),
        )
        .route(
            "/api/v1/accounts/:account_id/kill-switch",
            post(accounts::set_kill_switch),
        )
        .route("/api/v1/tickets", get(desk::list_tickets))
        .route(
            "/api/v1/tickets/:ticket_id/manual-log",
            post(desk::manual_log_ticket),
        )
        .route("/api/v1/tickets/:ticket_id/skip", post(desk::skip_ticket))
        .route("/api/v1/trades", get(desk::list_trades))
        .route("/api/v1/attribution", get(desk::get_attribution))
        .route("/api/v1/news", get(ops::get_news).put(ops::put_news))
        .route("/api/v1/quant/strategies", get(quant::list_strategies))
        .route("/api/v1/quant/runs", get(quant::list_runs))
        .route("/api/v1/quant/run", post(quant::run_evaluation))
        .route("/api/v1/ops/bridge", get(ops::get_bridge_status))
        .route("/api/v1/ops/audit", get(ops::get_audit_log))
        .route("/api/v1/ops/export-brief", post(ops::export_brief))
        .route("/api/v1/ws/events", get(ops::ws_events))
        .with_state(state)
        .layer(middleware::from_fn(reject_non_loopback_host))
        .layer(cors);

    if serve_ui {
        api.fallback_service(ServeDir::new(AppState::ui_dist_dir()))
    } else {
        api
    }
}

/// Returns a standard `200 OK` [`ApiEnvelope`] JSON response.
pub fn ok_response<T: Serialize>(data: T) -> Response {
    (
        StatusCode::OK,
        Json(ApiEnvelope {
            ok: true,
            timestamp_utc: Utc::now(),
            data,
        }),
    )
        .into_response()
}

/// Returns a typed error JSON response with the requested HTTP status code.
pub fn err_response(status: StatusCode, msg: impl Into<String>) -> Response {
    let message = msg.into();
    (
        status,
        Json(serde_json::json!({
            "ok": false,
            "error": message,
        })),
    )
        .into_response()
}
