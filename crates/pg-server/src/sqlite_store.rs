//! Persistent SQLite (WAL mode, `foreign_keys = ON`) implementation of `pg_engine::StateStore`.
//!
//! All monetary, balance, equity, and PnL values are persisted as exact `TEXT` decimal
//! strings to preserve bit-exact `rust_decimal::Decimal` fidelity across restarts.

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use chrono::{NaiveDate, Utc};
use pg_compliance::AccountComplianceState;
use pg_engine::{AuditEvent, StateStore};
use rusqlite::{params, Connection, OptionalExtension};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::api::INITIAL_MIGRATION_SQL;

/// Persisted account record returned by `GET /api/v1/accounts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAccountRecord {
    /// Unique account identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Prop firm name.
    pub firm: String,
    /// Program structure (`instant`, `one_step`, `two_step`).
    pub program_type: String,
    /// Linked TOML firm profile ID.
    pub firm_profile_id: String,
    /// Execution mode (`signal_only`, `demo`, `live`).
    pub execution_mode: String,
    /// Bound MT5 account login.
    pub mt5_login: i64,
    /// Bound MT5 broker server name.
    pub mt5_server: String,
    /// Firm reset timezone (`Etc/GMT-3`).
    pub reset_timezone: String,
    /// Starting balance (exact decimal string).
    pub initial_balance: String,
}

/// SQLite-backed state store guaranteeing atomic crash-safe compliance persistence.
pub struct SqliteStateStore {
    conn: Connection,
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

    /// Opens an isolated in-memory SQLite database (useful for tests).
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| err.to_string())?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(INITIAL_MIGRATION_SQL)
            .map_err(|err| err.to_string())?;
        conn.pragma_update(None, "busy_timeout", 5000)
            .map_err(|err| err.to_string())?;
        Ok(Self { conn })
    }

    /// Upserts an account definition row (required before saving compliance state due to FK).
    pub fn upsert_account(&mut self, acc: &StoredAccountRecord) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO accounts (
                    id, name, firm, program_type, firm_profile_id, execution_mode,
                    mt5_login, mt5_server, reset_timezone, initial_balance, created_at_utc
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    firm = excluded.firm,
                    program_type = excluded.program_type,
                    firm_profile_id = excluded.firm_profile_id,
                    execution_mode = excluded.execution_mode,
                    mt5_login = excluded.mt5_login,
                    mt5_server = excluded.mt5_server,
                    reset_timezone = excluded.reset_timezone,
                    initial_balance = excluded.initial_balance",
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
                    now
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Lists all configured accounts sorted by ID.
    pub fn list_accounts(&self) -> Result<Vec<StoredAccountRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, firm, program_type, firm_profile_id, execution_mode,
                        mt5_login, mt5_server, reset_timezone, initial_balance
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
                })
            })
            .map_err(|err| err.to_string())?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Queries the active SQLite `journal_mode` pragma (verifies `"wal"` on file DBs).
    pub fn journal_mode(&self) -> Result<String, String> {
        self.conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(|err| err.to_string())
    }
}

impl StateStore for SqliteStateStore {
    fn save_compliance_state(&mut self, state: &AccountComplianceState) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let tx = self.conn.transaction().map_err(|err| err.to_string())?;

        tx.execute(
            "INSERT INTO account_compliance_state (
                account_id, sod_equity, high_water_mark, trailing_locked,
                daily_profit_locked, last_trade_date, updated_at_utc
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(account_id) DO UPDATE SET
                sod_equity = excluded.sod_equity,
                high_water_mark = excluded.high_water_mark,
                trailing_locked = excluded.trailing_locked,
                daily_profit_locked = excluded.daily_profit_locked,
                last_trade_date = excluded.last_trade_date,
                updated_at_utc = excluded.updated_at_utc",
            params![
                state.account_id,
                state.sod_equity.to_string(),
                state.high_water_mark.to_string(),
                i64::from(state.trailing_locked),
                i64::from(state.daily_profit_locked),
                state.last_trade_date.to_string(),
                now
            ],
        )
        .map_err(|err| err.to_string())?;

        for (date, pnl) in &state.daily_pnl_by_date {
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
                    i64::from(*pnl > Decimal::ZERO)
                ],
            )
            .map_err(|err| err.to_string())?;
        }

        tx.commit().map_err(|err| err.to_string())?;
        Ok(())
    }

    fn load_compliance_state(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountComplianceState>, String> {
        let row = self
            .conn
            .query_row(
                "SELECT sod_equity, high_water_mark, trailing_locked,
                        daily_profit_locked, last_trade_date
                 FROM account_compliance_state WHERE account_id = ?1",
                params![account_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| err.to_string())?;

        let Some((sod_str, hwm_str, locked_int, profit_locked_int, date_str)) = row else {
            return Ok(None);
        };

        let sod_equity = Decimal::from_str(&sod_str).map_err(|err| err.to_string())?;
        let high_water_mark = Decimal::from_str(&hwm_str).map_err(|err| err.to_string())?;
        let last_trade_date =
            NaiveDate::parse_from_str(&date_str, "%Y-%m-%d").map_err(|err| err.to_string())?;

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

        let original = AccountComplianceState {
            account_id: "fp_zero_25k_demo".to_owned(),
            sod_equity: dec!(25198.40),
            high_water_mark: dec!(26310.75),
            trailing_locked: true,
            daily_profit_locked: true,
            last_trade_date: d2,
            daily_pnl_by_date: pnl,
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
}
