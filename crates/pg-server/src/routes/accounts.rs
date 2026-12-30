//! Account CRUD, SSOT compliance summary, currency exposure, and persisted kill-switch handlers.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use pg_compliance::AccountComplianceState;
use pg_core::{BrokerKind, OpenPosition, ProgramType};
use pg_engine::StateStore;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::api::KillSwitchRequest;
use crate::compliance_view::build_compliance_summary;
use crate::routes::{err_response, ok_response};
use crate::sqlite_store::StoredAccountRecord;
use crate::state::{qualifying_threshold_usd, AppState};

fn broker_kind_str(kind: BrokerKind) -> &'static str {
    match kind {
        BrokerKind::Mt5 => "mt5",
        BrokerKind::Nt8 => "nt8",
        BrokerKind::Sim => "sim",
    }
}

fn program_type_str(pt: ProgramType) -> &'static str {
    match pt {
        ProgramType::Instant => "instant",
        ProgramType::OneStep => "one_step",
        ProgramType::TwoStep => "two_step",
        ProgramType::FuturesEval => "futures_eval",
        ProgramType::FuturesFunded => "futures_funded",
    }
}

/// Request payload for `POST /api/v1/accounts`.
/// `firm_profile_id` is `Option<String>` so omitting it returns an explicit HTTP 400.
#[derive(Debug, Deserialize)]
pub struct CreateAccountRequest {
    /// Unique account identifier.
    pub id: Option<String>,
    /// Human-readable display name.
    pub name: String,
    /// Prop firm name.
    pub firm: String,
    /// Program structure (defaults from the explicitly linked profile).
    pub program_type: Option<String>,
    /// Required linked TOML firm profile ID.
    pub firm_profile_id: Option<String>,
    /// Execution mode (`signal_only`, `demo`, `live`).
    pub execution_mode: String,
    /// Bound MT5 account login (defaults to 0).
    #[serde(default)]
    pub mt5_login: i64,
    /// Bound MT5 broker server name (defaults to empty).
    #[serde(default)]
    pub mt5_server: String,
    /// Firm reset timezone (defaults from the explicitly linked profile).
    pub reset_timezone: Option<String>,
    /// Starting balance string (defaults from the explicitly linked profile).
    pub initial_balance: Option<String>,
    /// Execution bridge backend (`mt5`, `nt8`, `sim`; defaults from profile).
    pub broker_kind: Option<String>,
    /// Account phase label (defaults from `program_type`).
    pub account_phase: Option<String>,
}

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
    /// Updated bridge backend kind (`mt5`, `nt8`, `sim`).
    pub broker_kind: Option<String>,
    /// Updated account phase label.
    pub account_phase: Option<String>,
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
    Json(req): Json<CreateAccountRequest>,
) -> Response {
    let Some(raw_id) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return err_response(StatusCode::BAD_REQUEST, "id is required");
    };
    let account_id = match crate::state::validate_safe_id(raw_id, "account id") {
        Ok(id) => id,
        Err(err) => return err_response(StatusCode::BAD_REQUEST, err),
    };
    if !matches!(req.execution_mode.as_str(), "signal_only" | "demo" | "live") {
        return err_response(
            StatusCode::BAD_REQUEST,
            format!("invalid execution_mode '{}'", req.execution_mode),
        );
    }
    let Some(firm_profile_id) = req
        .firm_profile_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return err_response(StatusCode::BAD_REQUEST, "firm_profile_id is required");
    };
    let profile = match state.load_firm_profile(firm_profile_id) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                StatusCode::BAD_REQUEST,
                format!("unknown firm_profile_id '{firm_profile_id}': {err}"),
            );
        }
    };

    let program_type = req
        .program_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| program_type_str(profile.program_type))
        .to_owned();
    let broker_kind = req
        .broker_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| broker_kind_str(profile.broker_kind))
        .to_ascii_lowercase();
    if !matches!(broker_kind.as_str(), "mt5" | "nt8" | "sim") {
        return err_response(
            StatusCode::BAD_REQUEST,
            format!("invalid broker_kind '{broker_kind}' (expected mt5, nt8, or sim)"),
        );
    }
    let account_phase = req
        .account_phase
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&program_type)
        .to_owned();
    let reset_timezone = req
        .reset_timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile.reset_timezone)
        .to_owned();
    if !matches!(
        program_type.as_str(),
        "instant" | "one_step" | "two_step" | "futures_eval" | "futures_funded"
    ) {
        return err_response(
            StatusCode::BAD_REQUEST,
            format!("invalid program_type '{program_type}'"),
        );
    }
    if pg_core::parse_tz(&reset_timezone).is_err() {
        return err_response(
            StatusCode::BAD_REQUEST,
            format!("invalid IANA reset_timezone '{reset_timezone}'"),
        );
    }
    let initial_balance = req
        .initial_balance
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| profile.initial_balance.to_string());
    let init = match initial_balance.parse::<Decimal>() {
        Ok(d) if d > Decimal::ZERO => d,
        _ => {
            return err_response(
                StatusCode::BAD_REQUEST,
                format!("initial_balance must be a positive decimal, got '{initial_balance}'"),
            );
        }
    };

    let record = StoredAccountRecord {
        id: account_id.clone(),
        name: req.name,
        firm: req.firm,
        program_type,
        firm_profile_id: firm_profile_id.to_owned(),
        execution_mode: req.execution_mode,
        mt5_login: req.mt5_login,
        mt5_server: req.mt5_server,
        reset_timezone,
        initial_balance,
        broker_kind,
        account_phase,
    };

    let threshold = qualifying_threshold_usd(&profile, init);

    let Ok(mut store) = state.store.lock() else {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "store lock poisoned");
    };
    match store.account_exists(&record.id) {
        Ok(true) => {
            return err_response(
                StatusCode::CONFLICT,
                format!("account '{}' already exists", record.id),
            );
        }
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err),
        Ok(false) => {}
    }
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
    if let Some(kind) = patch.broker_kind {
        let k = kind.trim().to_ascii_lowercase();
        if !matches!(k.as_str(), "mt5" | "nt8" | "sim") {
            return err_response(
                StatusCode::BAD_REQUEST,
                format!("invalid broker_kind '{k}' (expected mt5, nt8, or sim)"),
            );
        }
        acc.broker_kind = k;
    }
    if let Some(phase) = patch.account_phase {
        acc.account_phase = phase;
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

    let shared_positions = store
        .load_open_positions_for_exposure(account_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let (balance, equity, open_positions) = match bridge {
        Some(snap) if snap.connected => {
            let b = snap
                .balance
                .parse::<Decimal>()
                .unwrap_or(comp_state.sod_equity);
            let e = snap.equity.parse::<Decimal>().unwrap_or(b);
            let ops = if !shared_positions.is_empty() {
                shared_positions
            } else {
                serde_json::from_str::<Vec<OpenPosition>>(&snap.open_positions_json)
                    .unwrap_or_default()
            };
            (b, e, ops)
        }
        _ => (
            comp_state.sod_equity,
            comp_state.sod_equity,
            shared_positions,
        ),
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
