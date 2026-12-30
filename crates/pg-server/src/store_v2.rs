//! Extended SQLite v2 persistence methods for kill switch, signal tickets, trades,
//! attribution, news calendar, strategy deployments, backtest runs, bridge snapshots,
//! and audit logs.

use std::collections::BTreeMap;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use pg_compliance::{NewsCalendarStatus, NewsEvent, NewsImpact};
use pg_core::{decimal::round_money, Currency};
use pg_engine::AuditEvent;
use rusqlite::{params, OptionalExtension};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::sqlite_store::SqliteStateStore;

/// Persisted kill-switch flag for an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KillSwitchState {
    /// Account identifier.
    pub account_id: String,
    /// `true` when new entries are halted by operator.
    pub engaged: bool,
    /// Operator reason.
    pub reason: String,
    /// Last transition timestamp in UTC.
    pub updated_at_utc: String,
}

fn default_zero_money() -> String {
    "0.00".to_owned()
}

/// Persisted signal ticket row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTicketRecord {
    /// Ticket ID.
    pub id: String,
    /// Account ID.
    pub account_id: String,
    /// Strategy ID.
    pub strategy_id: String,
    /// Symbol.
    pub symbol: String,
    /// Direction (`"long"` or `"short"`).
    pub direction: String,
    /// Scoped magic number.
    pub magic_number: i64,
    /// Entry price (decimal string).
    pub entry_price: String,
    /// Stop-loss price (decimal string).
    pub stop_loss: String,
    /// Optional take-profit price (decimal string).
    pub take_profit: Option<String>,
    /// Floored lot size (decimal string).
    pub final_lot_size: String,
    /// Loss per 1.00 lot in USD.
    pub loss_per_lot_usd: String,
    /// Derived actual risk in USD.
    pub actual_risk_usd: String,
    /// Derived actual risk fraction.
    pub actual_risk_pct: String,
    /// Status (`pending`, `approved_manual`, `sent_demo`, `skipped`).
    pub status: String,
    /// Optional skip reason.
    pub skip_reason: Option<String>,
    /// Created UTC RFC-3339 timestamp.
    pub created_at_utc: String,
    /// Estimated exchange/clearing/NFA fees in USD (decimal string).
    #[serde(default = "default_zero_money")]
    pub fees_usd: String,
    /// Hold duration in seconds (0 for unexecuted tickets).
    #[serde(default)]
    pub hold_duration_secs: i64,
    /// Optional correlation group identifier (`us_equity_index`, `metals`, ...).
    #[serde(default)]
    pub correlation_group: Option<String>,
}

/// Persisted executed/closed trade record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTradeRecord {
    /// Trade ID.
    pub id: String,
    /// Account ID.
    pub account_id: String,
    /// Strategy ID.
    pub strategy_id: String,
    /// Symbol.
    pub symbol: String,
    /// Direction (`"long"` or `"short"`).
    pub direction: String,
    /// Magic number.
    pub magic_number: i64,
    /// Lot size.
    pub lot_size: String,
    /// Intended entry price.
    pub intended_entry: String,
    /// Actual fill price.
    pub actual_fill: String,
    /// Optional exit price.
    pub exit_price: Option<String>,
    /// Slippage in pips.
    pub slippage_pips: String,
    /// Spread at entry in points.
    pub spread_points: i64,
    /// Gross PnL USD.
    pub gross_pnl_usd: String,
    /// Commission USD.
    pub commission_usd: String,
    /// Swap USD.
    pub swap_usd: String,
    /// Net PnL USD.
    pub net_pnl_usd: String,
    /// R-multiple.
    pub r_multiple: String,
    /// Session tag (`tokyo`, `london`, `new_york`, `rollover`).
    pub session: String,
    /// Open UTC timestamp.
    pub opened_at_utc: String,
    /// Optional close UTC timestamp.
    pub closed_at_utc: Option<String>,
    /// Exchange/clearing/NFA fees in USD (decimal string).
    #[serde(default = "default_zero_money")]
    pub fees_usd: String,
    /// Position hold duration in seconds.
    #[serde(default)]
    pub hold_duration_secs: i64,
    /// Optional correlation group identifier (`us_equity_index`, `metals`, ...).
    #[serde(default)]
    pub correlation_group: Option<String>,
}

/// Aggregated attribution row returned by `GET /api/v1/attribution`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributionBucketDto {
    /// Bucket label (e.g., `"EURUSD"`, `"london"`, `"asian_sweep"`).
    pub bucket: String,
    /// Trade count.
    pub trades: usize,
    /// Win rate fraction `[0, 1]`.
    pub win_rate: Decimal,
    /// Profit factor.
    pub profit_factor: Decimal,
    /// Total net PnL USD.
    pub net_pnl_usd: Decimal,
    /// Average R-multiple.
    pub avg_r: Decimal,
}

/// Strategy deployment row per `(account_id, strategy_id, symbol)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeploymentRecord {
    /// Account ID.
    pub account_id: String,
    /// Strategy ID.
    pub strategy_id: String,
    /// Symbol.
    pub symbol: String,
    /// Lifecycle status (`research`, `demo_approved`, `demo_active`, `paused`).
    pub status: String,
    /// Risk multiplier decimal string.
    pub risk_multiplier: String,
    /// Updated UTC timestamp.
    pub updated_at_utc: String,
}

/// Persisted backtest / walk-forward / Monte Carlo run record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredBacktestRun {
    /// Unique run ID.
    pub id: String,
    /// Strategy ID.
    pub strategy_id: String,
    /// JSON array of symbols.
    pub symbols_json: String,
    /// Run mode (`compliance` or `research_no_halt`).
    pub mode: String,
    /// Whether promotion gate approved demo deployment.
    pub demo_approved: bool,
    /// Full JSON payload of `StrategyEvaluationReport`.
    pub result_json: String,
    /// Created UTC timestamp.
    pub created_at_utc: String,
}

/// Persisted bridge runtime snapshot (`mt5`, `nt8`, or `sim`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeSnapshotRecord {
    /// Account ID.
    pub account_id: String,
    /// Connection state.
    pub connected: bool,
    /// Last heartbeat UTC timestamp.
    pub last_heartbeat_utc: Option<String>,
    /// MT5 account login (0 for non-MT5 bridges).
    pub mt5_login: i64,
    /// MT5 server name or bound NT8/sim account label.
    pub mt5_server: String,
    /// Trade mode (`demo`, `sim`, `real`, `unknown`).
    pub trade_mode: String,
    /// Reported balance USD string.
    pub balance: String,
    /// Reported equity USD string.
    pub equity: String,
    /// Configured broker timezone.
    pub server_tz: String,
    /// JSON array of open positions.
    pub open_positions_json: String,
    /// JSON array of broker symbol specs.
    pub symbol_specs_json: String,
    /// Execution bridge backend kind (`"mt5"`, `"nt8"`, or `"sim"`).
    #[serde(default = "default_snapshot_broker_kind")]
    pub broker_kind: String,
}

fn default_snapshot_broker_kind() -> String {
    "mt5".to_owned()
}

/// Audit log row returned to Ops UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAuditEvent {
    /// Auto-increment ID.
    pub id: i64,
    /// Account ID (optional).
    pub account_id: Option<String>,
    /// Event type string.
    pub event_type: String,
    /// Detail string.
    pub detail: String,
    /// Created UTC timestamp.
    pub created_at_utc: String,
}

impl SqliteStateStore {
    /// Persists operator kill-switch state atomically across restarts.
    pub fn set_kill_switch(
        &mut self,
        account_id: &str,
        engaged: bool,
        reason: &str,
        now_utc: DateTime<Utc>,
    ) -> Result<KillSwitchState, String> {
        let ts = now_utc.to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO account_runtime_flags (
                    account_id, kill_switch_active, kill_switch_reason, updated_at_utc
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(account_id) DO UPDATE SET
                    kill_switch_active = excluded.kill_switch_active,
                    kill_switch_reason = excluded.kill_switch_reason,
                    updated_at_utc = excluded.updated_at_utc",
                params![account_id, i64::from(engaged), reason, ts],
            )
            .map_err(|err| err.to_string())?;
        Ok(KillSwitchState {
            account_id: account_id.to_owned(),
            engaged,
            reason: reason.to_owned(),
            updated_at_utc: ts,
        })
    }

    /// Reads persisted kill-switch state (`engaged: false` when no flag row exists).
    pub fn get_kill_switch(&self, account_id: &str) -> Result<KillSwitchState, String> {
        let row = self
            .conn
            .query_row(
                "SELECT kill_switch_active, kill_switch_reason, updated_at_utc
                 FROM account_runtime_flags WHERE account_id = ?1",
                params![account_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| err.to_string())?;

        Ok(match row {
            Some((active, reason, updated_at_utc)) => KillSwitchState {
                account_id: account_id.to_owned(),
                engaged: active != 0,
                reason,
                updated_at_utc,
            },
            None => KillSwitchState {
                account_id: account_id.to_owned(),
                engaged: false,
                reason: String::new(),
                updated_at_utc: String::new(),
            },
        })
    }

    /// Inserts or updates a signal ticket row.
    pub fn upsert_ticket(&mut self, t: &StoredTicketRecord) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO signal_tickets (
                    id, account_id, strategy_id, symbol, direction, magic_number,
                    entry_price, stop_loss, take_profit, final_lot_size,
                    loss_per_lot_usd, actual_risk_usd, actual_risk_pct,
                    status, skip_reason, created_at_utc,
                    fees_usd, hold_duration_secs, correlation_group
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
                 ON CONFLICT(id) DO UPDATE SET
                    status = excluded.status,
                    skip_reason = excluded.skip_reason,
                    fees_usd = excluded.fees_usd,
                    hold_duration_secs = excluded.hold_duration_secs,
                    correlation_group = excluded.correlation_group",
                params![
                    t.id,
                    t.account_id,
                    t.strategy_id,
                    t.symbol,
                    t.direction,
                    t.magic_number,
                    t.entry_price,
                    t.stop_loss,
                    t.take_profit,
                    t.final_lot_size,
                    t.loss_per_lot_usd,
                    t.actual_risk_usd,
                    t.actual_risk_pct,
                    t.status,
                    t.skip_reason,
                    t.created_at_utc,
                    t.fees_usd,
                    t.hold_duration_secs,
                    t.correlation_group,
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Lists signal tickets newest-first.
    pub fn list_tickets(
        &self,
        account_id: Option<&str>,
    ) -> Result<Vec<StoredTicketRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, account_id, strategy_id, symbol, direction, magic_number,
                        entry_price, stop_loss, take_profit, final_lot_size,
                        loss_per_lot_usd, actual_risk_usd, actual_risk_pct,
                        status, skip_reason, created_at_utc,
                        fees_usd, hold_duration_secs, correlation_group
                 FROM signal_tickets
                 WHERE (?1 IS NULL OR account_id = ?1)
                 ORDER BY created_at_utc DESC
                 LIMIT 200",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![account_id], |r| {
                Ok(StoredTicketRecord {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    strategy_id: r.get(2)?,
                    symbol: r.get(3)?,
                    direction: r.get(4)?,
                    magic_number: r.get(5)?,
                    entry_price: r.get(6)?,
                    stop_loss: r.get(7)?,
                    take_profit: r.get(8)?,
                    final_lot_size: r.get(9)?,
                    loss_per_lot_usd: r.get(10)?,
                    actual_risk_usd: r.get(11)?,
                    actual_risk_pct: r.get(12)?,
                    status: r.get(13)?,
                    skip_reason: r.get(14)?,
                    created_at_utc: r.get(15)?,
                    fees_usd: r.get(16)?,
                    hold_duration_secs: r.get(17)?,
                    correlation_group: r.get(18)?,
                })
            })
            .map_err(|err| err.to_string())?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Updates a ticket's workflow status (`approved_manual`, `skipped`, `sent_demo`).
    pub fn update_ticket_status(
        &mut self,
        ticket_id: &str,
        status: &str,
        skip_reason: Option<&str>,
    ) -> Result<bool, String> {
        let changed = self
            .conn
            .execute(
                "UPDATE signal_tickets SET status = ?2, skip_reason = ?3 WHERE id = ?1",
                params![ticket_id, status, skip_reason],
            )
            .map_err(|err| err.to_string())?;
        Ok(changed > 0)
    }

    /// Returns `true` if a trade with `trade_id` has already been persisted (used for deal/fill dedup).
    pub fn trade_exists(&self, trade_id: &str) -> Result<bool, String> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM trades WHERE id = ?1 LIMIT 1",
                params![trade_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| err.to_string())?;
        Ok(found.is_some())
    }

    /// Counts trades executed for `(account_id, symbol)` on `now_utc`'s session trading date
    /// inside `profile`'s reset timezone, surviving server restarts.
    ///
    /// Uses `max(sent_tickets_today, closed_trades_today + open_positions_for_symbol)` so:
    /// - Sent entries survive restart even before closing.
    /// - Manually opened/closed broker deals also count toward the daily cap.
    /// - Rejected (`skipped`) tickets do NOT consume the daily allowance.
    pub fn count_trades_on_trading_date(
        &self,
        account_id: &str,
        symbol: &str,
        profile: &pg_core::PropFirmProfile,
        now_utc: chrono::DateTime<Utc>,
        open_positions_for_symbol: u32,
    ) -> Result<u32, String> {
        let target_date =
            pg_compliance::session_trading_date(profile, now_utc).map_err(|err| err.to_string())?;
        let sym_up = symbol.to_ascii_uppercase();

        let mut sent_tickets_today: u32 = 0;
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT created_at_utc
                     FROM signal_tickets
                     WHERE account_id = ?1
                       AND UPPER(symbol) = ?2
                       AND status IN ('sent_demo', 'sent_live', 'filled', 'approved_sent')",
                )
                .map_err(|err| err.to_string())?;
            let rows = stmt
                .query_map(params![account_id, sym_up], |r| r.get::<_, String>(0))
                .map_err(|err| err.to_string())?;
            for item in rows {
                let raw = item.map_err(|err| err.to_string())?;
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&raw) {
                    let utc = dt.with_timezone(&Utc);
                    if pg_compliance::session_trading_date(profile, utc).ok() == Some(target_date) {
                        sent_tickets_today = sent_tickets_today.saturating_add(1);
                    }
                }
            }
        }

        let mut closed_trades_today: u32 = 0;
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT COALESCE(closed_at_utc, opened_at_utc)
                     FROM trades
                     WHERE account_id = ?1
                       AND UPPER(symbol) = ?2",
                )
                .map_err(|err| err.to_string())?;
            let rows = stmt
                .query_map(params![account_id, sym_up], |r| r.get::<_, String>(0))
                .map_err(|err| err.to_string())?;
            for item in rows {
                let raw = item.map_err(|err| err.to_string())?;
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&raw) {
                    let utc = dt.with_timezone(&Utc);
                    if pg_compliance::session_trading_date(profile, utc).ok() == Some(target_date) {
                        closed_trades_today = closed_trades_today.saturating_add(1);
                    }
                }
            }
        }

        Ok(sent_tickets_today.max(closed_trades_today.saturating_add(open_positions_for_symbol)))
    }

    /// Inserts or updates a trade record.
    pub fn upsert_trade(&mut self, tr: &StoredTradeRecord) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO trades (
                    id, account_id, strategy_id, symbol, direction, magic_number,
                    lot_size, intended_entry, actual_fill, exit_price,
                    slippage_pips, spread_points, gross_pnl_usd, commission_usd,
                    swap_usd, net_pnl_usd, r_multiple, session, opened_at_utc, closed_at_utc,
                    fees_usd, hold_duration_secs, correlation_group
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)
                 ON CONFLICT(id) DO UPDATE SET
                    exit_price = excluded.exit_price,
                    gross_pnl_usd = excluded.gross_pnl_usd,
                    commission_usd = excluded.commission_usd,
                    swap_usd = excluded.swap_usd,
                    net_pnl_usd = excluded.net_pnl_usd,
                    r_multiple = excluded.r_multiple,
                    closed_at_utc = excluded.closed_at_utc,
                    fees_usd = excluded.fees_usd,
                    hold_duration_secs = excluded.hold_duration_secs,
                    correlation_group = excluded.correlation_group",
                params![
                    tr.id,
                    tr.account_id,
                    tr.strategy_id,
                    tr.symbol,
                    tr.direction,
                    tr.magic_number,
                    tr.lot_size,
                    tr.intended_entry,
                    tr.actual_fill,
                    tr.exit_price,
                    tr.slippage_pips,
                    tr.spread_points,
                    tr.gross_pnl_usd,
                    tr.commission_usd,
                    tr.swap_usd,
                    tr.net_pnl_usd,
                    tr.r_multiple,
                    tr.session,
                    tr.opened_at_utc,
                    tr.closed_at_utc,
                    tr.fees_usd,
                    tr.hold_duration_secs,
                    tr.correlation_group,
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Lists recent trades within `days` (if provided), newest-first.
    pub fn list_trades(
        &self,
        account_id: Option<&str>,
        days: Option<i64>,
    ) -> Result<Vec<StoredTradeRecord>, String> {
        let cutoff = days.and_then(|d| {
            let clamped = d.clamp(1, 3650);
            Duration::try_days(clamped)
                .and_then(|dur| Utc::now().checked_sub_signed(dur))
                .map(|ts| ts.to_rfc3339())
        });
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, account_id, strategy_id, symbol, direction, magic_number,
                        lot_size, intended_entry, actual_fill, exit_price,
                        slippage_pips, spread_points, gross_pnl_usd, commission_usd,
                        swap_usd, net_pnl_usd, r_multiple, session, opened_at_utc, closed_at_utc,
                        fees_usd, hold_duration_secs, correlation_group
                 FROM trades
                 WHERE (?1 IS NULL OR account_id = ?1)
                   AND (?2 IS NULL OR opened_at_utc >= ?2)
                 ORDER BY opened_at_utc DESC
                 LIMIT 500",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![account_id, cutoff], |r| {
                Ok(StoredTradeRecord {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    strategy_id: r.get(2)?,
                    symbol: r.get(3)?,
                    direction: r.get(4)?,
                    magic_number: r.get(5)?,
                    lot_size: r.get(6)?,
                    intended_entry: r.get(7)?,
                    actual_fill: r.get(8)?,
                    exit_price: r.get(9)?,
                    slippage_pips: r.get(10)?,
                    spread_points: r.get(11)?,
                    gross_pnl_usd: r.get(12)?,
                    commission_usd: r.get(13)?,
                    swap_usd: r.get(14)?,
                    net_pnl_usd: r.get(15)?,
                    r_multiple: r.get(16)?,
                    session: r.get(17)?,
                    opened_at_utc: r.get(18)?,
                    closed_at_utc: r.get(19)?,
                    fees_usd: r.get(20)?,
                    hold_duration_secs: r.get(21)?,
                    correlation_group: r.get(22)?,
                })
            })
            .map_err(|err| err.to_string())?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Computes exact Decimal attribution grouped by `pair | session | strategy | dow`.
    pub fn compute_attribution(
        &self,
        days: i64,
        group_by: &str,
    ) -> Result<Vec<AttributionBucketDto>, String> {
        let trades = self.list_trades(None, Some(days))?;
        let mut grouped: BTreeMap<String, Vec<&StoredTradeRecord>> = BTreeMap::new();
        for tr in &trades {
            let key = match group_by {
                "session" => tr.session.clone(),
                "strategy" => tr.strategy_id.clone(),
                "dow" => DateTime::parse_from_rfc3339(&tr.opened_at_utc)
                    .map(|dt| dt.format("%a").to_string())
                    .unwrap_or_else(|_| "unknown".to_owned()),
                _ => tr.symbol.clone(),
            };
            grouped.entry(key).or_default().push(tr);
        }

        let mut out = Vec::new();
        for (bucket, items) in grouped {
            let mut wins = 0usize;
            let mut gross_win = Decimal::ZERO;
            let mut gross_loss = Decimal::ZERO;
            let mut net_sum = Decimal::ZERO;
            let mut r_sum = Decimal::ZERO;
            for item in &items {
                let net = Decimal::from_str(&item.net_pnl_usd).unwrap_or(Decimal::ZERO);
                let r = Decimal::from_str(&item.r_multiple).unwrap_or(Decimal::ZERO);
                net_sum += net;
                r_sum += r;
                if net > Decimal::ZERO {
                    wins += 1;
                    gross_win += net;
                } else {
                    gross_loss += net.abs();
                }
            }
            let count = items.len();
            let pf = if gross_loss > Decimal::ZERO {
                (gross_win / gross_loss).round_dp(2)
            } else if gross_win > Decimal::ZERO {
                Decimal::from(99)
            } else {
                Decimal::ZERO
            };
            out.push(AttributionBucketDto {
                bucket,
                trades: count,
                win_rate: (Decimal::from(wins) / Decimal::from(count)).round_dp(4),
                profit_factor: pf,
                net_pnl_usd: round_money(net_sum),
                avg_r: (r_sum / Decimal::from(count)).round_dp(4),
            });
        }
        Ok(out)
    }

    /// Replaces the SQLite news calendar events and metadata atomically.
    pub fn save_news_events(
        &mut self,
        events: &[NewsEvent],
        updated_at_utc: DateTime<Utc>,
        source: &str,
    ) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM news_events", [])
            .map_err(|err| err.to_string())?;
        for ev in events {
            let impact = match ev.impact {
                NewsImpact::Low => "low",
                NewsImpact::Medium => "medium",
                NewsImpact::High => "high",
            };
            tx.execute(
                "INSERT INTO news_events (id, title, currency, impact, event_time_utc)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    ev.id,
                    ev.title,
                    format!("{:?}", ev.currency),
                    impact,
                    ev.event_time_utc.to_rfc3339()
                ],
            )
            .map_err(|err| err.to_string())?;
        }
        tx.execute(
            "INSERT INTO news_calendar_meta (id, updated_at_utc, source)
             VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET
                updated_at_utc = excluded.updated_at_utc,
                source = excluded.source",
            params![updated_at_utc.to_rfc3339(), source],
        )
        .map_err(|err| err.to_string())?;
        tx.commit().map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Loads calendar status from SQLite, failing closed on missing/stale metadata.
    pub fn load_news_status(
        &self,
        now_utc: DateTime<Utc>,
        max_age_hours: i64,
    ) -> NewsCalendarStatus {
        let meta: Option<String> = self
            .conn
            .query_row(
                "SELECT updated_at_utc FROM news_calendar_meta WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let Some(ts_str) = meta else {
            return NewsCalendarStatus::Unavailable;
        };
        let Ok(updated_at) = DateTime::parse_from_rfc3339(&ts_str).map(|dt| dt.with_timezone(&Utc))
        else {
            return NewsCalendarStatus::Unavailable;
        };
        if updated_at > now_utc + Duration::minutes(5) {
            return NewsCalendarStatus::Unavailable;
        }
        if now_utc.signed_duration_since(updated_at) > Duration::hours(max_age_hours.max(0)) {
            return NewsCalendarStatus::Stale {
                last_updated_utc: Some(updated_at),
            };
        }
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, title, currency, impact, event_time_utc FROM news_events ORDER BY event_time_utc",
        ) else {
            return NewsCalendarStatus::Unavailable;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        }) else {
            return NewsCalendarStatus::Unavailable;
        };
        let mut events = Vec::new();
        for row_res in rows {
            let Ok(item) = row_res else {
                return NewsCalendarStatus::Unavailable;
            };
            let Ok(currency) = serde_json::from_str::<Currency>(&format!("\"{}\"", item.2)) else {
                return NewsCalendarStatus::Unavailable;
            };
            let impact = match item.3.as_str() {
                "low" => NewsImpact::Low,
                "medium" => NewsImpact::Medium,
                "high" => NewsImpact::High,
                _ => return NewsCalendarStatus::Unavailable,
            };
            let Ok(dt) = DateTime::parse_from_rfc3339(&item.4).map(|d| d.with_timezone(&Utc))
            else {
                return NewsCalendarStatus::Unavailable;
            };
            events.push(NewsEvent {
                id: item.0,
                title: item.1,
                currency,
                impact,
                event_time_utc: dt,
            });
        }
        NewsCalendarStatus::Fresh {
            events,
            updated_at_utc: updated_at,
        }
    }

    /// Saves a backtest/walk-forward evaluation run JSON record.
    pub fn save_backtest_run(&mut self, run: &StoredBacktestRun) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO backtest_runs (
                    id, strategy_id, symbols_json, mode, demo_approved, result_json, created_at_utc
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    run.id,
                    run.strategy_id,
                    run.symbols_json,
                    run.mode,
                    i64::from(run.demo_approved),
                    run.result_json,
                    run.created_at_utc
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Lists recent persisted backtest runs newest-first.
    pub fn list_backtest_runs(&self, limit: usize) -> Result<Vec<StoredBacktestRun>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, strategy_id, symbols_json, mode, demo_approved, result_json, created_at_utc
                 FROM backtest_runs ORDER BY created_at_utc DESC LIMIT ?1",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(StoredBacktestRun {
                    id: r.get(0)?,
                    strategy_id: r.get(1)?,
                    symbols_json: r.get(2)?,
                    mode: r.get(3)?,
                    demo_approved: r.get::<_, i64>(4)? != 0,
                    result_json: r.get(5)?,
                    created_at_utc: r.get(6)?,
                })
            })
            .map_err(|err| err.to_string())?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Saves the latest bridge snapshot (`mt5`, `nt8`, or `sim`).
    pub fn save_bridge_snapshot(&mut self, snap: &BridgeSnapshotRecord) -> Result<(), String> {
        let bk = if snap.broker_kind.trim().is_empty() {
            "mt5"
        } else {
            snap.broker_kind.trim()
        };
        self.conn
            .execute(
                "INSERT INTO bridge_snapshots (
                    account_id, connected, last_heartbeat_utc, mt5_login, mt5_server,
                    trade_mode, balance, equity, server_tz, open_positions_json,
                    symbol_specs_json, broker_kind
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                 ON CONFLICT(account_id) DO UPDATE SET
                    connected = excluded.connected,
                    last_heartbeat_utc = excluded.last_heartbeat_utc,
                    mt5_login = excluded.mt5_login,
                    mt5_server = excluded.mt5_server,
                    trade_mode = excluded.trade_mode,
                    balance = excluded.balance,
                    equity = excluded.equity,
                    server_tz = excluded.server_tz,
                    open_positions_json = excluded.open_positions_json,
                    symbol_specs_json = excluded.symbol_specs_json,
                    broker_kind = excluded.broker_kind",
                params![
                    snap.account_id,
                    i64::from(snap.connected),
                    snap.last_heartbeat_utc,
                    snap.mt5_login,
                    snap.mt5_server,
                    snap.trade_mode,
                    snap.balance,
                    snap.equity,
                    snap.server_tz,
                    snap.open_positions_json,
                    snap.symbol_specs_json,
                    bk
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Loads the latest bridge snapshot for an account.
    pub fn load_bridge_snapshot(
        &self,
        account_id: &str,
    ) -> Result<Option<BridgeSnapshotRecord>, String> {
        self.conn
            .query_row(
                "SELECT account_id, connected, last_heartbeat_utc, mt5_login, mt5_server,
                        trade_mode, balance, equity, server_tz, open_positions_json,
                        symbol_specs_json, broker_kind
                 FROM bridge_snapshots WHERE account_id = ?1",
                params![account_id],
                |r| {
                    Ok(BridgeSnapshotRecord {
                        account_id: r.get(0)?,
                        connected: r.get::<_, i64>(1)? != 0,
                        last_heartbeat_utc: r.get(2)?,
                        mt5_login: r.get(3)?,
                        mt5_server: r.get(4)?,
                        trade_mode: r.get(5)?,
                        balance: r.get(6)?,
                        equity: r.get(7)?,
                        server_tz: r.get(8)?,
                        open_positions_json: r.get(9)?,
                        symbol_specs_json: r.get(10)?,
                        broker_kind: r.get(11)?,
                    })
                },
            )
            .optional()
            .map_err(|err| err.to_string())
    }

    /// Lists recent audit log events newest-first.
    pub fn list_audit_events(
        &self,
        account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<StoredAuditEvent>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, account_id, event_type, detail, created_at_utc
                 FROM audit_log
                 WHERE (?1 IS NULL OR account_id = ?1)
                 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![account_id, limit as i64], |r| {
                Ok(StoredAuditEvent {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    event_type: r.get(2)?,
                    detail: r.get(3)?,
                    created_at_utc: r.get(4)?,
                })
            })
            .map_err(|err| err.to_string())?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Upserts a strategy deployment row.
    pub fn upsert_deployment(&mut self, d: &DeploymentRecord) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO strategy_deployments (
                    account_id, strategy_id, symbol, status, risk_multiplier, updated_at_utc
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(account_id, strategy_id, symbol) DO UPDATE SET
                    status = excluded.status,
                    risk_multiplier = excluded.risk_multiplier,
                    updated_at_utc = excluded.updated_at_utc",
                params![
                    d.account_id,
                    d.strategy_id,
                    d.symbol,
                    d.status,
                    d.risk_multiplier,
                    d.updated_at_utc
                ],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Lists deployments for an account (or all accounts).
    pub fn list_deployments(
        &self,
        account_id: Option<&str>,
    ) -> Result<Vec<DeploymentRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT account_id, strategy_id, symbol, status, risk_multiplier, updated_at_utc
                 FROM strategy_deployments
                 WHERE (?1 IS NULL OR account_id = ?1)
                 ORDER BY account_id, strategy_id, symbol",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![account_id], |r| {
                Ok(DeploymentRecord {
                    account_id: r.get(0)?,
                    strategy_id: r.get(1)?,
                    symbol: r.get(2)?,
                    status: r.get(3)?,
                    risk_multiplier: r.get(4)?,
                    updated_at_utc: r.get(5)?,
                })
            })
            .map_err(|err| err.to_string())?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|err| err.to_string())?);
        }
        Ok(out)
    }

    /// Convenience helper logging an operator audit event.
    pub fn log_audit_now(
        &mut self,
        account_id: &str,
        event_type: &str,
        detail: &str,
    ) -> Result<(), String> {
        use pg_engine::StateStore;
        self.append_audit(AuditEvent {
            account_id: account_id.to_owned(),
            event_type: event_type.to_owned(),
            detail: detail.to_owned(),
            created_at_utc: Utc::now(),
        })
    }
}
