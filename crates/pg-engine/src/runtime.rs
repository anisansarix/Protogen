//! Multi-symbol live bridge runtime wrapping [`AccountOrchestrator`] and
//! [`pg_mt5_bridge::BridgeClient`] with strict fail-closed lifecycle semantics:
//!
//! 1. Handshake (login + server + DEMO interlock)
//! 2. Reconcile open positions & deals BEFORE any bar evaluation
//! 3. Fetch live broker specs & convert raw broker-local bars per-bar to UTC
//! 4. Drain unsolicited ticks/heartbeats and route `EngineOrderAction` commands
//! 5. Clear `reconciled = false` immediately on disconnect or unprotected position

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_core::{LiveSymbolSpec, PropFirmProfile};
use pg_data::{Timeframe, UtcBar};
use pg_mt5_bridge::{
    convert_broker_bars_to_utc, reconcile_startup_state, verify_handshake_binding, BridgeClient,
    BridgeCommand, BridgeError, BridgeEvent, BrokerDeal, BrokerPosition, HandshakeAck,
    HandshakePolicy, RawBrokerBar, ReconciliationReport, ReconciliationSnapshot,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::orchestrator::{AccountOrchestrator, EngineError};
use crate::persistence::{AuditEvent, StateStore};
use crate::port::InFlightOrder;

/// Configuration binding one live runtime session to one MT5 account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Internal ProtoGen account identifier.
    pub account_id: String,
    /// Expected MT5 account login.
    pub expected_login: i64,
    /// Expected MT5 broker server name.
    pub expected_server: String,
    /// Hard DEMO account interlock.
    pub require_demo: bool,
    /// Explicit IANA broker server timezone (e.g., `"Europe/Athens"`).
    pub server_tz: String,
    /// Subscribed broker symbols.
    pub symbols: Vec<String>,
    /// Closed deal history lookback days for reconciliation.
    pub reconcile_lookback_days: u32,
    /// Optional per-install secret required during MT5 handshake.
    #[serde(default)]
    pub auth_token: Option<String>,
}

/// Live telemetry snapshot maintained by [`LiveRuntime`] for UI & bridge monitoring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveTelemetry {
    /// `true` strictly while connected and reconciled.
    pub connected: bool,
    /// Last received heartbeat UTC timestamp.
    pub last_heartbeat_utc: Option<DateTime<Utc>>,
    /// Latest broker balance USD.
    pub balance: Decimal,
    /// Latest broker equity USD.
    pub equity: Decimal,
    /// Live broker symbol specs keyed by uppercase symbol.
    pub specs: BTreeMap<String, LiveSymbolSpec>,
    /// Latest open positions snapshot from reconciliation.
    pub open_positions: Vec<BrokerPosition>,
    /// Whether DEMO mode was verified by handshake.
    pub is_demo: bool,
}

/// Coordinates live MT5 bridge lifecycle for one [`AccountOrchestrator`].
pub struct LiveRuntime {
    /// Immutable runtime binding config.
    pub config: RuntimeConfig,
    /// Underlying safety & compliance orchestrator.
    pub orchestrator: AccountOrchestrator,
    /// Latest telemetry snapshot.
    pub telemetry: LiveTelemetry,
    /// Normalized UTC bar cache keyed by `(SYMBOL, Timeframe)`.
    pub bars: BTreeMap<(String, Timeframe), Vec<UtcBar>>,
    /// UTC timestamp of the last successful broker state reconciliation.
    pub last_reconcile_utc: Option<DateTime<Utc>>,
    /// Closing deals returned by the most recent `reconcile_state` snapshot.
    pub last_deals: Vec<BrokerDeal>,
    /// Accepted entry orders awaiting confirmation in broker position/deal snapshots.
    pub in_flight_orders: BTreeMap<String, InFlightOrder>,
}

impl LiveRuntime {
    /// Bootstraps a new disconnected [`LiveRuntime`] from persisted state.
    pub fn bootstrap<S: StateStore>(
        config: RuntimeConfig,
        profile: PropFirmProfile,
        store: &mut S,
        now_utc: DateTime<Utc>,
    ) -> Result<Self, EngineError> {
        let initial_balance = profile.initial_balance;
        let orchestrator =
            AccountOrchestrator::bootstrap(&config.account_id, profile, store, now_utc)?;
        Ok(Self {
            config,
            orchestrator,
            telemetry: LiveTelemetry {
                connected: false,
                last_heartbeat_utc: None,
                balance: initial_balance,
                equity: initial_balance,
                specs: BTreeMap::new(),
                open_positions: Vec::new(),
                is_demo: false,
            },
            bars: BTreeMap::new(),
            last_reconcile_utc: None,
            last_deals: Vec::new(),
            in_flight_orders: BTreeMap::new(),
        })
    }

    /// Marks an accepted entry order in flight for `symbol` so slow position updates cannot stack duplicates.
    pub fn mark_order_in_flight(
        &mut self,
        symbol: &str,
        idempotency_key: String,
        magic_number: u64,
        broker_order_id: Option<String>,
        now_utc: DateTime<Utc>,
    ) {
        let sym_up = symbol.to_ascii_uppercase();
        self.in_flight_orders.insert(
            sym_up.clone(),
            InFlightOrder {
                idempotency_key,
                symbol: sym_up,
                tag: magic_number.to_string(),
                broker_order_id,
                submitted_at_utc: now_utc,
            },
        );
    }

    /// Removes an in-flight order entry (e.g., on explicit broker rejection).
    pub fn clear_in_flight(&mut self, symbol: &str) {
        self.in_flight_orders.remove(&symbol.to_ascii_uppercase());
    }

    /// Returns `true` when `symbol` has an unconfirmed in-flight entry order.
    #[must_use]
    pub fn is_symbol_in_flight(&self, symbol: &str) -> bool {
        self.in_flight_orders
            .contains_key(&symbol.to_ascii_uppercase())
    }

    /// Refreshes positions, deals, balance, and equity directly from MT5 (`reconcile_state`).
    ///
    /// On failure, marks `orchestrator.broker_state_error = Some(...)` so NEW entries are
    /// blocked fail-closed while protective exits remain unblocked.
    pub fn refresh_broker_state<S: StateStore>(
        &mut self,
        client: &mut BridgeClient,
        store: &mut S,
        now_utc: DateTime<Utc>,
        emit_audit_always: bool,
    ) -> Result<ReconciliationReport, EngineError> {
        let rec_resp = match client.call(BridgeCommand::ReconcileState {
            lookback_days: self.config.reconcile_lookback_days,
        }) {
            Ok(resp) => resp,
            Err(err) => {
                self.orchestrator.broker_state_error = Some(err.to_string());
                return Err(EngineError::Bridge(err));
            }
        };
        if !rec_resp.ok {
            let reason = rec_resp
                .error
                .unwrap_or_else(|| "reconcile_state failed".to_owned());
            self.orchestrator.broker_state_error = Some(reason.clone());
            return Err(EngineError::Bridge(BridgeError::InvalidFrame { reason }));
        }
        let rec_data = rec_resp.data.unwrap_or_default();
        let positions: Vec<BrokerPosition> = match rec_data
            .get("positions")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
        {
            Ok(Some(v)) => v,
            Ok(None) => Vec::new(),
            Err(err) => {
                let reason = format!("invalid positions payload: {err}");
                self.orchestrator.broker_state_error = Some(reason.clone());
                return Err(EngineError::Bridge(BridgeError::InvalidFrame { reason }));
            }
        };
        let deals: Vec<BrokerDeal> = match rec_data
            .get("deals")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
        {
            Ok(Some(v)) => v,
            Ok(None) => Vec::new(),
            Err(err) => {
                let reason = format!("invalid deals payload: {err}");
                self.orchestrator.broker_state_error = Some(reason.clone());
                return Err(EngineError::Bridge(BridgeError::InvalidFrame { reason }));
            }
        };

        let parse_opt_dec = |k: &str| {
            rec_data.get(k).and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<Decimal>().ok())
                    .or_else(|| v.to_string().parse::<Decimal>().ok())
            })
        };
        if let Some(bal) = parse_opt_dec("balance") {
            self.telemetry.balance = bal;
        }
        if let Some(eq) = parse_opt_dec("equity") {
            self.telemetry.equity = eq;
        }
        let server_time_raw = rec_data
            .get("server_time_raw")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();

        let snapshot = ReconciliationSnapshot {
            balance: self.telemetry.balance,
            equity: self.telemetry.equity,
            positions: positions.clone(),
            deals: deals.clone(),
            server_time_raw,
        };
        let report = reconcile_startup_state(&snapshot);
        let prev_count = self.telemetry.open_positions.len();
        let prev_reconciled = self.orchestrator.reconciled;
        self.telemetry.open_positions = positions;
        self.last_deals = deals.clone();
        self.last_reconcile_utc = Some(now_utc);
        self.orchestrator.broker_state_error = None;

        // Clear in-flight entries once reflected in broker positions or closing deals.
        self.in_flight_orders.retain(|sym_up, pending| {
            let magic = pending.tag.parse::<u64>().ok();
            let in_positions = self.telemetry.open_positions.iter().any(|p| {
                p.symbol.eq_ignore_ascii_case(sym_up)
                    && (magic.is_none()
                        || magic == Some(p.magic_number)
                        || pending.broker_order_id.as_deref() == Some(&p.ticket.to_string()))
            });
            let in_deals = pending.broker_order_id.as_deref().is_some_and(|oid| {
                deals
                    .iter()
                    .any(|d| d.position_id.to_string() == oid || d.deal_ticket.to_string() == oid)
            });
            !(in_positions || in_deals)
        });

        let state_changed = emit_audit_always
            || prev_reconciled != report.safe_to_resume_entries
            || prev_count != self.telemetry.open_positions.len();
        if state_changed {
            self.orchestrator
                .apply_reconciliation(&report, store, now_utc)?;
        } else {
            self.orchestrator.reconciled = report.safe_to_resume_entries;
        }
        Ok(report)
    }

    /// Executes the mandatory startup sequence: `handshake` -> `reconcile_state` ->
    /// `get_symbol_spec` -> `fetch_bars` (converted per-bar to UTC via `server_tz`).
    pub fn connect_and_reconcile<S: StateStore>(
        &mut self,
        client: &mut BridgeClient,
        store: &mut S,
        now_utc: DateTime<Utc>,
        bar_count: u32,
    ) -> Result<ReconciliationReport, EngineError> {
        // 1. Handshake & DEMO interlock check.
        let hs_resp = client.call(BridgeCommand::Handshake {
            expected_login: self.config.expected_login,
            expected_server: self.config.expected_server.clone(),
            require_demo: self.config.require_demo,
            auth_token: self.config.auth_token.clone().unwrap_or_default(),
        })?;
        if !hs_resp.ok {
            return Err(EngineError::Bridge(BridgeError::InvalidFrame {
                reason: hs_resp
                    .error
                    .unwrap_or_else(|| "handshake rejected".to_owned()),
            }));
        }
        let ack: HandshakeAck =
            serde_json::from_value(hs_resp.data.unwrap_or_default()).map_err(|err| {
                EngineError::Bridge(BridgeError::InvalidFrame {
                    reason: format!("invalid handshake ack: {err}"),
                })
            })?;
        verify_handshake_binding(
            &HandshakePolicy {
                expected_login: self.config.expected_login,
                expected_server: self.config.expected_server.clone(),
                require_demo: self.config.require_demo,
                auth_token: self.config.auth_token.clone(),
            },
            &ack,
        )?;
        self.telemetry.is_demo = ack.is_demo;
        self.telemetry.balance = ack.balance;
        self.telemetry.equity = ack.equity;

        // 2. Startup reconciliation BEFORE any bar evaluation.
        self.in_flight_orders.clear();
        let report = self.refresh_broker_state(client, store, now_utc, true)?;
        self.telemetry.connected = true;
        self.telemetry.last_heartbeat_utc = Some(now_utc);

        // 3. Fetch live broker specs & historical bars converted per-bar to UTC.
        for sym in &self.config.symbols.clone() {
            let sym_up = sym.to_ascii_uppercase();
            let _ = self.refresh_symbol_spec(client, &sym_up);

            if bar_count > 0 {
                for tf in [Timeframe::M15, Timeframe::H1] {
                    let bars_resp = client.call(BridgeCommand::FetchBars {
                        symbol: sym_up.clone(),
                        timeframe: tf.as_str().to_owned(),
                        count: bar_count,
                    })?;
                    if bars_resp.ok {
                        if let Some(data) = bars_resp.data {
                            let raw_bars: Vec<RawBrokerBar> = data
                                .get("bars")
                                .cloned()
                                .map(serde_json::from_value)
                                .transpose()
                                .map_err(|err| {
                                    EngineError::Bridge(BridgeError::InvalidFrame {
                                        reason: format!("invalid bars payload: {err}"),
                                    })
                                })?
                                .unwrap_or_default();
                            let converted =
                                convert_broker_bars_to_utc(&raw_bars, &self.config.server_tz)?;
                            let utc_bars: Vec<UtcBar> = converted
                                .into_iter()
                                .map(|b| {
                                    UtcBar::new(
                                        sym_up.clone(),
                                        tf,
                                        b.timestamp_utc,
                                        b.open,
                                        b.high,
                                        b.low,
                                        b.close,
                                        b.tick_volume,
                                        b.spread_points,
                                    )
                                })
                                .collect();
                            self.bars.insert((sym_up.clone(), tf), utc_bars);
                        }
                    }
                }
            }
        }

        Ok(report)
    }

    /// Fetches and stores a fresh broker symbol spec using the broker's quote timestamp
    /// (never local request time). Fails closed on invalid/missing/DST-ambiguous timestamps.
    pub fn refresh_symbol_spec(
        &mut self,
        client: &mut BridgeClient,
        symbol: &str,
    ) -> Result<LiveSymbolSpec, EngineError> {
        let sym_up = symbol.to_ascii_uppercase();
        let spec_resp = client.call(BridgeCommand::GetSymbolSpec {
            symbol: sym_up.clone(),
        })?;
        if !spec_resp.ok {
            return Err(EngineError::Bridge(BridgeError::InvalidFrame {
                reason: spec_resp
                    .error
                    .unwrap_or_else(|| format!("get_symbol_spec failed for {sym_up}")),
            }));
        }
        let data = spec_resp.data.ok_or_else(|| {
            EngineError::Bridge(BridgeError::InvalidFrame {
                reason: format!("missing get_symbol_spec payload for {sym_up}"),
            })
        })?;
        let spec = parse_live_symbol_spec(&data, &self.config.server_tz).ok_or_else(|| {
            EngineError::Bridge(BridgeError::InvalidFrame {
                reason: format!("invalid get_symbol_spec payload/timestamp for {sym_up}"),
            })
        })?;
        self.telemetry.specs.insert(sym_up, spec.clone());
        Ok(spec)
    }

    /// Processes unsolicited [`BridgeEvent`]s drained from [`BridgeClient`],
    /// updating live quotes using the broker's own quote timestamp (never `now_utc`).
    pub fn apply_events(&mut self, events: &[BridgeEvent], now_utc: DateTime<Utc>) {
        let tz = pg_core::parse_tz(&self.config.server_tz).ok();
        for ev in events {
            match ev {
                BridgeEvent::Heartbeat {
                    balance, equity, ..
                } => {
                    self.telemetry.balance = *balance;
                    self.telemetry.equity = *equity;
                    self.telemetry.last_heartbeat_utc = Some(now_utc);
                }
                BridgeEvent::Tick {
                    symbol,
                    bid,
                    ask,
                    server_time_raw,
                    ..
                } => {
                    let Some(server_tz) = tz else {
                        continue;
                    };
                    let Ok(naive) = parse_broker_naive(server_time_raw) else {
                        continue;
                    };
                    let Ok(quote_utc) = pg_core::broker_local_to_utc(naive, server_tz) else {
                        continue;
                    };
                    let sym_up = symbol.to_ascii_uppercase();
                    if let Some(spec) = self.telemetry.specs.get_mut(&sym_up) {
                        // Never overwrite a newer quote timestamp with an older tick.
                        if quote_utc >= spec.updated_at_utc {
                            spec.bid = *bid;
                            spec.ask = *ask;
                            spec.updated_at_utc = quote_utc;
                        }
                    }
                }
            }
        }
    }

    /// Marks the bridge disconnected and fails closed (`reconciled = false`).
    pub fn on_disconnect<S: StateStore>(
        &mut self,
        reason: &str,
        store: &mut S,
        now_utc: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.telemetry.connected = false;
        self.orchestrator.reconciled = false;
        store
            .append_audit(AuditEvent {
                account_id: self.config.account_id.clone(),
                event_type: "bridge_disconnected".to_owned(),
                detail: reason.to_owned(),
                created_at_utc: now_utc,
            })
            .map_err(EngineError::Persistence)?;
        Ok(())
    }
}

/// Parses a `get_symbol_spec` JSON payload returned by either `ProtoGenBridge.mq5`
/// (`quote_time_raw` / `server_time_raw` in broker-local time) or mock peers (`updated_at_utc`).
/// Fails closed on missing, malformed, or DST-ambiguous/nonexistent timestamps.
fn parse_live_symbol_spec(data: &serde_json::Value, server_tz: &str) -> Option<LiveSymbolSpec> {
    if let Ok(direct) = serde_json::from_value::<LiveSymbolSpec>(data.clone()) {
        return Some(direct);
    }
    let get_str = |k: &str| data.get(k).and_then(serde_json::Value::as_str);
    let parse_dec = |k: &str| get_str(k)?.parse::<Decimal>().ok();
    let raw_ts = get_str("quote_time_raw").or_else(|| get_str("server_time_raw"))?;
    if raw_ts.trim().is_empty() {
        return None;
    }
    let naive = parse_broker_naive(raw_ts).ok()?;
    let tz = pg_core::parse_tz(server_tz).ok()?;
    let updated_at_utc = pg_core::broker_local_to_utc(naive, tz).ok()?;

    Some(LiveSymbolSpec {
        symbol: get_str("symbol")?.to_ascii_uppercase(),
        tick_size: parse_dec("tick_size")?,
        tick_value: parse_dec("tick_value")?,
        contract_size: parse_dec("contract_size")?,
        volume_min: parse_dec("volume_min")?,
        volume_max: parse_dec("volume_max")?,
        volume_step: parse_dec("volume_step")?,
        stops_level_points: u32::try_from(data.get("stops_level_points")?.as_u64()?).ok()?,
        digits: u8::try_from(data.get("digits")?.as_u64()?).ok()?,
        bid: parse_dec("bid")?,
        ask: parse_dec("ask")?,
        updated_at_utc,
    })
}

use pg_mt5_bridge::parse_broker_naive;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    use chrono::TimeZone;
    use pg_core::Direction;
    use pg_mt5_bridge::{encode_frame, BridgeRequest, BridgeResponse, SCHEMA_VERSION};

    use super::*;
    use crate::persistence::InMemoryStateStore;

    fn load_fp() -> PropFirmProfile {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        PropFirmProfile::from_toml_file(&p).unwrap()
    }

    fn spawn_mock_ea(positions_json: serde_json::Value) -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).unwrap_or(0);
                if n == 0 {
                    break;
                }
                let req: BridgeRequest = pg_mt5_bridge::decode_frame(line.as_bytes()).unwrap();
                let data = match req.cmd {
                    BridgeCommand::Handshake { .. } => serde_json::json!({
                        "account_login": 90241855,
                        "account_server": "FundingPips-Demo",
                        "is_demo": true,
                        "currency": "USD",
                        "balance": "25000.00",
                        "equity": "25000.00",
                        "server_time_raw": "2026-06-15T12:00:00"
                    }),
                    BridgeCommand::ReconcileState { .. } => serde_json::json!({
                        "positions": positions_json,
                        "deals": []
                    }),
                    BridgeCommand::GetSymbolSpec { symbol } => serde_json::json!({
                        "symbol": symbol,
                        "tick_size": "0.00001",
                        "tick_value": "1.00",
                        "contract_size": "100000",
                        "volume_min": "0.01",
                        "volume_max": "100.00",
                        "volume_step": "0.01",
                        "stops_level_points": 20,
                        "digits": 5,
                        "bid": "1.08500",
                        "ask": "1.08504",
                        "updated_at_utc": "2026-06-15T09:00:00Z"
                    }),
                    BridgeCommand::FetchBars { .. } => serde_json::json!({
                        "bars": [{
                            "broker_time_raw": "2026-06-15T12:00:00",
                            "open": "1.08500",
                            "high": "1.08600",
                            "low": "1.08450",
                            "close": "1.08550",
                            "tick_volume": 120,
                            "spread_points": 4
                        }]
                    }),
                    _ => serde_json::json!({}),
                };
                let resp = BridgeResponse {
                    kind: "response".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    request_id: req.request_id,
                    ok: true,
                    data: Some(data),
                    error: None,
                };
                stream.write_all(&encode_frame(&resp).unwrap()).unwrap();
                stream.flush().unwrap();
            }
        });
        (port, handle)
    }

    #[test]
    fn full_mock_ea_handshake_reconcile_and_disconnect_flow() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let (port, handle) = spawn_mock_ea(serde_json::json!([]));
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut client = BridgeClient::from_stream(stream, Duration::from_secs(2)).unwrap();
        let mut store = InMemoryStateStore::new();
        let cfg = RuntimeConfig {
            account_id: "fp_demo".to_owned(),
            expected_login: 90241855,
            expected_server: "FundingPips-Demo".to_owned(),
            require_demo: true,
            server_tz: "Europe/Athens".to_owned(),
            symbols: vec!["EURUSD".to_owned()],
            reconcile_lookback_days: 7,
            auth_token: None,
        };
        let mut rt = LiveRuntime::bootstrap(cfg, load_fp(), &mut store, now).unwrap();
        let report = rt
            .connect_and_reconcile(&mut client, &mut store, now, 10)
            .unwrap();
        assert!(report.safe_to_resume_entries);
        assert!(rt.orchestrator.reconciled);
        assert!(rt.telemetry.is_demo);
        assert!(rt.telemetry.specs.contains_key("EURUSD"));
        // Europe/Athens summer (EEST = UTC+3): 12:00:00 -> 09:00:00Z
        let m15 = rt.bars.get(&("EURUSD".to_owned(), Timeframe::M15)).unwrap();
        assert_eq!(m15[0].open_time_utc, now);

        rt.on_disconnect("socket closed", &mut store, now).unwrap();
        assert!(!rt.orchestrator.reconciled);
        assert!(!rt.telemetry.connected);

        drop(client);
        handle.join().unwrap();
    }

    #[test]
    fn unprotected_live_position_halts_entries() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let unprotected = serde_json::json!([{
            "ticket": 42,
            "symbol": "EURUSD",
            "direction": Direction::Long,
            "magic_number": 999111,
            "volume": "0.10",
            "open_price": "1.08500",
            "stop_loss": "0",
            "take_profit": "0",
            "profit": "0",
            "swap": "0"
        }]);
        let (port, handle) = spawn_mock_ea(unprotected);
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut client = BridgeClient::from_stream(stream, Duration::from_secs(2)).unwrap();
        let mut store = InMemoryStateStore::new();
        let cfg = RuntimeConfig {
            account_id: "fp_demo".to_owned(),
            expected_login: 90241855,
            expected_server: "FundingPips-Demo".to_owned(),
            require_demo: true,
            server_tz: "Europe/Athens".to_owned(),
            symbols: vec!["EURUSD".to_owned()],
            reconcile_lookback_days: 7,
            auth_token: None,
        };
        let mut rt = LiveRuntime::bootstrap(cfg, load_fp(), &mut store, now).unwrap();
        let report = rt
            .connect_and_reconcile(&mut client, &mut store, now, 0)
            .unwrap();
        assert!(!report.safe_to_resume_entries);
        assert!(!rt.orchestrator.reconciled);

        drop(client);
        handle.join().unwrap();
    }
}
