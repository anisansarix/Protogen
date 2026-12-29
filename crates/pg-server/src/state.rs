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
        }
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
        let path = self
            .config_dir
            .join("prop_firms")
            .join(format!("{profile_id}.toml"));
        PropFirmProfile::from_toml_file(&path).map_err(|err| err.to_string())
    }

    /// Path to `config/news/calendar.json`.
    #[must_use]
    pub fn news_calendar_path(&self) -> PathBuf {
        self.config_dir.join("news").join("calendar.json")
    }

    /// Seeds the default FundingPips Zero $25K demo account when SQLite is empty.
    pub fn seed_defaults(&self) {
        let Ok(mut store) = self.store.lock() else {
            return;
        };
        let default_id = "fp_zero_25k_demo";
        if let Ok(accounts) = store.list_accounts() {
            if accounts.is_empty() {
                let _ = store.upsert_account(&StoredAccountRecord {
                    id: default_id.to_owned(),
                    name: "FundingPips Zero $25K".to_owned(),
                    firm: "FundingPips".to_owned(),
                    program_type: "instant".to_owned(),
                    firm_profile_id: "fundingpips_zero_25k".to_owned(),
                    execution_mode: "demo".to_owned(),
                    mt5_login: 0,
                    mt5_server: "FundingPips-Demo".to_owned(),
                    reset_timezone: "Etc/GMT-3".to_owned(),
                    initial_balance: "25000.00".to_owned(),
                });
            }
        }
        // Register exact qualifying-day thresholds for all existing accounts.
        if let Ok(accounts) = store.list_accounts() {
            for acc in accounts {
                if let Ok(profile) = self.load_firm_profile(&acc.firm_profile_id) {
                    let init = acc
                        .initial_balance
                        .parse::<Decimal>()
                        .unwrap_or(profile.initial_balance);
                    store.register_qualifying_threshold(&acc.id, init * profile.min_day_profit_pct);
                    if let Ok(None) = store.load_compliance_state(&acc.id) {
                        if let Ok(state) =
                            AccountComplianceState::new(&acc.id, &profile, Utc::now())
                        {
                            let _ = store.save_compliance_state_with_threshold(
                                &state,
                                Some(init * profile.min_day_profit_pct),
                            );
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
