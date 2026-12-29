//! Signal desk tickets, manual log/skip actions, trade journal, and attribution handlers.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use serde::Deserialize;

use crate::routes::{err_response, ok_response};
use crate::state::AppState;

/// Query params for `GET /api/v1/tickets`.
#[derive(Debug, Deserialize)]
pub struct TicketQuery {
    /// Optional account ID filter.
    pub account_id: Option<String>,
}

/// Query params for `GET /api/v1/trades`.
#[derive(Debug, Deserialize)]
pub struct TradeQuery {
    /// Optional account ID filter.
    pub account_id: Option<String>,
    /// Optional lookback window in days.
    pub days: Option<i64>,
}

/// Query params for `GET /api/v1/attribution`.
#[derive(Debug, Deserialize)]
pub struct AttributionQuery {
    /// Lookback window in days (default `30`).
    pub days: Option<i64>,
    /// Grouping key (`pair | session | strategy | dow`).
    pub group_by: Option<String>,
}

/// Body payload for `POST /api/v1/tickets/:id/skip`.
#[derive(Debug, Deserialize)]
pub struct SkipTicketRequest {
    /// Mandatory operator reason for skipping.
    pub reason: String,
}

/// `GET /api/v1/tickets`
pub async fn list_tickets(
    State(state): State<AppState>,
    Query(q): Query<TicketQuery>,
) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.list_tickets(q.account_id.as_deref()) {
        Ok(items) => ok_response(items),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// `POST /api/v1/tickets/:ticket_id/manual-log`
pub async fn manual_log_ticket(
    State(state): State<AppState>,
    Path(ticket_id): Path<String>,
) -> Response {
    let Ok(mut store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.update_ticket_status(&ticket_id, "approved_manual", None) {
        Ok(true) => {
            let _ = store.log_audit_now("system", "ticket_manual_logged", &ticket_id);
            drop(store);
            state.emit(
                "ticket",
                None,
                serde_json::json!({ "id": ticket_id, "status": "approved_manual" }),
            );
            ok_response(serde_json::json!({ "id": ticket_id, "status": "approved_manual" }))
        }
        Ok(false) => err_response(StatusCode::NOT_FOUND, "ticket not found"),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// `POST /api/v1/tickets/:ticket_id/skip`
pub async fn skip_ticket(
    State(state): State<AppState>,
    Path(ticket_id): Path<String>,
    Json(req): Json<SkipTicketRequest>,
) -> Response {
    let Ok(mut store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.update_ticket_status(&ticket_id, "skipped", Some(&req.reason)) {
        Ok(true) => {
            let _ = store.log_audit_now(
                "system",
                "ticket_skipped",
                &format!("{ticket_id}: {}", req.reason),
            );
            drop(store);
            state.emit(
                "ticket",
                None,
                serde_json::json!({ "id": ticket_id, "status": "skipped", "reason": req.reason }),
            );
            ok_response(
                serde_json::json!({ "id": ticket_id, "status": "skipped", "reason": req.reason }),
            )
        }
        Ok(false) => err_response(StatusCode::NOT_FOUND, "ticket not found"),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// `GET /api/v1/trades`
pub async fn list_trades(State(state): State<AppState>, Query(q): Query<TradeQuery>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.list_trades(q.account_id.as_deref(), q.days) {
        Ok(items) => ok_response(items),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// `GET /api/v1/attribution`
pub async fn get_attribution(
    State(state): State<AppState>,
    Query(q): Query<AttributionQuery>,
) -> Response {
    let days = q.days.unwrap_or(30);
    let group_by = q.group_by.as_deref().unwrap_or("pair");
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.compute_attribution(days, group_by) {
        Ok(rows) => ok_response(rows),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}
