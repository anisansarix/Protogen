//! Background live MT5 DEMO bridge actor embedded in `pg-server`.
//!
//! Safety invariants enforced unconditionally:
//! - Loopback TCP only (`127.0.0.1`).
//! - Hard `require_demo = true` interlock on handshake.
//! - Reconciles live positions & deals BEFORE evaluating any closed bar.
//! - Persists every compliance state transition, ticket, audit event, and bridge snapshot.
//! - Honors persisted kill switch across restarts (blocks new entries, never exits).
//! - Fails closed on disconnect, stale tick, wide spread, or unavailable news calendar.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};
use pg_backtest::build_builtin_strategy;
use pg_compliance::DEFAULT_MAX_NEWS_AGE_HOURS;
use pg_core::{Direction, InstrumentConfig, OpenPosition};
use pg_data::{resample_h1_to_h4_closed, Timeframe, UtcBar};
use pg_engine::{
    mt5_position_to_port_position, BarStepInput, EngineOrderAction, LiveRuntime, PortBrokerFill,
    RuntimeConfig, StateStore,
};
use pg_mt5_bridge::{
    convert_broker_bars_to_utc, parse_broker_naive, BridgeClient, BridgeCommand, RawBrokerBar,
};
use pg_risk::compute_open_position_risk_pct;
use pg_strategy::{PositionSyncState, Strategy};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use crate::state::AppState;
use crate::store_v2::{BridgeSnapshotRecord, StoredTicketRecord, StoredTradeRecord};

const MAX_BROKER_STATE_AGE_SECS: i64 = 30;

/// Launch options for the embedded live MT5 DEMO bridge loop.
#[derive(Debug, Clone)]
pub struct BridgeRunnerConfig {
    /// Loopback TCP port listening for `ProtoGenBridge.ex5` (default `19090`).
    pub port: u16,
    /// ProtoGen account ID stored in SQLite.
    pub account_id: String,
    /// Expected MT5 login (`0` skips login match if not pinned yet).
    pub expected_login: i64,
    /// Expected MT5 server name (empty skips server match if not pinned yet).
    pub expected_server: String,
    /// Explicit IANA broker server timezone (`"Europe/Athens"`).
    pub server_tz: String,
    /// Symbols subscribed for ticks & strategy evaluation.
    pub symbols: Vec<String>,
    /// Built-in strategy ID (`donchian_trend`, `london_orb_trend`, etc.).
    pub strategy_id: String,
    /// Execution timeframe (`"M15"`, `"H1"`, or `"H4"`).
    pub timeframe: String,
    /// Optional per-install secret required during MT5 handshake (always set by `pg-server`).
    pub auth_token: Option<String>,
}

/// Spawns the live MT5 DEMO bridge loop using a dedicated `std::net::TcpListener`
/// feeding [`BridgeClient`] directly (single-owner, zero lock contention).
pub fn spawn_demo_bridge_loop(state: AppState, cfg: BridgeRunnerConfig) {
    thread::spawn(move || {
        let addr = format!("127.0.0.1:{}", cfg.port);
        let listener = match std::net::TcpListener::bind(&addr) {
            Ok(l) => l,
            Err(err) => {
                eprintln!("[bridge] failed to bind {addr}: {err}");
                return;
            }
        };
        eprintln!(
            "[bridge] DEMO-ONLY listener active on {addr} | strategy={} | tf={} | tz={} | symbols={:?}",
            cfg.strategy_id, cfg.timeframe, cfg.server_tz, cfg.symbols
        );

        for incoming in listener.incoming() {
            let stream = match incoming {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("[bridge] accept error: {err}");
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
            };
            eprintln!(
                "[bridge] ProtoGenBridge EA connected; running handshake & reconciliation..."
            );
            let mut client = match BridgeClient::from_stream(stream, Duration::from_secs(8)) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("[bridge] stream setup failed: {err}");
                    continue;
                }
            };
            if let Err(err) =
                run_mt5_session(&state, &cfg, &mut client, None, Duration::from_secs(5))
            {
                eprintln!("[bridge] session ended: {err}");
            }
            mark_disconnected(&state, &cfg.account_id, "bridge disconnected");
        }
    });
}

/// Runs one connected MT5 DEMO bridge session against `client`.
/// Exposed publicly for deterministic stateful fake-broker integration testing.
pub fn run_mt5_session(
    state: &AppState,
    cfg: &BridgeRunnerConfig,
    client: &mut BridgeClient,
    stop_flag: Option<&AtomicBool>,
    poll_interval: Duration,
) -> Result<(), String> {
    if cfg.expected_login <= 0 || cfg.expected_server.trim().is_empty() {
        return Err(
            "MT5 bridge requires explicit --mt5-login (> 0) and non-empty --mt5-server".to_owned(),
        );
    }
    let profile_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        store
            .list_accounts()?
            .into_iter()
            .find(|a| a.id == cfg.account_id)
            .map(|a| a.firm_profile_id)
            .ok_or_else(|| format!("account '{}' not found in SQLite", cfg.account_id))?
    };
    let profile = state.load_firm_profile(&profile_id)?;

    let rt_cfg = RuntimeConfig {
        account_id: cfg.account_id.clone(),
        expected_login: cfg.expected_login,
        expected_server: cfg.expected_server.clone(),
        require_demo: true, // HARD DEMO INTERLOCK
        server_tz: cfg.server_tz.clone(),
        symbols: cfg.symbols.clone(),
        reconcile_lookback_days: 7,
        auth_token: cfg.auth_token.clone(),
    };

    let now = Utc::now();
    let mut rt = {
        let mut store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        LiveRuntime::bootstrap(rt_cfg, profile, &mut *store, now).map_err(|e| e.to_string())?
    };

    let primary_tf = match cfg.timeframe.to_ascii_uppercase().as_str() {
        "H4" => Timeframe::H4,
        "M15" => Timeframe::M15,
        _ => Timeframe::H1,
    };
    let fetch_bar_count: u32 = if primary_tf == Timeframe::H4 {
        1200
    } else {
        300
    };

    let report = {
        let mut store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        rt.connect_and_reconcile(client, &mut *store, now, fetch_bar_count)
            .map_err(|e| e.to_string())?
    };
    eprintln!(
        "[bridge] HANDSHAKE OK (DEMO={}) | reconciled={} | open_positions={} | specs={}",
        rt.telemetry.is_demo,
        report.safe_to_resume_entries,
        rt.telemetry.open_positions.len(),
        rt.telemetry.specs.len()
    );
    persist_snapshot(state, cfg, &rt, true);
    state.emit(
        "bridge",
        Some(&cfg.account_id),
        serde_json::json!({
            "connected": true,
            "is_demo": rt.telemetry.is_demo,
            "reconciled": report.safe_to_resume_entries,
            "balance": rt.telemetry.balance.to_string(),
            "equity": rt.telemetry.equity.to_string()
        }),
    );

    // Load instrument TOMLs and instantiate one Strategy instance per symbol.
    let mut instruments: BTreeMap<String, InstrumentConfig> = BTreeMap::new();
    let mut strategies: BTreeMap<String, Box<dyn Strategy>> = BTreeMap::new();
    let mut last_bar_ts: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();

    for sym in &cfg.symbols {
        let sym_up = sym.to_ascii_uppercase();
        let inst_path = PathBuf::from(&state.config_dir)
            .join("instruments")
            .join(format!("{sym_up}.toml"));
        if let Ok(inst) = InstrumentConfig::from_toml_file(&inst_path) {
            instruments.insert(sym_up.clone(), inst);
        }
        if let Some(strat) = build_builtin_strategy(&cfg.strategy_id) {
            strategies.insert(sym_up.clone(), strat);
        }
        let init_last = match primary_tf {
            Timeframe::H4 => rt
                .bars
                .get(&(sym_up.clone(), Timeframe::H1))
                .and_then(|bars| resample_h1_to_h4_closed(bars, now).into_iter().last()),
            Timeframe::M15 => rt
                .bars
                .get(&(sym_up.clone(), Timeframe::M15))
                .and_then(|bars| bars.iter().rev().find(|b| b.is_closed_at(now)).cloned()),
            _ => rt
                .bars
                .get(&(sym_up.clone(), Timeframe::H1))
                .and_then(|bars| bars.iter().rev().find(|b| b.is_closed_at(now)).cloned()),
        };
        if let Some(last) = init_last {
            last_bar_ts.insert(sym_up, last.open_time_utc);
        }
    }

    // Main poll loop: ping + refresh broker state + timer compliance check + closed bars.
    let poll_sleep = poll_interval.max(Duration::from_millis(50));
    let mut flatten_pending: Option<String> = None;
    let mut flatten_attempted = false;
    let mut pending_closes: BTreeMap<u64, (String, u64, String)> = BTreeMap::new();
    loop {
        if let Some(flag) = stop_flag {
            if flag.load(Ordering::Relaxed) {
                return Ok(());
            }
        }
        thread::sleep(poll_sleep);
        let now_utc = Utc::now();

        let ping = client
            .call(BridgeCommand::Ping)
            .map_err(|e| e.to_string())?;
        if !ping.ok {
            return Err(ping.error.unwrap_or_else(|| "ping rejected".to_owned()));
        }
        if let Some(data) = ping.data {
            if let Some(bal) = data
                .get("balance")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<Decimal>().ok())
            {
                rt.telemetry.balance = bal;
            }
            if let Some(eq) = data
                .get("equity")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<Decimal>().ok())
            {
                rt.telemetry.equity = eq;
            }
        }
        rt.telemetry.last_heartbeat_utc = Some(now_utc);
        let events = client.drain_events();
        rt.apply_events(&events, now_utc);

        // Refresh authoritative broker positions, deals, balance, and equity every cycle.
        refresh_mt5_state(state, client, &mut rt, now_utc)?;

        // Sync persisted kill switch from SQLite on every cycle.
        let (ks_active, news_status) = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store lock poisoned".to_owned())?;
            let ks = store.get_kill_switch(&cfg.account_id)?;
            let news = store.load_news_status(now_utc, DEFAULT_MAX_NEWS_AGE_HOURS);
            (ks.engaged, news)
        };
        rt.orchestrator.kill_switch_active = ks_active;

        // Bar-independent timer compliance tick: fires daily loss / breach / deferred exits
        // within one poll interval even when zero new bars close.
        let port_positions: Vec<_> = rt
            .telemetry
            .open_positions
            .iter()
            .map(|p| mt5_position_to_port_position(p, now_utc))
            .collect();
        let timer_actions = {
            let mut store = state
                .store
                .lock()
                .map_err(|_| "store lock poisoned".to_owned())?;
            rt.orchestrator
                .on_timer_tick(
                    now_utc,
                    rt.telemetry.balance,
                    rt.telemetry.equity,
                    &port_positions,
                    &mut *store,
                )
                .map_err(|e| e.to_string())?
        };
        for action in timer_actions {
            match action {
                EngineOrderAction::EmergencyFlattenAll { reason } => {
                    flatten_pending = Some(reason);
                }
                EngineOrderAction::ClosePosition {
                    symbol,
                    magic_number,
                    reason,
                } => {
                    if let Some(pos) = rt
                        .telemetry
                        .open_positions
                        .iter()
                        .find(|p| p.symbol.eq_ignore_ascii_case(&symbol))
                    {
                        pending_closes
                            .insert(pos.ticket, (pos.symbol.clone(), magic_number, reason));
                    }
                }
                _ => {}
            }
        }

        if flatten_pending.is_some() {
            run_mt5_flatten_pass(
                state,
                &cfg.account_id,
                client,
                &mut rt,
                &mut flatten_pending,
                &mut flatten_attempted,
            )?;
            pending_closes.clear();
        } else if !pending_closes.is_empty() {
            run_mt5_pending_closes(state, &cfg.account_id, client, &mut rt, &mut pending_closes)?;
        }

        // Skip new-bar entry evaluation while an emergency flatten is active.
        if flatten_pending.is_some() {
            persist_snapshot(state, cfg, &rt, true);
            state.emit(
                "bridge",
                Some(&cfg.account_id),
                serde_json::json!({
                    "connected": true,
                    "balance": rt.telemetry.balance.to_string(),
                    "equity": rt.telemetry.equity.to_string(),
                    "flatten_pending": true
                }),
            );
            continue;
        }

        // Refresh live specs + latest closed bars per symbol and evaluate when new bar closes.
        for sym in &cfg.symbols {
            let sym_up = sym.to_ascii_uppercase();
            let (Some(inst), Some(strat)) = (instruments.get(&sym_up), strategies.get_mut(&sym_up))
            else {
                continue;
            };

            let fetch_tf = if primary_tf == Timeframe::M15 {
                Timeframe::M15
            } else {
                Timeframe::H1
            };
            let bars_resp = match client.call(BridgeCommand::FetchBars {
                symbol: sym_up.clone(),
                timeframe: fetch_tf.as_str().to_owned(),
                count: fetch_bar_count,
            }) {
                Ok(r) if r.ok => r,
                _ => continue,
            };
            let Some(data) = bars_resp.data else {
                continue;
            };
            let raw_bars: Vec<RawBrokerBar> = data
                .get("bars")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let Ok(converted) = convert_broker_bars_to_utc(&raw_bars, &cfg.server_tz) else {
                continue;
            };
            let fetched: Vec<UtcBar> = converted
                .into_iter()
                .map(|b| {
                    UtcBar::new(
                        sym_up.clone(),
                        fetch_tf,
                        b.timestamp_utc,
                        b.open,
                        b.high,
                        b.low,
                        b.close,
                        b.tick_volume,
                        b.spread_points,
                    )
                })
                .filter(|b| b.is_closed_at(now_utc))
                .collect();
            let eval_bars = if primary_tf == Timeframe::H4 {
                resample_h1_to_h4_closed(&fetched, now_utc)
            } else {
                fetched.clone()
            };
            let Some(newest) = eval_bars.last() else {
                continue;
            };
            if last_bar_ts.get(&sym_up).copied() == Some(newest.open_time_utc) {
                continue;
            }
            last_bar_ts.insert(sym_up.clone(), newest.open_time_utc);

            // Match backtest HTF semantics: H1/H4 reuse eval_bars; M15 fetches strictly closed H1.
            let htf_bars = if primary_tf == Timeframe::M15 {
                let h1_resp = match client.call(BridgeCommand::FetchBars {
                    symbol: sym_up.clone(),
                    timeframe: Timeframe::H1.as_str().to_owned(),
                    count: 300,
                }) {
                    Ok(r) if r.ok => r,
                    _ => continue,
                };
                let Some(h1_data) = h1_resp.data else {
                    continue;
                };
                let raw_h1: Vec<RawBrokerBar> = h1_data
                    .get("bars")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let Ok(conv_h1) = convert_broker_bars_to_utc(&raw_h1, &cfg.server_tz) else {
                    continue;
                };
                conv_h1
                    .into_iter()
                    .map(|b| {
                        UtcBar::new(
                            sym_up.clone(),
                            Timeframe::H1,
                            b.timestamp_utc,
                            b.open,
                            b.high,
                            b.low,
                            b.close,
                            b.tick_volume,
                            b.spread_points,
                        )
                    })
                    .filter(|b| b.is_closed_at(now_utc))
                    .collect()
            } else {
                eval_bars.clone()
            };

            if !rt.orchestrator.reconciled {
                eprintln!("[bridge] {sym_up} bar skipped: account not cleanly reconciled");
                continue;
            }

            // Refresh live spec quote from the broker right before evaluating signal
            // so non-chart symbols never age out of the staleness check.
            let spec = match rt.refresh_symbol_spec(client, &sym_up) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("[bridge] {sym_up} spec refresh failed (bar skipped): {err}");
                    continue;
                }
            };
            let open_positions_core: Vec<OpenPosition> = rt
                .telemetry
                .open_positions
                .iter()
                .filter_map(|p| {
                    let p_sym_up = p.symbol.to_ascii_uppercase();
                    let pi = instruments.get(&p_sym_up)?;
                    let risk_pct = match rt.telemetry.specs.get(&p_sym_up) {
                        Some(pos_spec) => compute_open_position_risk_pct(
                            p.direction,
                            p.open_price,
                            p.stop_loss,
                            p.volume,
                            pos_spec.tick_size,
                            pos_spec.tick_value,
                            rt.telemetry.equity,
                        ),
                        None => Decimal::ONE, // Fail closed when live spec for an open position is missing.
                    };
                    Some(OpenPosition {
                        symbol: p.symbol.clone(),
                        base_currency: pi.base_currency,
                        quote_currency: pi.quote_currency,
                        direction: p.direction,
                        risk_pct,
                        correlation_group: None,
                        micro_equivalent_count: 0,
                    })
                })
                .collect();
            let open_count_for_sym = u32::try_from(
                rt.telemetry
                    .open_positions
                    .iter()
                    .filter(|p| p.symbol.eq_ignore_ascii_case(&sym_up))
                    .count(),
            )
            .unwrap_or(u32::MAX);
            let managed_pos = rt
                .telemetry
                .open_positions
                .iter()
                .find(|p| p.symbol.eq_ignore_ascii_case(&sym_up))
                .map(|p| PositionSyncState {
                    symbol: p.symbol.clone(),
                    direction: p.direction,
                    entry_price: p.open_price,
                    stop_loss: p.stop_loss,
                    take_profit: if p.take_profit > Decimal::ZERO {
                        Some(p.take_profit)
                    } else {
                        None
                    },
                    opened_at_utc: now_utc,
                });

            let outcome = {
                let mut store = state
                    .store
                    .lock()
                    .map_err(|_| "store lock poisoned".to_owned())?;
                let trades_today_for_symbol = store.count_trades_on_trading_date(
                    &cfg.account_id,
                    &sym_up,
                    &rt.orchestrator.profile,
                    now_utc,
                    open_count_for_sym,
                )?;
                rt.orchestrator
                    .on_closed_bar(
                        &BarStepInput {
                            now_utc,
                            current_balance: rt.telemetry.balance,
                            current_equity: rt.telemetry.equity,
                            instrument: inst,
                            live_spec: &spec,
                            open_positions: &open_positions_core,
                            managed_position: managed_pos.as_ref(),
                            trades_today_for_symbol,
                            ltf_bars: &eval_bars,
                            htf_bars: &htf_bars,
                            news_status: &news_status,
                            max_tick_age_seconds: 120,
                            max_allowed_spread_price: inst.pip_size * dec!(10),
                            max_lot_cap: dec!(10.00),
                        },
                        strat.as_mut(),
                        &mut *store,
                    )
                    .map_err(|e| e.to_string())?
            };

            if !outcome.notes.is_empty() {
                eprintln!("[bridge] {sym_up} bar notes: {:?}", outcome.notes);
            }

            match outcome.order_action {
                EngineOrderAction::None => {}
                EngineOrderAction::SubmitEntry { ticket } => {
                    if rt.is_symbol_in_flight(&ticket.symbol) {
                        eprintln!(
                            "[bridge] duplicate entry suppressed for {}: order already in flight",
                            ticket.symbol
                        );
                        continue;
                    }
                    let idem_key = format!(
                        "pg-{}-{}-{}",
                        ticket.symbol,
                        ticket.magic_number,
                        newest.open_time_utc.timestamp()
                    );
                    eprintln!(
                        "[bridge] SUBMIT DEMO ENTRY: {} {:?} {} lots SL={} TP={:?}",
                        ticket.symbol,
                        ticket.direction,
                        ticket.final_lot_size,
                        ticket.stop_loss,
                        ticket.take_profit
                    );
                    rt.mark_order_in_flight(
                        &ticket.symbol,
                        idem_key.clone(),
                        ticket.magic_number,
                        None,
                        now_utc,
                    );
                    let resp = client.call(BridgeCommand::OrderSend {
                        idempotency_key: idem_key.clone(),
                        symbol: ticket.symbol.clone(),
                        direction: ticket.direction,
                        volume: ticket.final_lot_size,
                        stop_loss: ticket.stop_loss,
                        take_profit: ticket.take_profit,
                        magic_number: ticket.magic_number,
                        deviation_points: 20,
                    });
                    match &resp {
                        Ok(r) if r.ok => {
                            let broker_order_id = r
                                .data
                                .as_ref()
                                .and_then(|d| d.get("order").or_else(|| d.get("ticket")))
                                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned));
                            rt.mark_order_in_flight(
                                &ticket.symbol,
                                idem_key.clone(),
                                ticket.magic_number,
                                broker_order_id,
                                now_utc,
                            );
                        }
                        _ => {
                            rt.clear_in_flight(&ticket.symbol);
                            let err_msg = match &resp {
                                Ok(r) => r
                                    .error
                                    .clone()
                                    .unwrap_or_else(|| "order rejected".to_owned()),
                                Err(e) => e.to_string(),
                            };
                            log_and_emit_audit(
                                state,
                                &cfg.account_id,
                                "order_rejected",
                                &format!("symbol={} error={err_msg}", ticket.symbol),
                            );
                        }
                    }
                    if let Ok(mut store) = state.store.lock() {
                        let status = match &resp {
                            Ok(r) if r.ok => "sent_demo",
                            _ => "skipped",
                        };
                        let skip_reason = match &resp {
                            Ok(r) if r.ok => None,
                            Ok(r) => r.error.clone(),
                            Err(e) => Some(e.to_string()),
                        };
                        let _ = store.upsert_ticket(&StoredTicketRecord {
                            id: idem_key,
                            account_id: cfg.account_id.clone(),
                            strategy_id: ticket.strategy_id,
                            symbol: ticket.symbol,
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
                            correlation_group: ticket
                                .correlation_group
                                .map(|g| g.as_str().to_owned()),
                        });
                    }
                    state.emit(
                        "ticket",
                        Some(&cfg.account_id),
                        serde_json::json!({ "action": "submit_entry" }),
                    );
                    refresh_mt5_state(state, client, &mut rt, Utc::now())?;
                }
                EngineOrderAction::ModifyStopLoss {
                    symbol,
                    magic_number,
                    new_stop_loss,
                } => {
                    if let Some(pos) = rt
                        .telemetry
                        .open_positions
                        .iter()
                        .find(|p| p.symbol.eq_ignore_ascii_case(&symbol))
                    {
                        let resp = client.call(BridgeCommand::ModifySltp {
                            ticket: pos.ticket,
                            magic_number,
                            new_stop_loss,
                            new_take_profit: None,
                        });
                        if let Some(err_msg) = response_err_message(&resp) {
                            log_and_emit_audit(
                                state,
                                &cfg.account_id,
                                "modify_sl_failed",
                                &format!(
                                    "ticket={} symbol={} new_sl={} error={err_msg}",
                                    pos.ticket, pos.symbol, new_stop_loss
                                ),
                            );
                        }
                    }
                    refresh_mt5_state(state, client, &mut rt, Utc::now())?;
                }
                EngineOrderAction::ClosePosition {
                    symbol,
                    magic_number,
                    reason,
                } => {
                    if let Some(pos) = rt
                        .telemetry
                        .open_positions
                        .iter()
                        .find(|p| p.symbol.eq_ignore_ascii_case(&symbol))
                    {
                        eprintln!("[bridge] CLOSE DEMO {}: {reason}", pos.symbol);
                        pending_closes
                            .insert(pos.ticket, (pos.symbol.clone(), magic_number, reason));
                        run_mt5_pending_closes(
                            state,
                            &cfg.account_id,
                            client,
                            &mut rt,
                            &mut pending_closes,
                        )?;
                    }
                }
                EngineOrderAction::EmergencyFlattenAll { reason } => {
                    flatten_pending = Some(reason);
                    run_mt5_flatten_pass(
                        state,
                        &cfg.account_id,
                        client,
                        &mut rt,
                        &mut flatten_pending,
                        &mut flatten_attempted,
                    )?;
                    pending_closes.clear();
                }
            }
        }

        persist_snapshot(state, cfg, &rt, true);
        state.emit(
            "bridge",
            Some(&cfg.account_id),
            serde_json::json!({
                "connected": true,
                "balance": rt.telemetry.balance.to_string(),
                "equity": rt.telemetry.equity.to_string()
            }),
        );
    }
}

fn response_err_message<E: std::fmt::Display>(
    res: &Result<pg_mt5_bridge::BridgeResponse, E>,
) -> Option<String> {
    match res {
        Ok(r) if r.ok => None,
        Ok(r) => Some(
            r.error
                .clone()
                .unwrap_or_else(|| "rejected by broker".to_owned()),
        ),
        Err(err) => Some(err.to_string()),
    }
}

fn log_and_emit_audit(state: &AppState, account_id: &str, event_type: &str, detail: &str) {
    eprintln!("[bridge] {event_type}: {detail}");
    if let Ok(mut store) = state.store.lock() {
        let _ = store.log_audit_now(account_id, event_type, detail);
    }
    state.emit(
        "audit",
        Some(account_id),
        serde_json::json!({ "event_type": event_type, "detail": detail }),
    );
}

fn run_mt5_flatten_pass(
    state: &AppState,
    account_id: &str,
    client: &mut BridgeClient,
    rt: &mut LiveRuntime,
    flatten_pending: &mut Option<String>,
    flatten_attempted: &mut bool,
) -> Result<(), String> {
    let Some(reason) = flatten_pending.clone() else {
        return Ok(());
    };
    refresh_mt5_state(state, client, rt, Utc::now())?;
    if rt.telemetry.open_positions.is_empty() {
        if *flatten_attempted && rt.orchestrator.broker_state_error.is_none() {
            log_and_emit_audit(
                state,
                account_id,
                "emergency_flatten_confirmed",
                &format!("all MT5 positions confirmed flat ({reason})"),
            );
        }
        if rt.orchestrator.broker_state_error.is_none() {
            *flatten_pending = None;
            *flatten_attempted = false;
        }
        return Ok(());
    }

    *flatten_attempted = true;
    eprintln!(
        "[bridge] EMERGENCY FLATTEN ALL ({} open): {reason}",
        rt.telemetry.open_positions.len()
    );
    let targets = rt.telemetry.open_positions.clone();
    for pos in targets {
        let resp = client.call(BridgeCommand::ClosePosition {
            ticket: pos.ticket,
            magic_number: pos.magic_number,
            emergency_flatten: true,
        });
        if let Some(err_msg) = response_err_message(&resp) {
            log_and_emit_audit(
                state,
                account_id,
                "flatten_failed",
                &format!(
                    "ticket={} symbol={} error={err_msg} (will retry)",
                    pos.ticket, pos.symbol
                ),
            );
        }
    }
    refresh_mt5_state(state, client, rt, Utc::now())?;
    if rt.telemetry.open_positions.is_empty() && rt.orchestrator.broker_state_error.is_none() {
        log_and_emit_audit(
            state,
            account_id,
            "emergency_flatten_confirmed",
            &format!("all MT5 positions confirmed flat ({reason})"),
        );
        *flatten_pending = None;
        *flatten_attempted = false;
    }
    Ok(())
}

fn run_mt5_pending_closes(
    state: &AppState,
    account_id: &str,
    client: &mut BridgeClient,
    rt: &mut LiveRuntime,
    pending_closes: &mut BTreeMap<u64, (String, u64, String)>,
) -> Result<(), String> {
    refresh_mt5_state(state, client, rt, Utc::now())?;
    pending_closes.retain(|ticket, _| {
        rt.telemetry
            .open_positions
            .iter()
            .any(|p| p.ticket == *ticket)
    });
    let targets: Vec<_> = pending_closes
        .iter()
        .map(|(t, (s, m, r))| (*t, s.clone(), *m, r.clone()))
        .collect();
    for (ticket, symbol, magic_number, reason) in targets {
        let resp = client.call(BridgeCommand::ClosePosition {
            ticket,
            magic_number,
            emergency_flatten: false,
        });
        if let Some(err_msg) = response_err_message(&resp) {
            log_and_emit_audit(
                state,
                account_id,
                "close_failed",
                &format!(
                    "ticket={ticket} symbol={symbol} reason={reason} error={err_msg} (will retry)"
                ),
            );
        }
    }
    refresh_mt5_state(state, client, rt, Utc::now())?;
    pending_closes.retain(|ticket, _| {
        rt.telemetry
            .open_positions
            .iter()
            .any(|p| p.ticket == *ticket)
    });
    Ok(())
}

fn refresh_mt5_state(
    state: &AppState,
    client: &mut BridgeClient,
    rt: &mut LiveRuntime,
    now_utc: DateTime<Utc>,
) -> Result<(), String> {
    let refresh_res = {
        let mut store = state
            .store
            .lock()
            .map_err(|_| "store lock poisoned".to_owned())?;
        rt.refresh_broker_state(client, &mut *store, now_utc, false)
    };
    match refresh_res {
        Ok(_) => {
            ingest_mt5_closing_deals(state, rt);
        }
        Err(err) => {
            eprintln!("[bridge] broker state refresh failed (new entries blocked): {err}");
        }
    }
    let stale = match rt.last_reconcile_utc {
        Some(t) => (now_utc - t).num_seconds() > MAX_BROKER_STATE_AGE_SECS,
        None => true,
    };
    if stale && rt.orchestrator.broker_state_error.is_none() {
        rt.orchestrator.broker_state_error = Some(format!(
            "broker reconciliation stale (>{MAX_BROKER_STATE_AGE_SECS}s)"
        ));
    }
    Ok(())
}

fn ingest_mt5_closing_deals(state: &AppState, rt: &mut LiveRuntime) {
    if rt.last_deals.is_empty() {
        return;
    }
    let Ok(tz) = pg_core::parse_tz(&rt.config.server_tz) else {
        return;
    };
    let deals = rt.last_deals.clone();
    for deal in deals {
        let trade_id = format!("mt5-{}-deal-{}", rt.config.account_id, deal.deal_ticket);
        let already_ingested = match state.store.lock() {
            Ok(store) => store.trade_exists(&trade_id).unwrap_or(true),
            Err(_) => return,
        };
        if already_ingested {
            continue;
        }
        let closed_at_utc = match parse_broker_naive(&deal.broker_time_raw)
            .ok()
            .and_then(|naive| pg_core::broker_local_to_utc(naive, tz).ok())
        {
            Some(dt) => dt,
            None => {
                eprintln!(
                    "[bridge] skipping MT5 deal {} due to invalid broker_time_raw '{}'",
                    deal.deal_ticket, deal.broker_time_raw
                );
                continue;
            }
        };
        let fill = PortBrokerFill {
            fill_id: trade_id.clone(),
            symbol: deal.symbol.to_ascii_uppercase(),
            tag: deal.magic_number.to_string(),
            direction: Direction::Long,
            quantity: deal.volume,
            price: deal.price,
            closed_at_utc,
            hold_duration_secs: 0,
            gross_pnl_usd: deal.profit,
            commission_usd: deal.commission,
            fees_usd: deal.swap,
        };
        let net_pnl = fill.net_pnl_usd();
        let persisted = {
            let Ok(mut store) = state.store.lock() else {
                return;
            };
            let prev_comp = rt.orchestrator.compliance_state.clone();
            if let Err(err) = rt.orchestrator.on_fill(&fill, &mut *store) {
                eprintln!(
                    "[bridge] failed to record MT5 deal {} in compliance state: {err}",
                    deal.deal_ticket
                );
                continue;
            }
            let res = store.upsert_trade(&StoredTradeRecord {
                id: trade_id.clone(),
                account_id: rt.config.account_id.clone(),
                strategy_id: fill.tag.clone(),
                symbol: fill.symbol.clone(),
                direction: "long".to_owned(),
                magic_number: deal.magic_number as i64,
                lot_size: deal.volume.to_string(),
                intended_entry: deal.price.to_string(),
                actual_fill: deal.price.to_string(),
                exit_price: Some(deal.price.to_string()),
                slippage_pips: "0.00".to_owned(),
                spread_points: 0,
                gross_pnl_usd: deal.profit.to_string(),
                commission_usd: deal.commission.to_string(),
                swap_usd: deal.swap.to_string(),
                net_pnl_usd: net_pnl.to_string(),
                r_multiple: "0.00".to_owned(),
                session: "mt5".to_owned(),
                opened_at_utc: closed_at_utc.to_rfc3339(),
                closed_at_utc: Some(closed_at_utc.to_rfc3339()),
                fees_usd: "0.00".to_owned(),
                hold_duration_secs: 0,
                correlation_group: None,
            });
            if res.is_err() {
                // Roll back compliance state so retrying this deal never double-counts.
                rt.orchestrator.compliance_state = prev_comp.clone();
                let _ = store.save_compliance_state(&prev_comp);
            }
            res
        };
        if let Err(err) = persisted {
            eprintln!("[bridge] failed to persist MT5 deal {trade_id}: {err}");
            continue;
        }
        state.emit(
            "trade",
            Some(&rt.config.account_id),
            serde_json::json!({
                "fill_id": trade_id,
                "symbol": fill.symbol,
                "net_pnl_usd": net_pnl.to_string(),
            }),
        );
    }
}

fn persist_snapshot(state: &AppState, cfg: &BridgeRunnerConfig, rt: &LiveRuntime, connected: bool) {
    let open_json =
        serde_json::to_string(&rt.telemetry.open_positions).unwrap_or_else(|_| "[]".to_owned());
    let specs_vec: Vec<_> = rt.telemetry.specs.values().collect();
    let specs_json = serde_json::to_string(&specs_vec).unwrap_or_else(|_| "[]".to_owned());
    if let Ok(mut store) = state.store.lock() {
        let _ = store.save_bridge_snapshot(&BridgeSnapshotRecord {
            account_id: cfg.account_id.clone(),
            connected,
            last_heartbeat_utc: rt.telemetry.last_heartbeat_utc.map(|d| d.to_rfc3339()),
            mt5_login: cfg.expected_login,
            mt5_server: cfg.expected_server.clone(),
            trade_mode: if rt.telemetry.is_demo {
                "demo"
            } else {
                "unknown"
            }
            .to_owned(),
            balance: rt.telemetry.balance.to_string(),
            equity: rt.telemetry.equity.to_string(),
            server_tz: cfg.server_tz.clone(),
            open_positions_json: open_json,
            symbol_specs_json: specs_json,
            broker_kind: "mt5".to_owned(),
        });
    }
}

fn mark_disconnected(state: &AppState, account_id: &str, reason: &str) {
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
            broker_kind: "mt5".to_owned(),
        });
        let _ = store.log_audit_now(account_id, "bridge_disconnected", reason);
    }
    state.emit(
        "bridge",
        Some(account_id),
        serde_json::json!({ "connected": false }),
    );
}
