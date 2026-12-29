//! Account CRUD, SSOT compliance summary, currency exposure, and persisted kill-switch handlers.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use pg_compliance::AccountComplianceState;
use pg_core::OpenPosition;
use pg_engine::StateStore;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::api::KillSwitchRequest;
use crate::compliance_view::build_compliance_summary;
use crate::routes::{err_response, ok_response};
use crate::sqlite_store::StoredAccountRecord;
use crate::state::AppState;

/// Partial update payload for `PATCH /api/v1/accounts/:account_id`.
#[derive(Debug, Deserialize)]
pub struct PatchAccountRequest {
    /// Updated display name.
    pub name: Option<String>,
    /// Updated execution mode (`signal_only`, `demo`, `live`).
    pub execution_mode: Option<String>,
    /// Updated MT5 login.
    pub mt5_login: Option<i64>,
    /// Updated MT5 broker server.
    pub mt5_server: Option<String>,
}

/// `GET /api/v1/accounts`
pub async fn list_accounts(State(state): State<AppState>) -> Response {
    let Ok(store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.list_accounts() {
        Ok(accounts) => ok_response(accounts),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

/// `POST /api/v1/accounts`
pub async fn create_account(
    State(state): State<AppState>,
    Json(record): Json<StoredAccountRecord>,
) -> Response {
    let profile = match state.load_firm_profile(&record.firm_profile_id) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                StatusCode::BAD_REQUEST,
                format!(
                    "unknown firm_profile_id '{}': {err}",
                    record.firm_profile_id
                ),
            );
        }
    };
    let init = record
        .initial_balance
        .parse::<Decimal>()
        .unwrap_or(profile.initial_balance);
    let threshold = init * profile.min_day_profit_pct;

    let Ok(mut store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    if let Err(err) = store.upsert_account(&record) {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, err);
    }
    store.register_qualifying_threshold(&record.id, threshold);
    if let Ok(None) = store.load_compliance_state(&record.id) {
        if let Ok(comp) = AccountComplianceState::new(&record.id, &profile, Utc::now()) {
            let _ = store.save_compliance_state_with_threshold(&comp, Some(threshold));
        }
    }
    let _ = store.log_audit_now(&record.id, "account_created", &record.name);
    state.emit(
        "account",
        Some(&record.id),
        serde_json::json!({ "id": record.id }),
    );
    ok_response(record)
}

/// `PATCH /api/v1/accounts/:account_id`
pub async fn patch_account(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
    Json(patch): Json<PatchAccountRequest>,
) -> Response {
    let Ok(mut store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    let Ok(accounts) = store.list_accounts() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "failed to load accounts");
    };
    let Some(mut acc) = accounts.into_iter().find(|a| a.id == account_id) else {
        return err_response(StatusCode::NOT_FOUND, "account not found");
    };
    if let Some(name) = patch.name {
        acc.name = name;
    }
    if let Some(mode) = patch.execution_mode {
        acc.execution_mode = mode;
    }
    if let Some(login) = patch.mt5_login {
        acc.mt5_login = login;
    }
    if let Some(srv) = patch.mt5_server {
        acc.mt5_server = srv;
    }
    if let Err(err) = store.upsert_account(&acc) {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, err);
    }
    let _ = store.log_audit_now(&account_id, "account_updated", "updated account settings");
    ok_response(acc)
}

/// `GET /api/v1/accounts/:account_id/compliance`
pub async fn get_compliance(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> Response {
    match load_summary(&state, &account_id) {
        Ok(summary) => ok_response(summary),
        Err((status, msg)) => err_response(status, msg),
    }
}

/// `GET /api/v1/accounts/:account_id/exposure`
pub async fn get_exposure(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> Response {
    match load_summary(&state, &account_id) {
        Ok(summary) => ok_response(serde_json::json!({
            "account_id": summary.account_id,
            "net_exposure": summary.net_exposure,
        })),
        Err((status, msg)) => err_response(status, msg),
    }
}

/// `POST /api/v1/accounts/:account_id/kill-switch`
pub async fn set_kill_switch(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
    Json(req): Json<KillSwitchRequest>,
) -> Response {
    let now = Utc::now();
    let Ok(mut store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    let ks = match store.set_kill_switch(&account_id, req.engaged, &req.reason, now) {
        Ok(k) => k,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    };
    let ev = if req.engaged {
        "kill_switch_engaged"
    } else {
        "kill_switch_cleared"
    };
    let _ = store.log_audit_now(&account_id, ev, &req.reason);
    drop(store);

    state.emit(
        "kill_switch",
        Some(&account_id),
        serde_json::json!({ "engaged": ks.engaged, "reason": ks.reason }),
    );
    ok_response(ks)
}

/// Shared helper used by compliance, exposure, and daily-brief export routes.
pub fn load_summary(
    state: &AppState,
    account_id: &str,
) -> Result<crate::compliance_view::AccountComplianceSummaryDto, (StatusCode, String)> {
    let store = state.store.lock().map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "store lock poisoned".to_owned(),
        )
    })?;
    let accounts = store
        .list_accounts()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let acc = accounts
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, "account not found".to_owned()))?;
    let profile = state
        .load_firm_profile(&acc.firm_profile_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let comp_state = store
        .load_compliance_state(account_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "compliance state missing".to_owned()))?;
    let ks = store
        .get_kill_switch(account_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let bridge = store
        .load_bridge_snapshot(account_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let now = Utc::now();
    let news = store.load_news_status(now, pg_compliance::DEFAULT_MAX_NEWS_AGE_HOURS);

    let (balance, equity, open_positions) = match bridge {
        Some(snap) if snap.connected => {
            let b = snap
                .balance
                .parse::<Decimal>()
                .unwrap_or(comp_state.sod_equity);
            let e = snap.equity.parse::<Decimal>().unwrap_or(b);
            let ops: Vec<OpenPosition> =
                serde_json::from_str(&snap.open_positions_json).unwrap_or_default();
            (b, e, ops)
        }
        _ => (comp_state.sod_equity, comp_state.sod_equity, Vec::new()),
    };

    build_compliance_summary(
        &acc,
        &comp_state,
        &profile,
        balance,
        equity,
        &open_positions,
        &news,
        ks.engaged,
        &ks.reason,
        now,
    )
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}
