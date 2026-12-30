//! Background NinjaTrader 8 (`--broker nt8`) and deterministic simulation replay
//! (`--broker sim`) runner embedded in `pg-server`.
//!
//! Safety invariants enforced unconditionally:
//! - Loopback TCP only (`127.0.0.1`), validated via [`pg_nt8_bridge::verify_loopback_host`].
//! - Default `require_sim = true` interlock; non-sim accounts refused unless explicit
//!   `allow_live_account = true` is opted in.
//! - Reconciles live positions (including manual) & fills BEFORE evaluating any closed bar.
//! - Hydrates and updates [`CrossAccountCoordinator`] + SQLite `shared_open_positions`.
//! - 1-second wall-clock timer tick fires [`AccountOrchestrator::on_timer_tick`] so
//!   `16:40 ET` auto-flat, soft-DLL flatten, and deferred `10s` exits execute even with
//!   zero bar closes.
//! - Records fills (`hold_duration_secs`, `net_pnl_usd`, `fees_usd`, `correlation_group`)
//!   atomically in SQLite.
//! - Fails closed on disconnect, unprotected position, or DB error (`reconciled = false`,
//!   marks sibling stale in `CrossAccountCoordinator`, logs audit event, emits WS update).

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};
use pg_compliance::DEFAULT_MAX_NEWS_AGE_HOURS;
use pg_core::{BrokerKind, Currency, Direction, FuturesInstrumentConfig, OpenPosition};
use pg_data::Timeframe;
use pg_engine::{
    AccountOrchestrator, CrossAccountCoordinator, EngineOrderAction, ExecutionEvent, ExecutionPort,
    FuturesBarStepInput, InFlightOrder, Nt8ExecutionAdapter, PortBrokerFill, PortBrokerPosition,
    SimExecutionPort, SimPortConfig, StateStore,
};
use pg_nt8_bridge::{verify_loopback_host, Nt8BridgeClient, Nt8HandshakePolicy};
use pg_risk::compute_open_position_risk_pct;
use pg_strategy::{FuturesStrategy, PositionSyncState};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::routes::quant::build_builtin_futures_strategy;
use crate::state::AppState;
use crate::store_v2::{BridgeSnapshotRecord, StoredTicketRecord, StoredTradeRecord};

const MAX_BROKER_STATE_AGE_SECS: i64 = 30;

/// Launch options for the embedded NT8 / Sim futures bridge loop.
#[derive(Debug, Clone)]
pub struct Nt8RunnerConfig {
    /// Loopback host of `ProtoGenNt8Bridge.cs` listener (must be `"127.0.0.1"`).
    pub host: String,
    /// Loopback TCP port of `ProtoGenNt8Bridge.cs` listener (default `5559`).
    pub port: u16,
    /// ProtoGen account ID stored in SQLite.
    pub account_id: String,
    /// Explicit NinjaTrader 8 account name (e.g., `"Sim101"`).
    pub nt8_account: String,
    /// When `true` (default), enforces SIM-only handshake interlock.
    pub require_sim: bool,
    /// Explicit operator opt-in required to disable `require_sim`.
    pub allow_live_account: bool,
    /// Session IANA timezone (default `"America/New_York"`).
    pub server_tz: String,
    /// Explicit futures contracts subscribed (e.g., `["MESM26", "MGCM26"]`).
    pub contracts: Vec<String>,
    /// Built-in futures strategy ID (`ny_orb_trend`, `vwap_prevday_fade`, `gold_ny_pullback`).
    pub strategy_id: String,
    /// Primary execution timeframe (`"M5"` or `"M15"`).
    pub timeframe: String,
    /// Per-entry contract cap before scaling-tier narrowing.
    pub max_contracts_cap: u32,
    /// Minimum broker stop distance in ticks.
    pub stops_level_ticks: u32,
    /// Wall-clock poll/timer interval in milliseconds (default `1000`).
    pub poll_interval_ms: u64,
    /// Optional per-install secret required during NT8 handshake (always set by `pg-server`).
    pub auth_token: Option<String>,
}

impl Nt8RunnerConfig {
    /// Validates host loopback and SIM interlock policy before spawning a bridge loop.
    pub fn validate(&self) -> Result<(), String> {
        verify_loopback_host(&self.host).map_err(|e| e.to_string())?;
        if self.account_id.trim().is_empty() {
            return Err("account_id must not be empty".to_owned());
        }
        if !self.require_sim && !self.allow_live_account {
            return Err(
                "refusing non-sim NT8 account without explicit --allow-live-account".to_owned(),
            );
        }
        if self.contracts.is_empty() {
            return Err("at least one contract symbol must be specified".to_owned());
        }
        Ok(())
    }

    /// Builds the [`Nt8HandshakePolicy`] honoring `require_sim` + `allow_live_account`.
    #[must_use]
    pub fn handshake_policy(&self) -> Nt8HandshakePolicy {
        Nt8HandshakePolicy {
            expected_account: self.nt8_account.clone(),
            require_sim: self.require_sim || !self.allow_live_account,
            auth_token: self.auth_token.clone(),
        }
    }
}

/// Spawns the live NT8 bridge loop on a dedicated thread connected to `127.0.0.1:<port>`.
pub fn spawn_nt8_bridge_loop(state: AppState, cfg: Nt8RunnerConfig) -> Result<(), String> {
    cfg.validate()?;
    let stop_flag = Arc::new(AtomicBool::new(false));
    let _ = thread::Builder::new()
        .name("pg-nt8-bridge".to_owned())
        .spawn(move || {
            let addr = format!("{}:{}", cfg.host, cfg.port);
            let mut coordinator = CrossAccountCoordinator::new(30);
            loop {
                eprintln!(
                    "[nt8] connecting to {addr} | account={} | require_sim={} | strategy={} | contracts={:?}",
                    cfg.nt8_account,
                    cfg.require_sim && !cfg.allow_live_account,
                    cfg.strategy_id,
                    cfg.contracts
                );
                let stream = match TcpStream::connect(&addr) {
                    Ok(s) => s,
                    Err(err) => {
                        eprintln!("[nt8] connect failed ({addr}): {err}");
                        mark_nt8_disconnected(
                            &state,
                            &cfg.account_id,
                            "nt8",
                            &mut coordinator,
                            &format!("connect failed: {err}"),
                        );
                        thread::sleep(Duration::from_secs(3));
                        continue;
                    }
                };
                let client = match Nt8BridgeClient::from_stream(stream, Duration::from_secs(8)) {
                    Ok(c) => c,
                    Err(err) => {
                        eprintln!("[nt8] client setup failed: {err}");
                        mark_nt8_disconnected(
                            &state,
                            &cfg.account_id,
                            "nt8",
                            &mut coordinator,
                            &format!("client setup failed: {err}"),
                        );
                        thread::sleep(Duration::from_secs(3));
                        continue;
                    }
                };
                let mut port = Nt8ExecutionAdapter::new(
                    client,
                    cfg.handshake_policy(),
                    &cfg.server_tz,
                    7,
                    Utc::now(),
                );
                port.set_min_stop_ticks(cfg.stops_level_ticks);
                if let Err(err) = run_nt8_port_session(
                    &state,
                    &cfg,
                    &mut port,
                    &mut coordinator,
                    Some(&stop_flag),
                ) {
                    eprintln!("[nt8] session ended: {err}");
                    mark_nt8_disconnected(
                        &state,
                        &cfg.account_id,
                        "nt8",
                        &mut coordinator,
                        &err,
                    );
                }
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_secs(3));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Spawns an in-process deterministic [`SimExecutionPort`] replay loop for UI/API testing.
pub fn spawn_sim_replay_loop(state: AppState, cfg: Nt8RunnerConfig) -> Result<(), String> {
    cfg.validate()?;
    let stop_flag = Arc::new(AtomicBool::new(false));
    let _ = thread::Builder::new()
        .name("pg-sim-replay".to_owned())
        .spawn(move || {
            let profile_res = load_account_profile(&state, &cfg.account_id);
            let (initial_balance, flat_window) = match profile_res {
                Ok(profile) => (profile.initial_balance, profile.session_flat_window),
                Err(err) => {
                    eprintln!("[sim] failed to load account/profile: {err}");
                    return;
                }
            };
            let mut port = SimExecutionPort::new(SimPortConfig {
                account_name: if cfg.nt8_account.trim().is_empty() {
                    "SimReplay".to_owned()
                } else {
                    cfg.nt8_account.clone()
                },
                server_tz: cfg.server_tz.clone(),
                initial_balance,
                session_flat_window: flat_window,
                slippage_ticks_per_side: dec!(1),
            });
            for contract in &cfg.contracts {
                if let Ok(inst) = load_futures_instrument(&state, contract) {
                    port.register_futures_instrument(contract, inst);
                }
            }
            let mut coordinator = CrossAccountCoordinator::new(30);
            if let Err(err) =
                run_nt8_port_session(&state, &cfg, &mut port, &mut coordinator, Some(&stop_flag))
            {
                eprintln!("[sim] session ended: {err}");
                mark_nt8_disconnected(&state, &cfg.account_id, "sim", &mut coordinator, &err);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Runs one connected execution session against any [`ExecutionPort`] (`Nt8ExecutionAdapter`
/// or `SimExecutionPort`). Exposed publicly for deterministic integration testing.
pub fn run_nt8_port_session<P: ExecutionPort>(
    state: &AppState,
    cfg: &Nt8RunnerConfig,
    port: &mut P,
    coordinator: &mut CrossAccountCoordinator,
    stop_flag: Option<&AtomicBool>,
) -> Result<(), String> {
    let broker_kind_str = match port.broker_kind() {
        BrokerKind::Nt8 => "nt8",
        BrokerKind::Sim => "sim",
        BrokerKind::Mt5 => "mt5",
    };
    let profile = load_account_profile(state, &cfg.account_id)?;
    let now_init = Utc::now();

    // 1. Hydrate orchestrator compliance state and cross-account open positions from SQLite.
    let mut orch = {
        let mut store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        let o =
            AccountOrchestrator::bootstrap(&cfg.account_id, profile.clone(), &mut *store, now_init)
                .map_err(|e| e.to_string())?;
        coordinator.register_account(&cfg.account_id);
        if let Ok(all_pos) = store.load_all_open_positions() {
            for (acc_id, positions) in all_pos {
                coordinator.hydrate_persisted_positions(acc_id, positions);
            }
        }
        o
    };

    // 2. Handshake with explicit account binding & SIM interlock.
    let handshake = port.handshake().inspect_err(|err| {
        mark_nt8_disconnected(state, &cfg.account_id, broker_kind_str, coordinator, err);
    })?;
    let effective_require_sim = cfg.require_sim && !cfg.allow_live_account;
    if effective_require_sim && !handshake.is_sim_or_demo {
        let msg = format!(
            "SIM interlock rejected non-sim account '{}'",
            handshake.account_name
        );
        mark_nt8_disconnected(state, &cfg.account_id, broker_kind_str, coordinator, &msg);
        return Err(msg);
    }

    // 3. Startup reconciliation BEFORE evaluating any bar.
    let report = port.reconcile().inspect_err(|err| {
        mark_nt8_disconnected(state, &cfg.account_id, broker_kind_str, coordinator, err);
    })?;
    let now_reconcile = Utc::now();
    let mut open_positions = report.all_positions();
    {
        let mut store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        orch.apply_port_reconciliation(&report, &mut *store, now_reconcile)
            .map_err(|e| e.to_string())?;
    }
    if report.safe_to_resume_entries {
        coordinator.update_account(&cfg.account_id, open_positions.clone(), now_reconcile);
    } else {
        coordinator.mark_disconnected(&cfg.account_id, "reconciliation halted: unsafe positions");
    }

    let mut balance = report
        .balance
        .unwrap_or(profile.initial_balance + report.net_realized_pnl_usd);
    let mut equity = report.equity.unwrap_or_else(|| {
        balance
            + open_positions
                .iter()
                .map(|p| p.unrealized_pnl_usd)
                .sum::<Decimal>()
    });
    let mut last_reconcile_utc: Option<DateTime<Utc>> = Some(now_reconcile);
    let mut in_flight_orders: BTreeMap<String, InFlightOrder> = BTreeMap::new();
    let mut flatten_pending: Option<String> = None;
    let mut flatten_attempted = false;
    let mut pending_closes: BTreeMap<String, (String, String)> = BTreeMap::new();
    persist_port_snapshot(
        state,
        cfg,
        broker_kind_str,
        &handshake.account_name,
        handshake.is_sim_or_demo,
        true,
        Some(now_reconcile),
        balance,
        equity,
        &open_positions,
        &[],
    );
    state.emit(
        "bridge",
        Some(&cfg.account_id),
        serde_json::json!({
            "connected": true,
            "broker_kind": broker_kind_str,
            "is_sim": handshake.is_sim_or_demo,
            "reconciled": orch.reconciled,
            "balance": balance.to_string(),
            "equity": equity.to_string(),
        }),
    );

    // 4. Load futures instrument templates & instantiate one strategy per contract.
    let mut instruments: BTreeMap<String, FuturesInstrumentConfig> = BTreeMap::new();
    let mut strategies: BTreeMap<String, Box<dyn FuturesStrategy>> = BTreeMap::new();
    let mut last_bar_ts: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for contract in &cfg.contracts {
        let key = contract.to_ascii_uppercase();
        if let Ok(inst) = load_futures_instrument(state, &key) {
            instruments.insert(key.clone(), inst);
        }
        if let Some(strat) = build_builtin_futures_strategy(&cfg.strategy_id) {
            strategies.insert(key, strat);
        }
    }

    let primary_tf = match cfg.timeframe.to_ascii_uppercase().as_str() {
        "M5" => Timeframe::M5,
        _ => Timeframe::M15,
    };
    let poll_sleep = Duration::from_millis(cfg.poll_interval_ms.max(50));

    // 5. Main 1-second wall-clock timer & closed-bar execution loop.
    loop {
        if let Some(flag) = stop_flag {
            if flag.load(Ordering::Relaxed) {
                return Ok(());
            }
        }
        thread::sleep(poll_sleep);
        let now_utc = Utc::now();

        // Drain unsolicited events (heartbeats, ticks, fills, disconnects).
        let events = port.drain_events().inspect_err(|err| {
            orch.reconciled = false;
            mark_nt8_disconnected(state, &cfg.account_id, broker_kind_str, coordinator, err);
        })?;
        for ev in events {
            match ev {
                ExecutionEvent::Heartbeat {
                    at_utc,
                    balance: hb_bal,
                    equity: hb_eq,
                } => {
                    if let Some(b) = hb_bal {
                        balance = b;
                    }
                    if let Some(e) = hb_eq {
                        equity = e;
                    }
                    coordinator.record_heartbeat(&cfg.account_id, at_utc);
                }
                ExecutionEvent::Fill(fill) => {
                    let inst_opt = instruments.get(&fill.symbol.to_ascii_uppercase());
                    persist_fill_and_compliance(state, &mut orch, &fill, inst_opt)?;
                    open_positions.retain(|p| {
                        !(p.symbol.eq_ignore_ascii_case(&fill.symbol) && p.tag == fill.tag)
                    });
                    in_flight_orders.retain(|sym_up, pending| {
                        !(sym_up.eq_ignore_ascii_case(&fill.symbol) && pending.tag == fill.tag)
                    });
                    orch.release_contract_owner(&fill.symbol, &fill.tag);
                    if let Ok(mut store) = state.store.lock() {
                        let _ = store.save_open_positions(&cfg.account_id, &open_positions);
                    }
                    if orch.reconciled {
                        coordinator.update_account(
                            &cfg.account_id,
                            open_positions.clone(),
                            now_utc,
                        );
                    }
                    state.emit(
                        "trade",
                        Some(&cfg.account_id),
                        serde_json::json!({
                            "fill_id": fill.fill_id,
                            "symbol": fill.symbol,
                            "net_pnl_usd": fill.net_pnl_usd().to_string(),
                            "hold_duration_secs": fill.hold_duration_secs,
                        }),
                    );
                }
                ExecutionEvent::Disconnected { reason } => {
                    orch.reconciled = false;
                    mark_nt8_disconnected(
                        state,
                        &cfg.account_id,
                        broker_kind_str,
                        coordinator,
                        &reason,
                    );
                    return Err(reason);
                }
                ExecutionEvent::Tick { .. } | ExecutionEvent::BarClosed(_) => {}
            }
        }

        // Refresh authoritative broker positions, balance, and equity every cycle.
        refresh_port_state(
            state,
            cfg,
            port,
            &mut orch,
            coordinator,
            &mut open_positions,
            &mut balance,
            &mut equity,
            &mut last_reconcile_utc,
            &mut in_flight_orders,
            now_utc,
        );

        // Sync persisted kill switch & news status from SQLite.
        let (ks_active, news_status) = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store lock poisoned".to_owned())?;
            let ks = store.get_kill_switch(&cfg.account_id)?;
            let news = store.load_news_status(now_utc, DEFAULT_MAX_NEWS_AGE_HOURS);
            (ks.engaged, news)
        };
        orch.kill_switch_active = ks_active;

        // 1-second wall-clock timer tick: fires 16:40 ET auto-flat, soft-DLL/emergency flatten,
        // and deferred 10s non-emergency exits even when no bar closes.
        let timer_actions = {
            let mut store = state
                .store
                .lock()
                .map_err(|_| "store lock poisoned".to_owned())?;
            orch.on_timer_tick(now_utc, balance, equity, &open_positions, &mut *store)
                .map_err(|e| e.to_string())?
        };
        for action in timer_actions {
            match action {
                EngineOrderAction::EmergencyFlattenAll { reason } => {
                    flatten_pending = Some(reason);
                }
                EngineOrderAction::ClosePosition { symbol, reason, .. } => {
                    if let Some(pos) = open_positions
                        .iter()
                        .find(|p| p.symbol.eq_ignore_ascii_case(&symbol))
                    {
                        pending_closes
                            .insert(pos.symbol.to_ascii_uppercase(), (pos.tag.clone(), reason));
                    }
                }
                other => {
                    execute_engine_action(
                        state,
                        cfg,
                        port,
                        &mut orch,
                        &other,
                        &open_positions,
                        &mut in_flight_orders,
                        now_utc,
                    );
                    refresh_port_state(
                        state,
                        cfg,
                        port,
                        &mut orch,
                        coordinator,
                        &mut open_positions,
                        &mut balance,
                        &mut equity,
                        &mut last_reconcile_utc,
                        &mut in_flight_orders,
                        Utc::now(),
                    );
                }
            }
        }

        if flatten_pending.is_some() {
            run_nt8_flatten_pass(
                state,
                cfg,
                port,
                &mut orch,
                coordinator,
                &mut open_positions,
                &mut balance,
                &mut equity,
                &mut last_reconcile_utc,
                &mut in_flight_orders,
                &mut flatten_pending,
                &mut flatten_attempted,
            );
            pending_closes.clear();
        } else if !pending_closes.is_empty() {
            run_nt8_pending_closes(
                state,
                cfg,
                port,
                &mut orch,
                coordinator,
                &mut open_positions,
                &mut balance,
                &mut equity,
                &mut last_reconcile_utc,
                &mut in_flight_orders,
                &mut pending_closes,
            );
        }

        // Closed-bar evaluation per contract (only when cleanly reconciled and not flattening).
        let mut specs_snapshot = Vec::new();
        if orch.reconciled && flatten_pending.is_none() {
            let siblings = coordinator.sibling_exposures_for(&cfg.account_id, now_utc);
            for contract in &cfg.contracts {
                let sym_up = contract.to_ascii_uppercase();
                let (Some(inst), Some(strat)) =
                    (instruments.get(&sym_up), strategies.get_mut(&sym_up))
                else {
                    continue;
                };
                let spec = match port.fetch_symbol_spec(&sym_up) {
                    Ok(s) => s,
                    Err(err) if port.broker_kind() == BrokerKind::Nt8 => {
                        orch.reconciled = false;
                        mark_nt8_disconnected(
                            state,
                            &cfg.account_id,
                            broker_kind_str,
                            coordinator,
                            &err,
                        );
                        return Err(err);
                    }
                    Err(_) => continue,
                };
                specs_snapshot.push(spec.clone());

                let ltf_bars: Vec<_> = match port.fetch_closed_bars(&sym_up, primary_tf, 200) {
                    Ok(b) => b
                        .into_iter()
                        .filter(|bar| bar.is_closed_at(now_utc))
                        .collect(),
                    Err(err) if port.broker_kind() == BrokerKind::Nt8 => {
                        orch.reconciled = false;
                        mark_nt8_disconnected(
                            state,
                            &cfg.account_id,
                            broker_kind_str,
                            coordinator,
                            &err,
                        );
                        return Err(err);
                    }
                    Err(_) => continue,
                };
                let Some(newest) = ltf_bars.last() else {
                    continue;
                };
                if last_bar_ts.get(&sym_up).copied() == Some(newest.open_time_utc) {
                    continue;
                }
                last_bar_ts.insert(sym_up.clone(), newest.open_time_utc);
                let htf_bars: Vec<_> = port
                    .fetch_closed_bars(&sym_up, Timeframe::H1, 200)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|bar| bar.is_closed_at(now_utc))
                    .collect();

                let open_positions_core: Vec<OpenPosition> = open_positions
                    .iter()
                    .map(|p| {
                        let p_sym_up = p.symbol.to_ascii_uppercase();
                        let loaded_inst = instruments
                            .get(&p_sym_up)
                            .cloned()
                            .or_else(|| load_futures_instrument(state, &p_sym_up).ok());
                        let risk_pct = match loaded_inst {
                            Some(ref pi) => compute_open_position_risk_pct(
                                p.direction,
                                p.open_price,
                                p.stop_loss,
                                p.quantity,
                                pi.tick_size,
                                pi.tick_value_usd,
                                equity,
                            ),
                            None => Decimal::ONE, // Fail closed when contract template is unknown.
                        };
                        p.to_open_position(risk_pct, Currency::USD, Currency::USD)
                    })
                    .collect();
                let target_trading_date =
                    pg_compliance::session_trading_date(&orch.profile, now_utc).ok();
                let open_today_for_sym = u32::try_from(
                    open_positions
                        .iter()
                        .filter(|p| {
                            p.symbol.eq_ignore_ascii_case(&sym_up)
                                && pg_compliance::session_trading_date(
                                    &orch.profile,
                                    p.opened_at_utc,
                                )
                                .ok()
                                    == target_trading_date
                        })
                        .count(),
                )
                .unwrap_or(u32::MAX);
                let managed_broker_pos = open_positions
                    .iter()
                    .find(|p| p.symbol.eq_ignore_ascii_case(&sym_up) && p.tag == cfg.strategy_id);
                let managed_pos = managed_broker_pos.map(|p| PositionSyncState {
                    symbol: p.symbol.clone(),
                    direction: p.direction,
                    entry_price: p.open_price,
                    stop_loss: p.stop_loss,
                    take_profit: p.take_profit,
                    opened_at_utc: p.opened_at_utc,
                });

                let outcome = {
                    let mut store = state
                        .store
                        .lock()
                        .map_err(|_| "store lock poisoned".to_owned())?;
                    let trades_today_for_symbol = store.count_trades_on_trading_date(
                        &cfg.account_id,
                        &sym_up,
                        &orch.profile,
                        now_utc,
                        open_today_for_sym,
                    )?;
                    orch.on_closed_futures_bar(
                        &FuturesBarStepInput {
                            now_utc,
                            current_balance: balance,
                            current_equity: equity,
                            instrument: inst,
                            live_spec: &spec,
                            open_positions: &open_positions_core,
                            broker_open_positions: &open_positions,
                            sibling_accounts: &siblings,
                            managed_position: managed_pos.as_ref(),
                            managed_opened_at_utc: managed_broker_pos.map(|p| p.opened_at_utc),
                            trades_today_for_symbol,
                            ltf_bars: &ltf_bars,
                            htf_bars: &htf_bars,
                            news_status: &news_status,
                            max_tick_age_seconds: 120,
                            max_allowed_spread_price: inst.tick_size * dec!(6),
                            max_contracts_cap: cfg.max_contracts_cap,
                            stops_level_ticks: cfg.stops_level_ticks,
                        },
                        strat.as_mut(),
                        &mut *store,
                    )
                    .map_err(|e| e.to_string())?
                };

                if !outcome.notes.is_empty() {
                    eprintln!("[nt8] {sym_up} bar notes: {:?}", outcome.notes);
                }

                match outcome.order_action {
                    EngineOrderAction::None => {}
                    EngineOrderAction::EmergencyFlattenAll { reason } => {
                        flatten_pending = Some(reason);
                        run_nt8_flatten_pass(
                            state,
                            cfg,
                            port,
                            &mut orch,
                            coordinator,
                            &mut open_positions,
                            &mut balance,
                            &mut equity,
                            &mut last_reconcile_utc,
                            &mut in_flight_orders,
                            &mut flatten_pending,
                            &mut flatten_attempted,
                        );
                        pending_closes.clear();
                    }
                    EngineOrderAction::ClosePosition { symbol, reason, .. } => {
                        if let Some(pos) = open_positions
                            .iter()
                            .find(|p| p.symbol.eq_ignore_ascii_case(&symbol))
                        {
                            pending_closes
                                .insert(pos.symbol.to_ascii_uppercase(), (pos.tag.clone(), reason));
                            run_nt8_pending_closes(
                                state,
                                cfg,
                                port,
                                &mut orch,
                                coordinator,
                                &mut open_positions,
                                &mut balance,
                                &mut equity,
                                &mut last_reconcile_utc,
                                &mut in_flight_orders,
                                &mut pending_closes,
                            );
                        }
                    }
                    other => {
                        execute_engine_action(
                            state,
                            cfg,
                            port,
                            &mut orch,
                            &other,
                            &open_positions,
                            &mut in_flight_orders,
                            now_utc,
                        );
                        refresh_port_state(
                            state,
                            cfg,
                            port,
                            &mut orch,
                            coordinator,
                            &mut open_positions,
                            &mut balance,
                            &mut equity,
                            &mut last_reconcile_utc,
                            &mut in_flight_orders,
                            Utc::now(),
                        );
                    }
                }
            }
            coordinator.record_heartbeat(&cfg.account_id, now_utc);
        }

        persist_port_snapshot(
            state,
            cfg,
            broker_kind_str,
            &handshake.account_name,
            handshake.is_sim_or_demo,
            true,
            Some(now_utc),
            balance,
            equity,
            &open_positions,
            &specs_snapshot,
        );
        state.emit(
            "bridge",
            Some(&cfg.account_id),
            serde_json::json!({
                "connected": true,
                "broker_kind": broker_kind_str,
                "is_sim": handshake.is_sim_or_demo,
                "reconciled": orch.reconciled,
                "balance": balance.to_string(),
                "equity": equity.to_string(),
            }),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn refresh_port_state<P: ExecutionPort>(
    state: &AppState,
    cfg: &Nt8RunnerConfig,
    port: &mut P,
    orch: &mut AccountOrchestrator,
    coordinator: &mut CrossAccountCoordinator,
    open_positions: &mut Vec<PortBrokerPosition>,
    balance: &mut Decimal,
    equity: &mut Decimal,
    last_reconcile_utc: &mut Option<DateTime<Utc>>,
    in_flight_orders: &mut BTreeMap<String, InFlightOrder>,
    now_utc: DateTime<Utc>,
) {
    match port.reconcile() {
        Ok(report) => {
            let prev_count = open_positions.len();
            let prev_reconciled = orch.reconciled;
            *open_positions = report.all_positions();
            if let Some(bal) = report.balance {
                *balance = bal;
            }
            if let Some(eq) = report.equity {
                *equity = eq;
            }
            *last_reconcile_utc = Some(now_utc);
            orch.broker_state_error = None;
            orch.reconciled = report.safe_to_resume_entries;

            // Hydrate single-strategy ownership from fresh broker positions.
            orch.strategy_owners.clear();
            for pos in &report.managed_positions {
                if !pos.tag.trim().is_empty() {
                    orch.strategy_owners
                        .insert(pos.symbol.to_ascii_uppercase(), pos.tag.clone());
                }
            }

            // Clear in-flight entries once reflected in the broker's open positions snapshot.
            in_flight_orders.retain(|sym_up, pending| {
                let seen = open_positions.iter().any(|p| {
                    p.symbol.eq_ignore_ascii_case(sym_up)
                        && (p.tag == pending.tag
                            || pending.broker_order_id.as_deref() == Some(&p.ticket_or_id))
                });
                !seen
            });

            if let Ok(mut store) = state.store.lock() {
                if prev_count != open_positions.len()
                    || prev_reconciled != report.safe_to_resume_entries
                {
                    let _ = orch.apply_port_reconciliation(&report, &mut *store, now_utc);
                } else {
                    let _ = store.save_open_positions(&cfg.account_id, open_positions);
                }
            }
            if report.safe_to_resume_entries {
                coordinator.update_account(&cfg.account_id, open_positions.clone(), now_utc);
            } else {
                coordinator
                    .mark_disconnected(&cfg.account_id, "reconciliation halted: unsafe positions");
            }
        }
        Err(err) => {
            orch.broker_state_error = Some(err.clone());
            coordinator.mark_disconnected(&cfg.account_id, &err);
            eprintln!("[nt8] broker state refresh failed (new entries blocked): {err}");
        }
    }

    let stale = match *last_reconcile_utc {
        Some(t) => (now_utc - t).num_seconds() > MAX_BROKER_STATE_AGE_SECS,
        None => true,
    };
    if stale && orch.broker_state_error.is_none() {
        orch.broker_state_error = Some(format!(
            "broker reconciliation stale (>{MAX_BROKER_STATE_AGE_SECS}s)"
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_engine_action<P: ExecutionPort>(
    state: &AppState,
    cfg: &Nt8RunnerConfig,
    port: &mut P,
    orch: &mut AccountOrchestrator,
    action: &EngineOrderAction,
    open_positions: &[PortBrokerPosition],
    in_flight_orders: &mut BTreeMap<String, InFlightOrder>,
    now_utc: DateTime<Utc>,
) {
    match action {
        EngineOrderAction::None => {}
        EngineOrderAction::SubmitEntry { ticket } => {
            let sym_up = ticket.symbol.to_ascii_uppercase();
            if in_flight_orders.contains_key(&sym_up) {
                eprintln!("[nt8] duplicate entry suppressed for {sym_up}: order already in flight");
                return;
            }
            let idem_key = format!(
                "nt8-{}-{}-{}",
                ticket.symbol,
                ticket.magic_number,
                now_utc.timestamp_millis()
            );
            in_flight_orders.insert(
                sym_up.clone(),
                InFlightOrder {
                    idempotency_key: idem_key.clone(),
                    symbol: sym_up.clone(),
                    tag: ticket.strategy_id.clone(),
                    broker_order_id: None,
                    submitted_at_utc: now_utc,
                },
            );
            let res = port.submit_bracket_entry(ticket);
            match &res {
                Ok(pos_id) => {
                    if let Some(entry) = in_flight_orders.get_mut(&sym_up) {
                        entry.broker_order_id = Some(pos_id.clone());
                    }
                }
                Err(err) => {
                    in_flight_orders.remove(&sym_up);
                    orch.release_contract_owner(&ticket.symbol, &ticket.strategy_id);
                    log_and_emit_nt8_audit(
                        state,
                        &cfg.account_id,
                        "order_rejected",
                        &format!("symbol={} error={err}", ticket.symbol),
                    );
                }
            }
            if let Ok(mut store) = state.store.lock() {
                let (status, skip_reason) = match &res {
                    Ok(_) => ("sent_demo", None),
                    Err(err) => ("skipped", Some(err.clone())),
                };
                let _ = store.upsert_ticket(&StoredTicketRecord {
                    id: idem_key,
                    account_id: cfg.account_id.clone(),
                    strategy_id: ticket.strategy_id.clone(),
                    symbol: ticket.symbol.clone(),
                    direction: match ticket.direction {
                        Direction::Long => "long".to_owned(),
                        Direction::Short => "short".to_owned(),
                    },
                    magic_number: ticket.magic_number as i64,
                    entry_price: ticket.entry_price.to_string(),
                    stop_loss: ticket.stop_loss.to_string(),
                    take_profit: ticket.take_profit.map(|v| v.to_string()),
                    final_lot_size: ticket.final_lot_size.to_string(),
                    loss_per_lot_usd: ticket.loss_per_lot_usd.to_string(),
                    actual_risk_usd: ticket.actual_risk_usd.to_string(),
                    actual_risk_pct: ticket.actual_risk_pct.to_string(),
                    status: status.to_owned(),
                    skip_reason,
                    created_at_utc: now_utc.to_rfc3339(),
                    fees_usd: ticket.estimated_rt_fees_usd.to_string(),
                    hold_duration_secs: 0,
                    correlation_group: ticket.correlation_group.map(|g| g.as_str().to_owned()),
                });
            }
            state.emit(
                "ticket",
                Some(&cfg.account_id),
                serde_json::json!({ "action": "submit_entry", "symbol": ticket.symbol }),
            );
        }
        EngineOrderAction::ModifyStopLoss {
            symbol,
            new_stop_loss,
            ..
        } => {
            if let Some(pos) = open_positions
                .iter()
                .find(|p| p.symbol.eq_ignore_ascii_case(symbol))
            {
                if let Err(err) = port.modify_stop_loss(symbol, &pos.tag, *new_stop_loss) {
                    log_and_emit_nt8_audit(
                        state,
                        &cfg.account_id,
                        "modify_sl_failed",
                        &format!("symbol={symbol} new_sl={new_stop_loss} error={err}"),
                    );
                }
            }
        }
        EngineOrderAction::ClosePosition { symbol, reason, .. } => {
            if let Some(pos) = open_positions
                .iter()
                .find(|p| p.symbol.eq_ignore_ascii_case(symbol))
            {
                if let Err(err) = port.close_position(symbol, &pos.tag, reason) {
                    log_and_emit_nt8_audit(
                        state,
                        &cfg.account_id,
                        "close_failed",
                        &format!("symbol={symbol} reason={reason} error={err}"),
                    );
                }
            }
        }
        EngineOrderAction::EmergencyFlattenAll { reason } => {
            eprintln!("[nt8] EMERGENCY FLATTEN ALL: {reason}");
            if let Err(err) = port.flatten_all(reason) {
                log_and_emit_nt8_audit(
                    state,
                    &cfg.account_id,
                    "flatten_failed",
                    &format!("reason={reason} error={err} (will retry)"),
                );
            }
        }
    }
}

fn log_and_emit_nt8_audit(state: &AppState, account_id: &str, event_type: &str, detail: &str) {
    eprintln!("[nt8] {event_type}: {detail}");
    if let Ok(mut store) = state.store.lock() {
        let _ = store.log_audit_now(account_id, event_type, detail);
    }
    state.emit(
        "audit",
        Some(account_id),
        serde_json::json!({ "event_type": event_type, "detail": detail }),
    );
}

#[allow(clippy::too_many_arguments)]
fn run_nt8_flatten_pass<P: ExecutionPort>(
    state: &AppState,
    cfg: &Nt8RunnerConfig,
    port: &mut P,
    orch: &mut AccountOrchestrator,
    coordinator: &mut CrossAccountCoordinator,
    open_positions: &mut Vec<PortBrokerPosition>,
    balance: &mut Decimal,
    equity: &mut Decimal,
    last_reconcile_utc: &mut Option<DateTime<Utc>>,
    in_flight_orders: &mut BTreeMap<String, InFlightOrder>,
    flatten_pending: &mut Option<String>,
    flatten_attempted: &mut bool,
) {
    let Some(reason) = flatten_pending.clone() else {
        return;
    };
    refresh_port_state(
        state,
        cfg,
        port,
        orch,
        coordinator,
        open_positions,
        balance,
        equity,
        last_reconcile_utc,
        in_flight_orders,
        Utc::now(),
    );
    // Only consider the account confirmed flat when broker refresh succeeded AND positions are empty.
    if open_positions.is_empty() && orch.broker_state_error.is_none() {
        if *flatten_attempted {
            log_and_emit_nt8_audit(
                state,
                &cfg.account_id,
                "emergency_flatten_confirmed",
                &format!("all NT8 positions confirmed flat ({reason})"),
            );
        }
        *flatten_pending = None;
        *flatten_attempted = false;
        return;
    }

    *flatten_attempted = true;
    eprintln!("[nt8] EMERGENCY FLATTEN ALL: {reason}");
    if let Err(err) = port.flatten_all(&reason) {
        log_and_emit_nt8_audit(
            state,
            &cfg.account_id,
            "flatten_failed",
            &format!("reason={reason} error={err} (will retry)"),
        );
    }
    refresh_port_state(
        state,
        cfg,
        port,
        orch,
        coordinator,
        open_positions,
        balance,
        equity,
        last_reconcile_utc,
        in_flight_orders,
        Utc::now(),
    );
    if open_positions.is_empty() && orch.broker_state_error.is_none() {
        log_and_emit_nt8_audit(
            state,
            &cfg.account_id,
            "emergency_flatten_confirmed",
            &format!("all NT8 positions confirmed flat ({reason})"),
        );
        *flatten_pending = None;
        *flatten_attempted = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn run_nt8_pending_closes<P: ExecutionPort>(
    state: &AppState,
    cfg: &Nt8RunnerConfig,
    port: &mut P,
    orch: &mut AccountOrchestrator,
    coordinator: &mut CrossAccountCoordinator,
    open_positions: &mut Vec<PortBrokerPosition>,
    balance: &mut Decimal,
    equity: &mut Decimal,
    last_reconcile_utc: &mut Option<DateTime<Utc>>,
    in_flight_orders: &mut BTreeMap<String, InFlightOrder>,
    pending_closes: &mut BTreeMap<String, (String, String)>,
) {
    refresh_port_state(
        state,
        cfg,
        port,
        orch,
        coordinator,
        open_positions,
        balance,
        equity,
        last_reconcile_utc,
        in_flight_orders,
        Utc::now(),
    );
    pending_closes.retain(|sym_up, (tag, _)| {
        open_positions
            .iter()
            .any(|p| p.symbol.eq_ignore_ascii_case(sym_up) && p.tag == *tag)
    });
    let targets: Vec<_> = pending_closes
        .iter()
        .map(|(s, (t, r))| (s.clone(), t.clone(), r.clone()))
        .collect();
    for (symbol, tag, reason) in targets {
        if let Err(err) = port.close_position(&symbol, &tag, &reason) {
            log_and_emit_nt8_audit(
                state,
                &cfg.account_id,
                "close_failed",
                &format!("symbol={symbol} tag={tag} reason={reason} error={err} (will retry)"),
            );
        }
    }
    refresh_port_state(
        state,
        cfg,
        port,
        orch,
        coordinator,
        open_positions,
        balance,
        equity,
        last_reconcile_utc,
        in_flight_orders,
        Utc::now(),
    );
    pending_closes.retain(|sym_up, (tag, _)| {
        open_positions
            .iter()
            .any(|p| p.symbol.eq_ignore_ascii_case(sym_up) && p.tag == *tag)
    });
}

fn persist_fill_and_compliance(
    state: &AppState,
    orch: &mut AccountOrchestrator,
    fill: &PortBrokerFill,
    inst: Option<&FuturesInstrumentConfig>,
) -> Result<(), String> {
    let mut store = state
        .store
        .lock()
        .map_err(|_| "store lock poisoned".to_owned())?;
    // Deduplicate by fill_id so replayed fill events never double-count compliance PnL.
    if store.trade_exists(&fill.fill_id)? {
        return Ok(());
    }
    let prev_comp = orch.compliance_state.clone();
    let _ = orch
        .record_fill(fill, &mut *store)
        .map_err(|e| e.to_string())?;
    let corr_group = inst.map(|i| i.correlation_group.as_str().to_owned());
    let trade_res = store.upsert_trade(&StoredTradeRecord {
        id: fill.fill_id.clone(),
        account_id: orch.account_id.clone(),
        strategy_id: fill.tag.clone(),
        symbol: fill.symbol.clone(),
        direction: match fill.direction {
            Direction::Long => "long".to_owned(),
            Direction::Short => "short".to_owned(),
        },
        magic_number: 0,
        lot_size: fill.quantity.to_string(),
        intended_entry: fill.price.to_string(),
        actual_fill: fill.price.to_string(),
        exit_price: Some(fill.price.to_string()),
        slippage_pips: "0.00".to_owned(),
        spread_points: 0,
        gross_pnl_usd: fill.gross_pnl_usd.to_string(),
        commission_usd: fill.commission_usd.to_string(),
        swap_usd: "0.00".to_owned(),
        net_pnl_usd: fill.net_pnl_usd().to_string(),
        r_multiple: "0.00".to_owned(),
        session: "new_york".to_owned(),
        opened_at_utc: fill.closed_at_utc.to_rfc3339(),
        closed_at_utc: Some(fill.closed_at_utc.to_rfc3339()),
        fees_usd: fill.fees_usd.to_string(),
        hold_duration_secs: i64::try_from(fill.hold_duration_secs).unwrap_or(i64::MAX),
        correlation_group: corr_group,
    });
    if trade_res.is_err() {
        orch.compliance_state = prev_comp.clone();
        let _ = store.save_compliance_state(&prev_comp);
    }
    trade_res?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn persist_port_snapshot(
    state: &AppState,
    cfg: &Nt8RunnerConfig,
    broker_kind: &str,
    account_name: &str,
    is_sim: bool,
    connected: bool,
    last_heartbeat_utc: Option<DateTime<Utc>>,
    balance: Decimal,
    equity: Decimal,
    open_positions: &[PortBrokerPosition],
    specs: &[pg_core::LiveSymbolSpec],
) {
    let open_json = serde_json::to_string(open_positions).unwrap_or_else(|_| "[]".to_owned());
    let specs_json = serde_json::to_string(specs).unwrap_or_else(|_| "[]".to_owned());
    if let Ok(mut store) = state.store.lock() {
        let _ = store.save_bridge_snapshot(&BridgeSnapshotRecord {
            account_id: cfg.account_id.clone(),
            connected,
            last_heartbeat_utc: last_heartbeat_utc.map(|d| d.to_rfc3339()),
            mt5_login: 0,
            mt5_server: account_name.to_owned(),
            trade_mode: if is_sim { "sim" } else { "real" }.to_owned(),
            balance: balance.to_string(),
            equity: equity.to_string(),
            server_tz: cfg.server_tz.clone(),
            open_positions_json: open_json,
            symbol_specs_json: specs_json,
            broker_kind: broker_kind.to_owned(),
        });
    }
}

fn mark_nt8_disconnected(
    state: &AppState,
    account_id: &str,
    broker_kind: &str,
    coordinator: &mut CrossAccountCoordinator,
    reason: &str,
) {
    coordinator.mark_disconnected(account_id, reason);
    if let Ok(mut store) = state.store.lock() {
        let _ = store.save_bridge_snapshot(&BridgeSnapshotRecord {
            account_id: account_id.to_owned(),
            connected: false,
            last_heartbeat_utc: None,
            mt5_login: 0,
            mt5_server: String::new(),
            trade_mode: "unknown".to_owned(),
            balance: "0.00".to_owned(),
            equity: "0.00".to_owned(),
            server_tz: String::new(),
            open_positions_json: "[]".to_owned(),
            symbol_specs_json: "[]".to_owned(),
            broker_kind: broker_kind.to_owned(),
        });
        let _ = store.log_audit_now(account_id, "bridge_disconnected", reason);
    }
    state.emit(
        "bridge",
        Some(account_id),
        serde_json::json!({
            "connected": false,
            "broker_kind": broker_kind,
            "reason": reason,
        }),
    );
}

fn load_account_profile(
    state: &AppState,
    account_id: &str,
) -> Result<pg_core::PropFirmProfile, String> {
    let profile_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        store
            .list_accounts()?
            .into_iter()
            .find(|a| a.id == account_id)
            .map(|a| a.firm_profile_id)
            .ok_or_else(|| format!("account '{account_id}' not found in SQLite"))?
    };
    state.load_firm_profile(&profile_id)
}

/// Resolves a contract symbol (e.g., `"MESM26"`, `"MNQZ26"`, `"MGCG26"`, `"MES"`)
/// to its root futures config TOML inside `config/futures/<ROOT>.toml`.
fn load_futures_instrument(
    state: &AppState,
    contract_or_root: &str,
) -> Result<FuturesInstrumentConfig, String> {
    let sym = contract_or_root.trim().to_ascii_uppercase();
    let root = if sym.len() > 3 && sym[sym.len() - 2..].chars().all(|c| c.is_ascii_digit()) {
        &sym[..sym.len() - 3]
    } else {
        sym.as_str()
    };
    let path = PathBuf::from(&state.config_dir)
        .join("futures")
        .join(format!("{root}.toml"));
    let mut inst = FuturesInstrumentConfig::from_toml_file(&path).map_err(|e| e.to_string())?;
    inst.symbol = sym;
    Ok(inst)
}
