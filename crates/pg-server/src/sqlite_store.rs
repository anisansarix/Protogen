//! Persistent SQLite (WAL mode, `foreign_keys = ON`) implementation of `pg_engine::StateStore`.
//!
//! All monetary, balance, equity, and PnL values are persisted as exact `TEXT` decimal
//! strings to preserve bit-exact `rust_decimal::Decimal` fidelity across restarts.

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use pg_compliance::AccountComplianceState;
use pg_core::{CorrelationGroup, Direction};
use pg_engine::{AuditEvent, PortBrokerPosition, StateStore};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::api::{INITIAL_MIGRATION_SQL, MIGRATION_V2_SQL, MIGRATION_V3_SQL, MIGRATION_V3_VERSION};

fn default_broker_kind() -> String {
    "mt5".to_owned()
}

/// Persisted account record returned by `GET /api/v1/accounts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAccountRecord {
    /// Unique account identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Prop firm name.
    pub firm: String,
    /// Program structure (`instant`, `one_step`, `two_step`, `futures_eval`, `futures_funded`).
    pub program_type: String,
    /// Linked TOML firm profile ID.
    pub firm_profile_id: String,
    /// Execution mode (`signal_only`, `demo`, `live`).
    pub execution_mode: String,
    /// Bound MT5 account login (0 for non-MT5 accounts).
    pub mt5_login: i64,
    /// Bound MT5 broker server name (empty for non-MT5 accounts).
    pub mt5_server: String,
    /// Firm reset timezone (`Etc/GMT-3` or `America/New_York`).
    pub reset_timezone: String,
    /// Starting balance (exact decimal string).
    pub initial_balance: String,
    /// Execution bridge backend kind (`mt5`, `nt8`, `sim`).
    #[serde(default = "default_broker_kind")]
    pub broker_kind: String,
    /// Account phase label (e.g., `instant`, `futures_eval`, `futures_funded`).
    #[serde(default)]
    pub account_phase: String,
}

/// SQLite-backed state store guaranteeing atomic crash-safe compliance persistence.
pub struct SqliteStateStore {
    pub(crate) conn: Connection,
    min_day_profit_thresholds: BTreeMap<String, Decimal>,
}

impl SqliteStateStore {
    /// Opens (or creates) a file-backed SQLite database in WAL mode and runs migrations.
    pub fn open_file(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
        }
        let conn = Connection::open(path).map_err(|err| err.to_string())?;
        Self::init(conn)
    }

    /// Opens an existing SQLite database strictly in read-only mode (for `pg-mcp`).
    pub fn open_read_only(path: &Path) -> Result<Self, String> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| err.to_string())?;
        conn.pragma_update(None, "busy_timeout", 5000)
            .map_err(|err| err.to_string())?;
        Ok(Self {
            conn,
            min_day_profit_thresholds: BTreeMap::new(),
        })
    }

    /// Opens an isolated in-memory SQLite database (useful for tests).
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| err.to_string())?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(INITIAL_MIGRATION_SQL)
            .map_err(|err| err.to_string())?;
        conn.execute_batch(MIGRATION_V2_SQL)
            .map_err(|err| err.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version        INTEGER PRIMARY KEY,
                applied_at_utc TEXT NOT NULL
            );",
        )
        .map_err(|err| err.to_string())?;

        let v3_applied: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = ?1",
                params![MIGRATION_V3_VERSION],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| err.to_string())?;

        if v3_applied.is_none() {
            let now_ts = Utc::now().to_rfc3339();
            let atomic_sql = MIGRATION_V3_SQL.replace(
                "COMMIT;",
                &format!(
                    "INSERT INTO schema_migrations (version, applied_at_utc) VALUES ({MIGRATION_V3_VERSION}, '{now_ts}');\nCOMMIT;"
                ),
            );
            conn.execute_batch(&atomic_sql)
                .map_err(|err| err.to_string())?;
        }

        // Verify referential integrity after migrations.
        {
            let mut stmt = conn
                .prepare("PRAGMA foreign_key_check")
                .map_err(|err| err.to_string())?;
            let fk_violation: Option<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|err| err.to_string())?
                .next()
                .transpose()
                .map_err(|err| err.to_string())?;
            if let Some(table) = fk_violation {
                return Err(format!(
                    "SQLite foreign_key_check failed on table '{table}'"
                ));
            }
        }

        // Idempotent column addition so NT8/SIM bridge snapshots persist broker_kind
        // on both fresh and pre-existing v3 SQLite databases.
        let has_broker_kind = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(bridge_snapshots)")
                .map_err(|err| err.to_string())?;
            let cols = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|err| err.to_string())?;
            let mut found = false;
            for col in cols {
                if col.map_err(|err| err.to_string())? == "broker_kind" {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_broker_kind {
            conn.execute(
                "ALTER TABLE bridge_snapshots ADD COLUMN broker_kind TEXT NOT NULL DEFAULT 'mt5'",
                [],
            )
            .map_err(|err| err.to_string())?;
        }

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_trades_opened_utc ON trades(opened_at_utc);
             CREATE INDEX IF NOT EXISTS idx_tickets_created_utc ON signal_tickets(created_at_utc);",
        )
        .map_err(|err| err.to_string())?;

        conn.pragma_update(None, "foreign_keys", true)
            .map_err(|err| err.to_string())?;
        conn.pragma_update(None, "busy_timeout", 5000)
            .map_err(|err| err.to_string())?;
        Ok(Self {
            conn,
            min_day_profit_thresholds: BTreeMap::new(),
        })
    }

    /// Registers an account's exact minimum qualifying day profit in USD
    /// (`profile.min_day_profit_pct * initial_balance` or `payout_rule.min_winning_day_usd`)
    /// so `daily_pnl.qualifying` never falls back to `pnl > 0`.
    pub fn register_qualifying_threshold(&mut self, account_id: &str, min_day_profit_usd: Decimal) {
        self.min_day_profit_thresholds
            .insert(account_id.to_owned(), min_day_profit_usd);
    }

    /// Atomically persists compliance state using an explicit qualifying-day threshold USD.
    pub fn save_compliance_state_with_threshold(
        &mut self,
        state: &AccountComplianceState,
        min_day_profit_usd: Option<Decimal>,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let cycle_daily_pnl_json =
            serde_json::to_string(&state.cycle_daily_pnl).map_err(|err| err.to_string())?;
        let mll_locked_str = state.mll_locked_at_usd.map(|d| d.to_string());
        let last_nonzero_str = state.last_nonzero_trade_date.map(|d| d.to_string());
        let tx = self.conn.transaction().map_err(|err| err.to_string())?;

        tx.execute(
            "INSERT INTO account_compliance_state (
                account_id, sod_equity, high_water_mark, trailing_locked,
                daily_profit_locked, last_trade_date, updated_at_utc,
                eod_balance_hwm, mll_locked_at_usd, soft_dll_tripped,
                eval_passed, payout_count, cycle_start_date, cycle_profit_usd,
                cycle_daily_pnl_json, last_nonzero_trade_date,
                microscalp_profit_usd, total_positive_trade_profit_usd,
                microscalp_halt_latched
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19
             )
             ON CONFLICT(account_id) DO UPDATE SET
                sod_equity = excluded.sod_equity,
                high_water_mark = excluded.high_water_mark,
                trailing_locked = excluded.trailing_locked,
                daily_profit_locked = excluded.daily_profit_locked,
                last_trade_date = excluded.last_trade_date,
                updated_at_utc = excluded.updated_at_utc,
                eod_balance_hwm = excluded.eod_balance_hwm,
                mll_locked_at_usd = excluded.mll_locked_at_usd,
                soft_dll_tripped = excluded.soft_dll_tripped,
                eval_passed = excluded.eval_passed,
                payout_count = excluded.payout_count,
                cycle_start_date = excluded.cycle_start_date,
                cycle_profit_usd = excluded.cycle_profit_usd,
                cycle_daily_pnl_json = excluded.cycle_daily_pnl_json,
                last_nonzero_trade_date = excluded.last_nonzero_trade_date,
                microscalp_profit_usd = excluded.microscalp_profit_usd,
                total_positive_trade_profit_usd = excluded.total_positive_trade_profit_usd,
                microscalp_halt_latched = excluded.microscalp_halt_latched",
            params![
                state.account_id,
                state.sod_equity.to_string(),
                state.high_water_mark.to_string(),
                i64::from(state.trailing_locked),
                i64::from(state.daily_profit_locked),
                state.last_trade_date.to_string(),
                now,
                state.eod_balance_hwm.to_string(),
                mll_locked_str,
                i64::from(state.soft_dll_tripped),
                i64::from(state.eval_passed),
                i64::from(state.payout_count),
                state.cycle_start_date.to_string(),
                state.cycle_profit_usd.to_string(),
                cycle_daily_pnl_json,
                last_nonzero_str,
                state.microscalp_profit_usd.to_string(),
                state.total_positive_trade_profit_usd.to_string(),
                i64::from(state.microscalp_halt_latched),
            ],
        )
        .map_err(|err| err.to_string())?;

        for (date, pnl) in &state.daily_pnl_by_date {
            // Fail closed: if no qualifying threshold is registered, never assume pnl > 0 qualifies.
            let is_qualifying = match min_day_profit_usd {
                Some(threshold) if threshold > Decimal::ZERO => *pnl >= threshold,
                _ => false,
            };
            tx.execute(
                "INSERT INTO daily_pnl (account_id, trade_date, pnl_usd, qualifying)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(account_id, trade_date) DO UPDATE SET
                    pnl_usd = excluded.pnl_usd,
                    qualifying = excluded.qualifying",
                params![
                    state.account_id,
                    date.to_string(),
                    pnl.to_string(),
                    i64::from(is_qualifying)
                ],
            )
            .map_err(|err| err.to_string())?;
        }

        tx.commit().map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Reads the stored `qualifying` flag for a specific `(account_id, trade_date)`.
    pub fn load_daily_qualifying(
        &self,
        account_id: &str,
        trade_date: NaiveDate,
    ) -> Result<Option<bool>, String> {
        self.conn
            .query_row(
                "SELECT qualifying FROM daily_pnl WHERE account_id = ?1 AND trade_date = ?2",
                params![account_id, trade_date.to_string()],
                |r| Ok(r.get::<_, i64>(0)? != 0),
            )
            .optional()
            .map_err(|err| err.to_string())
    }

    /// Upserts an account definition row (required before saving compliance state due to FK).
    pub fn upsert_account(&mut self, acc: &StoredAccountRecord) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let broker_kind = if acc.broker_kind.trim().is_empty() {
            "mt5"
        } else {
            acc.broker_kind.as_str()
        };
        let account_phase = if acc.account_phase.trim().is_empty() {
            acc.program_type.as_str()
        } else {
            acc.account_phase.as_str()
        };
        self.conn
            .execute(
                "INSERT INTO accounts (
                    id, name, firm, program_type, firm_profile_id, execution_mode,
                    mt5_login, mt5_server, reset_timezone, initial_balance,
                    broker_kind, account_phase, created_at_utc
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    firm = excluded.firm,
                    program_type = excluded.program_type,
                    firm_profile_id = excluded.firm_profile_id,
                    execution_mode = excluded.execution_mode,
                    mt5_login = excluded.mt5_login,
                    mt5_server = excluded.mt5_server,
                    reset_timezone = excluded.reset_timezone,
                    initial_balance = excluded.initial_balance,
                    broker_kind = excluded.broker_kind,
                    account_phase = excluded.account_phase",
                params![
                    acc.id,
                    acc.name,
                    acc.firm,
                    acc.program_type,
                    acc.firm_profile_id,
                    acc.execution_mode,
                    acc.mt5_login,
                    acc.mt5_server,
                    acc.reset_timezone,
                    acc.initial_balance,
                    broker_kind,
                    account_phase,
                    now
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Returns `true` if an account with `id` already exists.
    pub fn account_exists(&self, id: &str) -> Result<bool, String> {
        let found: Option<i64> = self
            .conn
            .query_row("SELECT 1 FROM accounts WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|err| err.to_string())?;
        Ok(found.is_some())
    }

    /// Logs a system-wide audit event with SQL `NULL` `account_id` (satisfies FK constraint).
    pub fn log_system_audit_now(&mut self, event_type: &str, detail: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO audit_log (account_id, event_type, detail, created_at_utc)
                 VALUES (NULL, ?1, ?2, ?3)",
                params![event_type, detail, Utc::now().to_rfc3339()],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Loads open positions from `shared_open_positions` normalized into `OpenPosition`
    /// with exact persisted `risk_pct`, `correlation_group`, and inferred currencies.
    pub fn load_open_positions_for_exposure(
        &self,
        account_id: &str,
    ) -> Result<Vec<pg_core::OpenPosition>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT symbol, correlation_group, direction, risk_pct,
                        micro_equivalent_count
                 FROM shared_open_positions
                 WHERE account_id = ?1
                 ORDER BY position_id",
            )
            .map_err(|err| err.to_string())?;
        let mut rows = stmt
            .query(params![account_id])
            .map_err(|err| err.to_string())?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().map_err(|err| err.to_string())? {
            let symbol: String = r.get(0).map_err(|err| err.to_string())?;
            let group_opt: Option<String> = r.get(1).map_err(|err| err.to_string())?;
            let dir_s: String = r.get(2).map_err(|err| err.to_string())?;
            let risk_s: String = r.get(3).map_err(|err| err.to_string())?;
            let micro_i64: i64 = r.get(4).map_err(|err| err.to_string())?;

            let direction = if dir_s.eq_ignore_ascii_case("short") {
                Direction::Short
            } else {
                Direction::Long
            };
            let risk_pct = Decimal::from_str(&risk_s).map_err(|err| err.to_string())?;
            let correlation_group = group_opt
                .as_deref()
                .and_then(|g| parse_correlation_group(g).ok());
            let (base_currency, quote_currency) = infer_currencies_for_symbol(&symbol);
            out.push(pg_core::OpenPosition {
                symbol,
                base_currency,
                quote_currency,
                direction,
                risk_pct,
                correlation_group,
                micro_equivalent_count: u32::try_from(micro_i64.max(0)).unwrap_or(0),
            });
        }
        Ok(out)
    }

    /// Lists all configured accounts sorted by ID.
    pub fn list_accounts(&self) -> Result<Vec<StoredAccountRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, firm, program_type, firm_profile_id, execution_mode,
                        mt5_login, mt5_server, reset_timezone, initial_balance,
                        broker_kind, account_phase
                 FROM accounts ORDER BY id",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok(StoredAccountRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    firm: row.get(2)?,
                    program_type: row.get(3)?,
                    firm_profile_id: row.get(4)?,
                    execution_mode: row.get(5)?,
                    mt5_login: row.get(6)?,
                    mt5_server: row.get(7)?,
                    reset_timezone: row.get(8)?,
                    initial_balance: row.get(9)?,
                    broker_kind: row.get(10)?,
                    account_phase: row.get(11)?,
                })
            })
            .map_err(|err| err.to_string())?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Persists an account's open positions into `shared_open_positions` with an explicit
    /// per-position `risk_pct` lookup map (defaults to `0.00` when absent).
    pub fn save_open_positions_with_risk(
        &mut self,
        account_id: &str,
        positions: &[PortBrokerPosition],
        risk_pct_by_id: &BTreeMap<String, Decimal>,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let tx = self.conn.transaction().map_err(|err| err.to_string())?;
        tx.execute(
            "DELETE FROM shared_open_positions WHERE account_id = ?1",
            params![account_id],
        )
        .map_err(|err| err.to_string())?;

        for pos in positions {
            let group_str = pos.correlation_group.map(|g| g.as_str().to_owned());
            let dir_str = match pos.direction {
                Direction::Long => "long",
                Direction::Short => "short",
            };
            let tp_str = pos.take_profit.map(|v| v.to_string());
            let risk_pct = risk_pct_by_id
                .get(&pos.ticket_or_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            tx.execute(
                "INSERT INTO shared_open_positions (
                    account_id, position_id, symbol, correlation_group, direction,
                    quantity, open_price, stop_loss, take_profit, tag,
                    micro_equivalent_count, risk_pct, manual, unrealized_pnl_usd,
                    opened_at_utc, updated_at_utc
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16
                 )",
                params![
                    account_id,
                    pos.ticket_or_id,
                    pos.symbol,
                    group_str,
                    dir_str,
                    pos.quantity.to_string(),
                    pos.open_price.to_string(),
                    pos.stop_loss.to_string(),
                    tp_str,
                    pos.tag,
                    i64::from(pos.micro_equivalent_count),
                    risk_pct.to_string(),
                    i64::from(pos.manual),
                    pos.unrealized_pnl_usd.to_string(),
                    pos.opened_at_utc.to_rfc3339(),
                    now,
                ],
            )
            .map_err(|err| err.to_string())?;
        }

        tx.commit().map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Queries the active SQLite `journal_mode` pragma (verifies `"wal"` on file DBs).
    pub fn journal_mode(&self) -> Result<String, String> {
        self.conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(|err| err.to_string())
    }
}

fn parse_correlation_group(raw: &str) -> Result<CorrelationGroup, String> {
    match raw {
        "us_equity_index" => Ok(CorrelationGroup::UsEquityIndex),
        "metals" => Ok(CorrelationGroup::Metals),
        "energy" => Ok(CorrelationGroup::Energy),
        "rates" => Ok(CorrelationGroup::Rates),
        "fx_g10" => Ok(CorrelationGroup::FxG10),
        "crypto" => Ok(CorrelationGroup::Crypto),
        "other" => Ok(CorrelationGroup::Other),
        other => Err(format!("unknown correlation_group '{other}'")),
    }
}

fn row_to_broker_position(
    row: &rusqlite::Row<'_>,
    offset: usize,
) -> Result<PortBrokerPosition, String> {
    let position_id: String = row.get(offset).map_err(|err| err.to_string())?;
    let symbol: String = row.get(offset + 1).map_err(|err| err.to_string())?;
    let group_opt: Option<String> = row.get(offset + 2).map_err(|err| err.to_string())?;
    let dir_str: String = row.get(offset + 3).map_err(|err| err.to_string())?;
    let quantity_str: String = row.get(offset + 4).map_err(|err| err.to_string())?;
    let open_price_str: String = row.get(offset + 5).map_err(|err| err.to_string())?;
    let stop_loss_str: String = row.get(offset + 6).map_err(|err| err.to_string())?;
    let take_profit_opt: Option<String> = row.get(offset + 7).map_err(|err| err.to_string())?;
    let tag: String = row.get(offset + 8).map_err(|err| err.to_string())?;
    let micro_eq_i64: i64 = row.get(offset + 9).map_err(|err| err.to_string())?;
    let manual_i64: i64 = row.get(offset + 10).map_err(|err| err.to_string())?;
    let unrealized_str: String = row.get(offset + 11).map_err(|err| err.to_string())?;
    let opened_str: String = row.get(offset + 12).map_err(|err| err.to_string())?;

    let correlation_group = match group_opt {
        Some(raw) if !raw.is_empty() => Some(parse_correlation_group(&raw)?),
        _ => None,
    };
    let direction = match dir_str.as_str() {
        "long" => Direction::Long,
        "short" => Direction::Short,
        other => return Err(format!("unknown direction '{other}'")),
    };
    let quantity = Decimal::from_str(&quantity_str).map_err(|err| err.to_string())?;
    let open_price = Decimal::from_str(&open_price_str).map_err(|err| err.to_string())?;
    let stop_loss = Decimal::from_str(&stop_loss_str).map_err(|err| err.to_string())?;
    let take_profit = match take_profit_opt {
        Some(tp) if !tp.is_empty() => Some(Decimal::from_str(&tp).map_err(|err| err.to_string())?),
        _ => None,
    };
    let micro_equivalent_count = u32::try_from(micro_eq_i64).map_err(|err| err.to_string())?;
    let unrealized_pnl_usd = Decimal::from_str(&unrealized_str).map_err(|err| err.to_string())?;
    let opened_at_utc = DateTime::parse_from_rfc3339(&opened_str)
        .map_err(|err| err.to_string())?
        .with_timezone(&Utc);

    Ok(PortBrokerPosition {
        ticket_or_id: position_id,
        symbol,
        direction,
        quantity,
        open_price,
        stop_loss,
        take_profit,
        opened_at_utc,
        tag,
        correlation_group,
        micro_equivalent_count,
        manual: manual_i64 != 0,
        unrealized_pnl_usd,
    })
}

impl StateStore for SqliteStateStore {
    fn save_compliance_state(&mut self, state: &AccountComplianceState) -> Result<(), String> {
        let threshold = self
            .min_day_profit_thresholds
            .get(&state.account_id)
            .copied();
        self.save_compliance_state_with_threshold(state, threshold)
    }

    fn load_compliance_state(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountComplianceState>, String> {
        let row = self
            .conn
            .query_row(
                "SELECT sod_equity, high_water_mark, trailing_locked,
                        daily_profit_locked, last_trade_date,
                        eod_balance_hwm, mll_locked_at_usd, soft_dll_tripped,
                        eval_passed, payout_count, cycle_start_date, cycle_profit_usd,
                        cycle_daily_pnl_json, last_nonzero_trade_date,
                        microscalp_profit_usd, total_positive_trade_profit_usd,
                        microscalp_halt_latched
                 FROM account_compliance_state WHERE account_id = ?1",
                params![account_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, i64>(16)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| err.to_string())?;

        let Some((
            sod_str,
            hwm_str,
            locked_int,
            profit_locked_int,
            date_str,
            eod_hwm_str,
            mll_locked_opt,
            soft_dll_int,
            eval_passed_int,
            payout_count_int,
            cycle_start_str,
            cycle_profit_str,
            cycle_pnl_json,
            last_nonzero_opt,
            microscalp_profit_str,
            total_pos_profit_str,
            microscalp_latch_int,
        )) = row
        else {
            return Ok(None);
        };

        let sod_equity = Decimal::from_str(&sod_str).map_err(|err| err.to_string())?;
        let high_water_mark = Decimal::from_str(&hwm_str).map_err(|err| err.to_string())?;
        let last_trade_date =
            NaiveDate::parse_from_str(&date_str, "%Y-%m-%d").map_err(|err| err.to_string())?;
        let eod_balance_hwm = if eod_hwm_str.is_empty() {
            sod_equity
        } else {
            Decimal::from_str(&eod_hwm_str).map_err(|err| err.to_string())?
        };
        let mll_locked_at_usd = match mll_locked_opt {
            Some(s) if !s.is_empty() => Some(Decimal::from_str(&s).map_err(|err| err.to_string())?),
            _ => None,
        };
        let payout_count = u32::try_from(payout_count_int).map_err(|err| err.to_string())?;
        let cycle_start_date = if cycle_start_str.is_empty() {
            last_trade_date
        } else {
            NaiveDate::parse_from_str(&cycle_start_str, "%Y-%m-%d")
                .map_err(|err| err.to_string())?
        };
        let cycle_profit_usd =
            Decimal::from_str(&cycle_profit_str).map_err(|err| err.to_string())?;
        let cycle_daily_pnl: BTreeMap<NaiveDate, Decimal> = if cycle_pnl_json.trim().is_empty() {
            BTreeMap::new()
        } else {
            serde_json::from_str(&cycle_pnl_json).map_err(|err| err.to_string())?
        };
        let last_nonzero_trade_date = match last_nonzero_opt {
            Some(s) if !s.is_empty() => {
                Some(NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(|err| err.to_string())?)
            }
            _ => None,
        };
        let microscalp_profit_usd =
            Decimal::from_str(&microscalp_profit_str).map_err(|err| err.to_string())?;
        let total_positive_trade_profit_usd =
            Decimal::from_str(&total_pos_profit_str).map_err(|err| err.to_string())?;

        let mut stmt = self
            .conn
            .prepare("SELECT trade_date, pnl_usd FROM daily_pnl WHERE account_id = ?1 ORDER BY trade_date")
            .map_err(|err| err.to_string())?;
        let pnl_rows = stmt
            .query_map(params![account_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|err| err.to_string())?;

        let mut daily_pnl_by_date = BTreeMap::new();
        for item in pnl_rows {
            let (d_str, p_str) = item.map_err(|err| err.to_string())?;
            let d = NaiveDate::parse_from_str(&d_str, "%Y-%m-%d").map_err(|err| err.to_string())?;
            let p = Decimal::from_str(&p_str).map_err(|err| err.to_string())?;
            daily_pnl_by_date.insert(d, p);
        }

        Ok(Some(AccountComplianceState {
            account_id: account_id.to_owned(),
            sod_equity,
            high_water_mark,
            trailing_locked: locked_int != 0,
            daily_profit_locked: profit_locked_int != 0,
            last_trade_date,
            daily_pnl_by_date,
            eod_balance_hwm,
            mll_locked_at_usd,
            soft_dll_tripped: soft_dll_int != 0,
            eval_passed: eval_passed_int != 0,
            payout_count,
            cycle_start_date,
            cycle_profit_usd,
            cycle_daily_pnl,
            last_nonzero_trade_date,
            microscalp_profit_usd,
            total_positive_trade_profit_usd,
            microscalp_halt_latched: microscalp_latch_int != 0,
        }))
    }

    fn append_audit(&mut self, event: AuditEvent) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO audit_log (account_id, event_type, detail, created_at_utc)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    event.account_id,
                    event.event_type,
                    event.detail,
                    event.created_at_utc.to_rfc3339()
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    fn save_open_positions(
        &mut self,
        account_id: &str,
        positions: &[PortBrokerPosition],
    ) -> Result<(), String> {
        self.save_open_positions_with_risk(account_id, positions, &BTreeMap::new())
    }

    fn load_open_positions(&self, account_id: &str) -> Result<Vec<PortBrokerPosition>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT position_id, symbol, correlation_group, direction,
                        quantity, open_price, stop_loss, take_profit, tag,
                        micro_equivalent_count, manual, unrealized_pnl_usd, opened_at_utc
                 FROM shared_open_positions
                 WHERE account_id = ?1
                 ORDER BY position_id",
            )
            .map_err(|err| err.to_string())?;
        let mut rows = stmt
            .query(params![account_id])
            .map_err(|err| err.to_string())?;

        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|err| err.to_string())? {
            out.push(row_to_broker_position(row, 0)?);
        }
        Ok(out)
    }

    fn load_all_open_positions(&self) -> Result<BTreeMap<String, Vec<PortBrokerPosition>>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT account_id, position_id, symbol, correlation_group, direction,
                        quantity, open_price, stop_loss, take_profit, tag,
                        micro_equivalent_count, manual, unrealized_pnl_usd, opened_at_utc
                 FROM shared_open_positions
                 ORDER BY account_id, position_id",
            )
            .map_err(|err| err.to_string())?;
        let mut rows = stmt.query([]).map_err(|err| err.to_string())?;

        let mut out: BTreeMap<String, Vec<PortBrokerPosition>> = BTreeMap::new();
        while let Some(row) = rows.next().map_err(|err| err.to_string())? {
            let account_id: String = row.get(0).map_err(|err| err.to_string())?;
            let pos = row_to_broker_position(row, 1)?;
            out.entry(account_id).or_default().push(pos);
        }
        Ok(out)
    }
}

fn infer_currencies_for_symbol(symbol: &str) -> (pg_core::Currency, pg_core::Currency) {
    let s = symbol.trim().to_ascii_uppercase();
    if s.len() >= 6 {
        let b = serde_json::from_str::<pg_core::Currency>(&format!("\"{}\"", &s[0..3]));
        let q = serde_json::from_str::<pg_core::Currency>(&format!("\"{}\"", &s[3..6]));
        if let (Ok(base), Ok(quote)) = (b, q) {
            return (base, quote);
        }
    }
    if s.starts_with("MGC") || s.starts_with("GC") {
        return (pg_core::Currency::XAU, pg_core::Currency::USD);
    }
    if s.starts_with("MSI") || s.starts_with("SIL") || s.starts_with("SI") {
        return (pg_core::Currency::XAG, pg_core::Currency::USD);
    }
    (pg_core::Currency::USD, pg_core::Currency::USD)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    fn sample_account() -> StoredAccountRecord {
        StoredAccountRecord {
            id: "fp_zero_25k_demo".to_owned(),
            name: "FundingPips Zero $25K".to_owned(),
            firm: "FundingPips".to_owned(),
            program_type: "instant".to_owned(),
            firm_profile_id: "fundingpips_zero_25k".to_owned(),
            execution_mode: "demo".to_owned(),
            mt5_login: 90241855,
            mt5_server: "FundingPips-Demo".to_owned(),
            reset_timezone: "Etc/GMT-3".to_owned(),
            initial_balance: "25000.00".to_owned(),
            broker_kind: "mt5".to_owned(),
            account_phase: "instant".to_owned(),
        }
    }

    fn sample_lucid_account(id: &str, program_type: &str, profile_id: &str) -> StoredAccountRecord {
        StoredAccountRecord {
            id: id.to_owned(),
            name: format!("Lucid 50K ({program_type})"),
            firm: "Lucid Trading".to_owned(),
            program_type: program_type.to_owned(),
            firm_profile_id: profile_id.to_owned(),
            execution_mode: "demo".to_owned(),
            mt5_login: 0,
            mt5_server: String::new(),
            reset_timezone: "America/New_York".to_owned(),
            initial_balance: "50000.00".to_owned(),
            broker_kind: "nt8".to_owned(),
            account_phase: program_type.to_owned(),
        }
    }

    #[test]
    fn persists_exact_decimals_and_locks_across_file_reopen() {
        let dir = std::env::temp_dir().join("protogen_sqlite_test");
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("recovery_test.db");
        let _ = std::fs::remove_file(&db_path);

        let d1 = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 6, 16).unwrap();
        let mut pnl = BTreeMap::new();
        pnl.insert(d1, dec!(198.40));
        pnl.insert(d2, dec!(225.00));
        let mut cycle_pnl = BTreeMap::new();
        cycle_pnl.insert(d1, dec!(198.40));
        cycle_pnl.insert(d2, dec!(225.00));

        let original = AccountComplianceState {
            account_id: "fp_zero_25k_demo".to_owned(),
            sod_equity: dec!(25198.40),
            high_water_mark: dec!(26310.75),
            trailing_locked: true,
            daily_profit_locked: true,
            last_trade_date: d2,
            daily_pnl_by_date: pnl,
            eod_balance_hwm: dec!(25198.40),
            mll_locked_at_usd: Some(dec!(25000.00)),
            soft_dll_tripped: false,
            eval_passed: false,
            payout_count: 1,
            cycle_start_date: d1,
            cycle_profit_usd: dec!(423.40),
            cycle_daily_pnl: cycle_pnl,
            last_nonzero_trade_date: Some(d2),
            microscalp_profit_usd: dec!(0.00),
            total_positive_trade_profit_usd: dec!(423.40),
            microscalp_halt_latched: false,
        };

        {
            let mut store = SqliteStateStore::open_file(&db_path).unwrap();
            assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
            store.upsert_account(&sample_account()).unwrap();
            store.save_compliance_state(&original).unwrap();
            store
                .append_audit(AuditEvent {
                    account_id: original.account_id.clone(),
                    event_type: "daily_profit_lock".to_owned(),
                    detail: "hit $225.00 cap".to_owned(),
                    created_at_utc: Utc.with_ymd_and_hms(2026, 6, 16, 12, 0, 0).unwrap(),
                })
                .unwrap();
        }

        // Reopen fresh connection simulating restart recovery.
        let reopened = SqliteStateStore::open_file(&db_path).unwrap();
        let loaded = reopened
            .load_compliance_state("fp_zero_25k_demo")
            .unwrap()
            .unwrap();
        assert_eq!(loaded, original);
        assert_eq!(reopened.list_accounts().unwrap().len(), 1);

        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lucid_compliance_state_round_trips_all_wave2a_fields() {
        let mut store = SqliteStateStore::open_in_memory().unwrap();
        let acc = sample_lucid_account(
            "lucid_flex_funded_1",
            "futures_funded",
            "lucid_flex_50k_funded",
        );
        store.upsert_account(&acc).unwrap();
        store.register_qualifying_threshold(&acc.id, dec!(150.00));

        let d1 = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
        let mut daily = BTreeMap::new();
        daily.insert(d1, dec!(185.50));
        daily.insert(d2, dec!(210.25));
        let mut cycle = BTreeMap::new();
        cycle.insert(d2, dec!(210.25));

        let original = AccountComplianceState {
            account_id: acc.id.clone(),
            sod_equity: dec!(50185.50),
            high_water_mark: dec!(50450.00),
            trailing_locked: true,
            daily_profit_locked: false,
            last_trade_date: d2,
            daily_pnl_by_date: daily,
            eod_balance_hwm: dec!(50395.75),
            mll_locked_at_usd: Some(dec!(50100.00)),
            soft_dll_tripped: true,
            eval_passed: true,
            payout_count: 3,
            cycle_start_date: d2,
            cycle_profit_usd: dec!(210.25),
            cycle_daily_pnl: cycle,
            last_nonzero_trade_date: Some(d2),
            microscalp_profit_usd: dec!(45.10),
            total_positive_trade_profit_usd: dec!(395.75),
            microscalp_halt_latched: true,
        };

        store.save_compliance_state(&original).unwrap();
        let loaded = store.load_compliance_state(&acc.id).unwrap().unwrap();
        assert_eq!(loaded, original);
        assert_eq!(
            store.load_daily_qualifying(&acc.id, d1).unwrap(),
            Some(true)
        );
        assert_eq!(
            store.load_daily_qualifying(&acc.id, d2).unwrap(),
            Some(true)
        );
    }

    #[test]
    fn migration_v3_upgrades_legacy_v1_v2_db_without_loss_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "protogen_mig_v3_{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("legacy.db");

        // Create legacy v1+v2 database and insert rows before v3 exists.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(INITIAL_MIGRATION_SQL).unwrap();
            conn.execute_batch(MIGRATION_V2_SQL).unwrap();
            conn.execute(
                "INSERT INTO accounts (
                    id, name, firm, program_type, firm_profile_id, execution_mode,
                    mt5_login, mt5_server, reset_timezone, initial_balance, created_at_utc
                 ) VALUES (
                    'legacy_acc', 'Legacy FP', 'FundingPips', 'instant', 'fundingpips_zero_25k',
                    'demo', 12345, 'FP-Demo', 'Etc/GMT-3', '25000.00', '2026-06-01T00:00:00Z'
                 )",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO account_compliance_state (
                    account_id, sod_equity, high_water_mark, trailing_locked,
                    daily_profit_locked, last_trade_date, updated_at_utc
                 ) VALUES (
                    'legacy_acc', '25300.00', '25600.00', 0, 1, '2026-06-15', '2026-06-15T12:00:00Z'
                 )",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO daily_pnl (account_id, trade_date, pnl_usd, qualifying)
                 VALUES ('legacy_acc', '2026-06-15', '300.00', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO audit_log (account_id, event_type, detail, created_at_utc)
                 VALUES ('legacy_acc', 'legacy_event', 'keep me', '2026-06-15T12:00:00Z')",
                [],
            )
            .unwrap();
        }

        // First open applies migration v3.
        {
            let mut store = SqliteStateStore::open_file(&db_path).unwrap();
            let accounts = store.list_accounts().unwrap();
            assert_eq!(accounts.len(), 1);
            assert_eq!(accounts[0].id, "legacy_acc");
            assert_eq!(accounts[0].broker_kind, "mt5");
            assert_eq!(accounts[0].account_phase, "instant");

            let comp = store.load_compliance_state("legacy_acc").unwrap().unwrap();
            assert_eq!(comp.sod_equity, dec!(25300.00));
            assert_eq!(comp.eod_balance_hwm, dec!(25300.00));
            assert_eq!(
                comp.cycle_start_date,
                NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
            );
            assert_eq!(
                comp.daily_pnl_by_date.get(&comp.last_trade_date),
                Some(&dec!(300.00))
            );
            assert!(!comp.soft_dll_tripped);
            assert!(!comp.microscalp_halt_latched);

            // Verify FK integrity after rebuilding accounts table.
            let fk_errors: i64 = store
                .conn
                .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(fk_errors, 0);

            // Audit row still points to legacy_acc (not SET NULL).
            let audit_acc: Option<String> = store
                .conn
                .query_row(
                    "SELECT account_id FROM audit_log WHERE event_type = 'legacy_event'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(audit_acc.as_deref(), Some("legacy_acc"));

            // New futures_eval and futures_funded accounts pass CHECK constraint.
            store
                .upsert_account(&sample_lucid_account(
                    "lucid_eval",
                    "futures_eval",
                    "lucid_flex_50k_eval",
                ))
                .unwrap();
            store
                .upsert_account(&sample_lucid_account(
                    "lucid_funded",
                    "futures_funded",
                    "lucid_flex_50k_funded",
                ))
                .unwrap();
        }

        // Second open must be completely idempotent.
        let reopened = SqliteStateStore::open_file(&db_path).unwrap();
        assert_eq!(reopened.list_accounts().unwrap().len(), 3);
        let ver_count: i64 = reopened
            .conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version = 3",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ver_count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_open_positions_round_trips_across_accounts_and_replaces_atomically() {
        let mut store = SqliteStateStore::open_in_memory().unwrap();
        let a1 = sample_lucid_account("acc_1", "futures_eval", "lucid_flex_50k_eval");
        let a2 = sample_lucid_account("acc_2", "futures_funded", "lucid_pro_50k_funded");
        store.upsert_account(&a1).unwrap();
        store.upsert_account(&a2).unwrap();

        let opened = Utc.with_ymd_and_hms(2026, 11, 4, 15, 0, 0).unwrap();
        let p1 = PortBrokerPosition {
            ticket_or_id: "nt8-pos-1".to_owned(),
            symbol: "MESM26".to_owned(),
            direction: Direction::Long,
            quantity: dec!(2),
            open_price: dec!(5850.25),
            stop_loss: dec!(5840.25),
            take_profit: Some(dec!(5870.25)),
            opened_at_utc: opened,
            tag: "ny_orb_trend".to_owned(),
            correlation_group: Some(CorrelationGroup::UsEquityIndex),
            micro_equivalent_count: 2,
            manual: false,
            unrealized_pnl_usd: dec!(37.50),
        };
        let p2 = PortBrokerPosition {
            ticket_or_id: "manual-mgc".to_owned(),
            symbol: "MGCM26".to_owned(),
            direction: Direction::Short,
            quantity: dec!(1),
            open_price: dec!(2710.4),
            stop_loss: dec!(2718.4),
            take_profit: None,
            opened_at_utc: opened,
            tag: String::new(),
            correlation_group: Some(CorrelationGroup::Metals),
            micro_equivalent_count: 1,
            manual: true,
            unrealized_pnl_usd: dec!(-12.00),
        };

        let mut risks = BTreeMap::new();
        risks.insert("nt8-pos-1".to_owned(), dec!(0.0020));
        store
            .save_open_positions_with_risk("acc_1", std::slice::from_ref(&p1), &risks)
            .unwrap();
        store
            .save_open_positions("acc_2", std::slice::from_ref(&p2))
            .unwrap();

        assert_eq!(
            store.load_open_positions("acc_1").unwrap(),
            vec![p1.clone()]
        );
        assert_eq!(
            store.load_open_positions("acc_2").unwrap(),
            vec![p2.clone()]
        );

        let all = store.load_all_open_positions().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all.get("acc_1"), Some(&vec![p1]));
        assert_eq!(all.get("acc_2"), Some(&vec![p2]));

        // Overwrite acc_1 with empty slice simulates closing all positions.
        store.save_open_positions("acc_1", &[]).unwrap();
        assert!(store.load_open_positions("acc_1").unwrap().is_empty());
        assert_eq!(store.load_all_open_positions().unwrap().len(), 1);
    }

    #[test]
    fn qualifying_day_requires_min_day_profit_threshold() {
        let mut store = SqliteStateStore::open_in_memory().unwrap();
        store.upsert_account(&sample_account()).unwrap();
        // FundingPips Zero $25K: 0.25% = $62.50
        store.register_qualifying_threshold("fp_zero_25k_demo", dec!(62.50));

        let d1 = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 6, 16).unwrap();
        let d3 = NaiveDate::from_ymd_opt(2026, 6, 17).unwrap();
        let mut pnl = BTreeMap::new();
        pnl.insert(d1, dec!(1.00));
        pnl.insert(d2, dec!(62.49));
        pnl.insert(d3, dec!(62.50));

        let state = AccountComplianceState {
            account_id: "fp_zero_25k_demo".to_owned(),
            sod_equity: dec!(25000.00),
            high_water_mark: dec!(25125.99),
            trailing_locked: false,
            daily_profit_locked: false,
            last_trade_date: d3,
            daily_pnl_by_date: pnl,
            eod_balance_hwm: dec!(25000.00),
            mll_locked_at_usd: None,
            soft_dll_tripped: false,
            eval_passed: false,
            payout_count: 0,
            cycle_start_date: d1,
            cycle_profit_usd: dec!(125.99),
            cycle_daily_pnl: BTreeMap::new(),
            last_nonzero_trade_date: Some(d3),
            microscalp_profit_usd: dec!(0.00),
            total_positive_trade_profit_usd: dec!(125.99),
            microscalp_halt_latched: false,
        };
        store.save_compliance_state(&state).unwrap();

        assert_eq!(
            store.load_daily_qualifying("fp_zero_25k_demo", d1).unwrap(),
            Some(false)
        );
        assert_eq!(
            store.load_daily_qualifying("fp_zero_25k_demo", d2).unwrap(),
            Some(false)
        );
        assert_eq!(
            store.load_daily_qualifying("fp_zero_25k_demo", d3).unwrap(),
            Some(true)
        );
    }

    #[test]
    fn kill_switch_persists_across_reopen_and_read_only_blocks_writes() {
        let dir = std::env::temp_dir().join("protogen_sqlite_v2_test");
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("v2_test.db");
        let _ = std::fs::remove_file(&db_path);

        {
            let mut store = SqliteStateStore::open_file(&db_path).unwrap();
            store.upsert_account(&sample_account()).unwrap();
            store
                .set_kill_switch("fp_zero_25k_demo", true, "CPI volatility", Utc::now())
                .unwrap();
        }

        let mut ro = SqliteStateStore::open_read_only(&db_path).unwrap();
        let ks = ro.get_kill_switch("fp_zero_25k_demo").unwrap();
        assert!(ks.engaged);
        assert_eq!(ks.reason, "CPI volatility");
        assert!(ro
            .set_kill_switch("fp_zero_25k_demo", false, "should fail", Utc::now())
            .is_err());

        drop(ro);
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
