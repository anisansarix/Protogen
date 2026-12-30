//! Shared `axum` application state for `pg-server`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use pg_compliance::AccountComplianceState;
use pg_core::PropFirmProfile;
use pg_engine::StateStore;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::sqlite_store::{SqliteStateStore, StoredAccountRecord};

/// Real-time event broadcast over `GET /api/v1/ws/events`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEvent {
    /// Event topic (`"health"`, `"kill_switch"`, `"ticket"`, `"news"`, `"quant_run"`, `"brief"`).
    pub topic: String,
    /// Optional affected account ID.
    pub account_id: Option<String>,
    /// UTC timestamp.
    pub timestamp_utc: String,
    /// JSON payload summary.
    pub payload: serde_json::Value,
}

/// Shared thread-safe server context injected into every route handler.
#[derive(Clone)]
pub struct AppState {
    /// SQLite WAL state store guarded by a mutex (fast local writes).
    pub store: Arc<Mutex<SqliteStateStore>>,
    /// Broadcast channel feeding connected WebSocket clients.
    pub events_tx: broadcast::Sender<ServerEvent>,
    /// Root path for `config/` TOML/JSON files.
    pub config_dir: PathBuf,
    /// Root path for `data/raw/` CSV bar files.
    pub data_dir: PathBuf,
    /// Root path for `ops/snapshots/` brief exports.
    pub snapshots_dir: PathBuf,
    /// Per-install secret required on mutating HTTP routes (`POST`/`PUT`/`PATCH`/`DELETE`).
    pub api_token: Option<String>,
}

impl AppState {
    /// Creates a new [`AppState`] with repo-relative default directories.
    #[must_use]
    pub fn new(store: SqliteStateStore) -> Self {
        Self::with_dirs(
            store,
            PathBuf::from("config"),
            PathBuf::from("data"),
            PathBuf::from("ops/snapshots"),
        )
    }

    /// Creates a new [`AppState`] with explicit directories (ideal for tests).
    #[must_use]
    pub fn with_dirs(
        store: SqliteStateStore,
        config_dir: PathBuf,
        data_dir: PathBuf,
        snapshots_dir: PathBuf,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            store: Arc::new(Mutex::new(store)),
            events_tx,
            config_dir,
            data_dir,
            snapshots_dir,
            api_token: None,
        }
    }

    /// Attaches the per-install secret required for all mutating HTTP requests.
    #[must_use]
    pub fn with_api_token(mut self, token: impl Into<String>) -> Self {
        self.api_token = Some(token.into());
        self
    }

    /// Publishes an event to all connected WebSocket clients (best-effort, non-blocking).
    pub fn emit(&self, topic: &str, account_id: Option<&str>, payload: serde_json::Value) {
        let _ = self.events_tx.send(ServerEvent {
            topic: topic.to_owned(),
            account_id: account_id.map(str::to_owned),
            timestamp_utc: Utc::now().to_rfc3339(),
            payload,
        });
    }

    /// Loads a [`PropFirmProfile`] TOML by profile ID from `config/prop_firms/<id>.toml`.
    pub fn load_firm_profile(&self, profile_id: &str) -> Result<PropFirmProfile, String> {
        let base = self.config_dir.join("prop_firms");
        let path = resolve_safe_child(&base, profile_id, "toml")?;
        PropFirmProfile::from_toml_file(&path).map_err(|err| err.to_string())
    }

    /// Runtime path for news calendar snapshots (`data/news_calendar.json`),
    /// kept outside tracked `config/news/calendar.json`.
    #[must_use]
    pub fn news_calendar_path(&self) -> PathBuf {
        self.data_dir.join("news_calendar.json")
    }

    /// Explicitly seeds an account and initializes its qualifying-day threshold and
    /// compliance state from its linked `PropFirmProfile`.
    pub fn seed_account(&self, record: StoredAccountRecord) -> Result<(), String> {
        let profile = self.load_firm_profile(&record.firm_profile_id)?;
        let init = record
            .initial_balance
            .parse::<Decimal>()
            .unwrap_or(profile.initial_balance);
        let threshold = qualifying_threshold_usd(&profile, init);

        let mut store = self
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        store.upsert_account(&record)?;
        store.register_qualifying_threshold(&record.id, threshold);
        if store.load_compliance_state(&record.id)?.is_none() {
            let state = AccountComplianceState::new(&record.id, &profile, Utc::now())
                .map_err(|err| err.to_string())?;
            store.save_compliance_state_with_threshold(&state, Some(threshold))?;
        }
        Ok(())
    }

    /// Hydrates qualifying-day thresholds and missing compliance state rows for
    /// accounts already persisted in SQLite. Does not silently seed any default firm.
    pub fn seed_defaults(&self) {
        let Ok(mut store) = self.store.lock() else {
            return;
        };
        if let Ok(accounts) = store.list_accounts() {
            for acc in accounts {
                if let Ok(profile) = self.load_firm_profile(&acc.firm_profile_id) {
                    let init = acc
                        .initial_balance
                        .parse::<Decimal>()
                        .unwrap_or(profile.initial_balance);
                    let threshold = qualifying_threshold_usd(&profile, init);
                    store.register_qualifying_threshold(&acc.id, threshold);
                    if let Ok(None) = store.load_compliance_state(&acc.id) {
                        if let Ok(state) =
                            AccountComplianceState::new(&acc.id, &profile, Utc::now())
                        {
                            let _ =
                                store.save_compliance_state_with_threshold(&state, Some(threshold));
                        }
                    }
                }
            }
        }
    }

    /// Checks whether a path inside `ui/dist` exists for optional static serving.
    #[must_use]
    pub fn ui_dist_dir() -> PathBuf {
        Path::new("ui/dist").to_path_buf()
    }
}

/// Validates that an identifier (profile ID, symbol, filename stem) is strictly
/// ASCII alphanumeric / `_` / `-` and bounded to 1..=64 bytes (zero path traversal).
pub fn validate_safe_id(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!("invalid {label}: '{trimmed}'"));
    }
    Ok(trimmed.to_owned())
}

/// Resolves `<base>/<stem>.<ext>` safely, verifying containment via canonicalization.
pub fn resolve_safe_child(base: &Path, stem: &str, ext: &str) -> Result<PathBuf, String> {
    let clean = validate_safe_id(stem, "identifier")?;
    let candidate = base.join(format!("{clean}.{ext}"));
    if candidate.exists() && base.exists() {
        let canon_base = base
            .canonicalize()
            .map_err(|e| format!("base dir canonicalize failed: {e}"))?;
        let canon_child = candidate
            .canonicalize()
            .map_err(|e| format!("path canonicalize failed: {e}"))?;
        if !canon_child.starts_with(&canon_base) {
            return Err(format!("path escapes allowed directory: '{clean}'"));
        }
        return Ok(canon_child);
    }
    Ok(candidate)
}

/// Computes the exact minimum qualifying/winning day threshold in USD for a profile.
#[must_use]
pub fn qualifying_threshold_usd(profile: &PropFirmProfile, initial_balance: Decimal) -> Decimal {
    if let Some(pr) = &profile.payout_rule {
        pr.min_winning_day_usd
    } else {
        initial_balance * profile.min_day_profit_pct
    }
}
