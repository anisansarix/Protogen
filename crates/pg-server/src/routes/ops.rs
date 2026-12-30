//! Ops, health, news calendar editor, bridge status, audit log, daily brief export,
//! and WebSocket live event stream handlers.

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use pg_compliance::{
    save_news_calendar, NewsCalendarStatus, NewsEvent, DEFAULT_MAX_NEWS_AGE_HOURS,
};
use pg_mcp::{write_daily_brief_files, DailyBrief};
use serde::Deserialize;

use crate::api::{HealthDto, API_ROUTES};
use crate::routes::accounts::load_summary;
use crate::routes::{err_response, ok_response};
use crate::state::AppState;

/// Body payload for `PUT /api/v1/news`.
#[derive(Debug, Deserialize)]
pub struct UpdateNewsRequest {
    /// Source descriptor (e.g., `"operator_manual"`).
    #[serde(default = "default_source")]
    pub source: String,
    /// Full list of upcoming economic events.
    pub events: Vec<NewsEvent>,
    /// Explicit confirmation required when saving an empty calendar (prevents accidental blackout disarm).
    #[serde(default)]
    pub allow_empty_week: bool,
}

fn default_source() -> String {
    "operator_manual".to_owned()
}

/// Query params for `GET /api/v1/ops/audit`.
#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    /// Optional account ID filter.
    pub account_id: Option<String>,
    /// Max events to return (default `100`).
    pub limit: Option<usize>,
}

/// `GET /api/v1/health`
pub async fn health(State(state): State<AppState>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    let mode = store
        .journal_mode()
        .unwrap_or_else(|_| "unknown".to_owned());
    let now = Utc::now();
    let news_status = match store.load_news_status(now, DEFAULT_MAX_NEWS_AGE_HOURS) {
        NewsCalendarStatus::Fresh { .. } => "fresh",
        NewsCalendarStatus::Stale { .. } => "stale",
        NewsCalendarStatus::Unavailable => "unavailable",
    };
    let bridge_status = store
        .list_accounts()
        .ok()
        .and_then(|accs| {
            accs.iter()
                .find_map(|a| store.load_bridge_snapshot(&a.id).ok().flatten())
        })
        .map(|s| {
            if s.connected {
                "connected"
            } else {
                "disconnected"
            }
        })
        .unwrap_or("disconnected");

    ok_response(HealthDto {
        service: "pg-server".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        db_mode: format!("sqlite_{mode}"),
        bridge_status: bridge_status.to_owned(),
        news_status: news_status.to_owned(),
    })
}

/// `GET /api/v1/routes`
pub async fn routes_manifest() -> Response {
    ok_response(API_ROUTES)
}

/// `GET /api/v1/news`
pub async fn get_news(State(state): State<AppState>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    let status = store.load_news_status(Utc::now(), DEFAULT_MAX_NEWS_AGE_HOURS);
    ok_response(status)
}

/// `PUT /api/v1/news`
pub async fn put_news(
    State(state): State<AppState>,
    Json(req): Json<UpdateNewsRequest>,
) -> Response {
    if req.events.is_empty() && !req.allow_empty_week {
        return err_response(
            StatusCode::BAD_REQUEST,
            "refusing empty news calendar without allow_empty_week=true (fail-closed guard)",
        );
    }
    let mut seen_ids = std::collections::BTreeSet::new();
    for ev in &req.events {
        if !seen_ids.insert(&ev.id) {
            return err_response(
                StatusCode::BAD_REQUEST,
                format!("duplicate news event id '{}'", ev.id),
            );
        }
    }
    let now = Utc::now();
    // Write SQLite transaction FIRST so constraint failures never leave news_calendar.json diverged.
    {
        let Ok(mut store) = state.store.lock() else {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
        };
        if let Err(err) = store.save_news_events(&req.events, now, &req.source) {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, err);
        }
        let _ = store.log_system_audit_now(
            "news_calendar_updated",
            &format!("{} events saved from {}", req.events.len(), req.source),
        );
    }
    let cal_path = state.news_calendar_path();
    if let Err(err) = save_news_calendar(&cal_path, &req.events, now, &req.source) {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }

    state.emit(
        "news",
        None,
        serde_json::json!({ "event_count": req.events.len(), "source": req.source }),
    );
    ok_response(serde_json::json!({
        "status": "fresh",
        "event_count": req.events.len(),
        "updated_at_utc": now.to_rfc3339()
    }))
}

/// `GET /api/v1/ops/bridge`
pub async fn get_bridge_status(State(state): State<AppState>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    let accounts = store.list_accounts().unwrap_or_default();
    let mut snapshots = Vec::new();
    for acc in accounts {
        if let Ok(Some(snap)) = store.load_bridge_snapshot(&acc.id) {
            snapshots.push(snap);
        }
    }
    ok_response(snapshots)
}

/// `GET /api/v1/ops/audit`
pub async fn get_audit_log(State(state): State<AppState>, Query(q): Query<AuditQuery>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.list_audit_events(q.account_id.as_deref(), q.limit.unwrap_or(100).min(500)) {
        Ok(rows) => ok_response(rows),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// Query params for `POST /api/v1/ops/export-brief`.
#[derive(Debug, Default, Deserialize)]
pub struct ExportBriefQuery {
    /// Target account ID (required when multiple accounts are configured).
    pub account_id: Option<String>,
}

/// `POST /api/v1/ops/export-brief`
pub async fn export_brief(
    State(state): State<AppState>,
    q: Option<Query<ExportBriefQuery>>,
) -> Response {
    let requested_id = q
        .and_then(|Query(params)| params.account_id)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let target_id = {
        let Ok(store) = state.store.lock() else {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
        };
        let accounts = match store.list_accounts() {
            Ok(a) => a,
            Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
        };
        match requested_id {
            Some(id) => id,
            None => match accounts.as_slice() {
                [] => return err_response(StatusCode::NOT_FOUND, "no account configured"),
                [only] => only.id.clone(),
                _ => {
                    return err_response(
                        StatusCode::BAD_REQUEST,
                        "account_id is required when multiple accounts exist",
                    );
                }
            },
        }
    };

    let summary = match load_summary(&state, &target_id) {
        Ok(s) => s,
        Err((status, msg)) => return err_response(status, msg),
    };

    let now = Utc::now();
    let brief = DailyBrief {
        generated_at_utc: now,
        account_id: summary.account_id.clone(),
        account_name: summary.account_name.clone(),
        reset_timezone: summary.reset_timezone.clone(),
        sod_equity_usd: summary.sod_equity,
        equity_usd: summary.current_equity,
        high_water_mark_usd: summary.high_water_mark,
        trailing_floor_usd: summary.trailing_floor_usd,
        trailing_locked: summary.trailing_locked,
        daily_loss_room_usd: summary.daily_loss_room_usd,
        overall_dd_room_usd: summary.overall_dd_room_usd,
        best_day_share_pct: summary.best_day_share_pct,
        daily_profit_locked: summary.daily_profit_locked,
        qualifying_days: summary.qualifying_days,
        required_qualifying_days: summary.required_qualifying_days,
        eod_balance_hwm_usd: summary.eod_balance_hwm,
        mll_locked_at_usd: summary.mll_locked_at_usd,
        active_daily_loss_limit_usd: summary.active_daily_loss_limit_usd,
        soft_dll_tripped: summary.soft_dll_tripped,
        in_entry_halt_window: summary.in_entry_halt_window,
        in_force_flat_window: summary.in_force_flat_window,
        seconds_until_flat_cutoff: summary.seconds_until_flat_cutoff,
        consistency_enabled: summary.consistency_enabled,
        lifetime_best_day_share_pct: summary.lifetime_best_day_share_pct,
        payout_buffer_met: summary.payout_buffer_met,
        withdrawable_payout_usd: summary.withdrawable_payout_usd,
        payout_count: summary.payout_count,
        eval_passed: summary.eval_passed,
        microscalp_profit_share_pct: summary.microscalp_profit_share_pct,
        microscalp_halt_latched: summary.microscalp_halt_latched,
        days_until_inactivity_deletion: summary.days_until_inactivity_deletion,
        scaling_cap_micros: summary.scaling_cap_micros,
        net_exposure: summary.net_exposure,
        correlation_exposure: summary.correlation_exposure,
        upcoming_news: Vec::new(),
        alerts: summary.block_reasons,
    };

    if let Err(err) = write_daily_brief_files(&state.snapshots_dir, &brief) {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Ok(mut store) = state.store.lock() {
        let _ = store.log_audit_now(
            &target_id,
            "daily_brief_exported",
            "wrote ops/snapshots/daily_brief.{json,md}",
        );
    }
    state.emit(
        "brief",
        Some(&target_id),
        serde_json::json!({ "generated_at_utc": now.to_rfc3339() }),
    );
    ok_response(serde_json::json!({
        "json_path": state.snapshots_dir.join("daily_brief.json").to_string_lossy().replace('\\', "/"),
        "md_path": state.snapshots_dir.join("daily_brief.md").to_string_lossy().replace('\\', "/"),
        "generated_at_utc": now.to_rfc3339()
    }))
}

/// `GET /api/v1/ws/events`
pub async fn ws_events(
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> Response {
    if let Some(origin) = headers.get(axum::http::header::ORIGIN) {
        let Ok(origin_str) = origin.to_str() else {
            return err_response(StatusCode::FORBIDDEN, "invalid WebSocket Origin header");
        };
        if !crate::routes::ALLOWED_ORIGINS.contains(&origin_str) {
            return err_response(
                StatusCode::FORBIDDEN,
                "forbidden: disallowed WebSocket Origin (CSWSH guard)",
            );
        }
    }
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(mut socket: WebSocket, state: AppState) {
    let mut rx = state.events_tx.subscribe();
    let welcome = serde_json::json!({
        "topic": "connected",
        "timestamp_utc": Utc::now().to_rfc3339(),
        "payload": { "service": "pg-server" }
    });
    if socket
        .send(Message::Text(welcome.to_string()))
        .await
        .is_err()
    {
        return;
    }

    while let Ok(ev) = rx.recv().await {
        let Ok(text) = serde_json::to_string(&ev) else {
            continue;
        };
        if socket.send(Message::Text(text)).await.is_err() {
            break;
        }
    }
}
