//! TDD integration tests for Wave 4A: `ExecutionPort`, `SimExecutionPort`,
//! `Mt5ExecutionAdapter`, `Nt8ExecutionAdapter`, `CrossAccountCoordinator`,
//! timer-driven `16:40 ET` auto-flat, min-hold exit deferral, netting ownership,
//! and fill recording with change-only persistence.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use pg_compliance::NewsCalendarStatus;
use pg_core::{
    BrokerKind, CorrelationGroup, Direction, FuturesInstrumentConfig, PropFirmProfile, SignalTicket,
};
use pg_data::{Timeframe, UtcBar};
use pg_engine::{
    AccountOrchestrator, CrossAccountCoordinator, EngineOrderAction, ExecutionEvent, ExecutionPort,
    FuturesBarStepInput, InMemoryStateStore, Mt5ExecutionAdapter, Nt8ExecutionAdapter,
    PortBrokerFill, PortBrokerPosition, PortReconciliationReport, SimExecutionPort, SimPortConfig,
    StateStore,
};
use pg_mt5_bridge::{
    encode_frame as mt5_encode_frame, BridgeClient, BridgeCommand, BridgeRequest, BridgeResponse,
    HandshakePolicy as Mt5HandshakePolicy, SCHEMA_VERSION as MT5_SCHEMA_VERSION,
};
use pg_nt8_bridge::{
    encode_frame as nt8_encode_frame, Nt8BridgeClient, Nt8Command, Nt8Event, Nt8EventEnvelope,
    Nt8ExecutionFill, Nt8HandshakeAck, Nt8HandshakePolicy, Nt8Position, Nt8Request, Nt8Response,
    Nt8SymbolSpec, SCHEMA_VERSION as NT8_SCHEMA_VERSION,
};
use pg_risk::check_anti_hedging;
use pg_strategy::{
    FuturesStrategy, FuturesStrategyContext, PositionSyncState, StrategyDecision,
    StrategyEntryIntent, StrategyExitReason,
};
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn load_lucid_flex_funded() -> PropFirmProfile {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../config/prop_firms/lucid_flex_50k_funded.toml");
    PropFirmProfile::from_toml_file(&p).unwrap()
}

fn load_mes() -> FuturesInstrumentConfig {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures/MES.toml");
    FuturesInstrumentConfig::from_toml_file(&p).unwrap()
}

fn load_mgc() -> FuturesInstrumentConfig {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/futures/MGC.toml");
    FuturesInstrumentConfig::from_toml_file(&p).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn mk_mes_ticket(
    account_id: &str,
    strategy_id: &str,
    direction: Direction,
    contracts: Decimal,
    entry: Decimal,
    sl: Decimal,
    tp: Option<Decimal>,
    now: DateTime<Utc>,
) -> SignalTicket {
    let mut ticket = SignalTicket::build(
        account_id.to_owned(),
        strategy_id.to_owned(),
        "MESM26".to_owned(),
        direction,
        101,
        entry,
        sl,
        tp,
        contracts,
        dec!(51.24),
        dec!(50000.00),
        now,
    )
    .unwrap();
    ticket.correlation_group = Some(CorrelationGroup::UsEquityIndex);
    ticket.estimated_rt_fees_usd = contracts * load_mes().round_trip_fees_per_contract_usd();
    ticket
}

#[allow(clippy::too_many_arguments)]
fn mk_port_pos(
    id: &str,
    symbol: &str,
    direction: Direction,
    tag: &str,
    group: CorrelationGroup,
    manual: bool,
    opened_at_utc: DateTime<Utc>,
    stop_loss: Decimal,
) -> PortBrokerPosition {
    PortBrokerPosition {
        ticket_or_id: id.to_owned(),
        symbol: symbol.to_owned(),
        direction,
        quantity: dec!(1),
        open_price: dec!(5850.00),
        stop_loss,
        take_profit: Some(dec!(5870.00)),
        opened_at_utc,
        tag: tag.to_owned(),
        correlation_group: Some(group),
        micro_equivalent_count: 1,
        manual,
        unrealized_pnl_usd: Decimal::ZERO,
    }
}

struct MockFuturesStrategy {
    id: &'static str,
    decision: StrategyDecision,
}

impl FuturesStrategy for MockFuturesStrategy {
    fn id(&self) -> &'static str {
        self.id
    }
    fn on_closed_bar(&mut self, _ctx: &FuturesStrategyContext<'_>) -> StrategyDecision {
        self.decision.clone()
    }
    fn sync_from_position(&mut self, _pos: Option<&PositionSyncState>) {}
}

#[test]
fn sim_port_executes_bracket_sl_tp_fees_and_1640_et_auto_flat() {
    let profile = load_lucid_flex_funded();
    let mes = load_mes();
    // 2026-06-15 is EDT (UTC-4): 14:00 EDT = 18:00 UTC, 16:40 EDT = 20:40 UTC.
    let t_open = Utc.with_ymd_and_hms(2026, 6, 15, 18, 0, 0).unwrap();
    let mut sim = SimExecutionPort::new(SimPortConfig {
        account_name: "Sim101".to_owned(),
        server_tz: "America/New_York".to_owned(),
        initial_balance: dec!(50000.00),
        session_flat_window: profile.session_flat_window.clone(),
        slippage_ticks_per_side: dec!(1),
    });
    sim.register_futures_instrument("MESM26", mes.clone());
    sim.process_tick("MESM26", dec!(5850.00), dec!(5850.25), t_open);

    let hs = sim.handshake().unwrap();
    assert_eq!(hs.broker_kind, BrokerKind::Sim);
    assert!(hs.is_sim_or_demo);

    // Reject missing SL and wrong-side SL.
    let bad_ticket = mk_mes_ticket(
        "lucid1",
        "ny_orb_trend",
        Direction::Long,
        dec!(2),
        dec!(5850.25),
        Decimal::ZERO,
        None,
        t_open,
    );
    assert!(sim.submit_bracket_entry(&bad_ticket).is_err());

    let wrong_sl = mk_mes_ticket(
        "lucid1",
        "ny_orb_trend",
        Direction::Long,
        dec!(2),
        dec!(5850.25),
        dec!(5860.00),
        None,
        t_open,
    );
    assert!(sim.submit_bracket_entry(&wrong_sl).is_err());

    // Valid long 2 MESM26 @ ask 5850.25 + 1 tick slippage (0.25) = 5850.50.
    let ticket = mk_mes_ticket(
        "lucid1",
        "ny_orb_trend",
        Direction::Long,
        dec!(2),
        dec!(5850.25),
        dec!(5840.50),
        Some(dec!(5860.50)),
        t_open,
    );
    let _pos_id = sim.submit_bracket_entry(&ticket).unwrap();

    // SL ratchet: widening rejected, tightening accepted.
    assert!(sim
        .modify_stop_loss("MESM26", "ny_orb_trend", dec!(5839.00))
        .is_err());
    sim.modify_stop_loss("MESM26", "ny_orb_trend", dec!(5845.50))
        .unwrap();

    // Trigger TP 30s later: 5860.50 - 5850.50 = +10.00 pts = 40 ticks * $1.25 * 2 = +$100.00 gross.
    // Fees (verified Lucid MES.toml schedule): 2 contracts * 2 sides * (comm $0.50 + exch $0.00 + nfa $0.00) = -$2.00 comm, $0.00 fees.
    let t_tp = t_open + chrono::Duration::seconds(30);
    sim.process_tick("MESM26", dec!(5860.50), dec!(5860.75), t_tp);

    let events = sim.drain_events().unwrap();
    let fill = events
        .iter()
        .find_map(|ev| match ev {
            ExecutionEvent::Fill(f) => Some(f),
            _ => None,
        })
        .expect("expected TP fill");
    assert_eq!(fill.hold_duration_secs, 30);
    assert_eq!(fill.gross_pnl_usd, dec!(100.00));
    assert_eq!(fill.commission_usd, dec!(-2.00));
    assert_eq!(fill.fees_usd, dec!(0.00));
    assert_eq!(fill.net_pnl_usd(), dec!(98.00));
    assert_eq!(sim.balance(), dec!(50098.00));

    // Open another position and advance wall-clock to 16:40 EDT (20:40 UTC) -> auto-flat!
    let t_entry2 = Utc.with_ymd_and_hms(2026, 6, 15, 20, 20, 0).unwrap();
    sim.process_tick("MESM26", dec!(5860.00), dec!(5860.25), t_entry2);
    let t2 = mk_mes_ticket(
        "lucid1",
        "ny_orb_trend",
        Direction::Long,
        dec!(1),
        dec!(5860.25),
        dec!(5850.00),
        Some(dec!(5880.00)),
        t_entry2,
    );
    sim.submit_bracket_entry(&t2).unwrap();
    assert_eq!(sim.reconcile().unwrap().managed_positions.len(), 1);

    let t_flat = Utc.with_ymd_and_hms(2026, 6, 15, 20, 40, 0).unwrap();
    sim.advance_clock(t_flat);
    assert!(sim.reconcile().unwrap().managed_positions.is_empty());
}

#[test]
fn sim_port_reconcile_flags_unprotected_and_anti_hedge_violations() {
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 18, 0, 0).unwrap();
    let mut sim = SimExecutionPort::new(SimPortConfig {
        account_name: "Sim101".to_owned(),
        server_tz: "America/New_York".to_owned(),
        initial_balance: dec!(50000.00),
        session_flat_window: None,
        slippage_ticks_per_side: dec!(0),
    });
    sim.inject_position(mk_port_pos(
        "p-1",
        "MESM26",
        Direction::Long,
        "ny_orb_trend",
        CorrelationGroup::UsEquityIndex,
        false,
        t0,
        dec!(5840.00),
    ));
    sim.inject_position(mk_port_pos(
        "p-2",
        "MNQM26",
        Direction::Short,
        "",
        CorrelationGroup::UsEquityIndex,
        true,
        t0,
        Decimal::ZERO,
    ));

    let report = sim.reconcile().unwrap();
    assert_eq!(report.managed_positions.len(), 1);
    assert_eq!(report.manual_positions.len(), 1);
    assert_eq!(report.unprotected_ids, vec!["p-2".to_owned()]);
    assert_eq!(report.anti_hedge_violations.len(), 1);
    assert!(!report.safe_to_resume_entries);
}

#[test]
fn coordinator_enforces_cross_account_anti_hedging_and_staleness_fail_closed() {
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap();
    let mut coord = CrossAccountCoordinator::new(30);
    coord.register_account("acct_a");
    coord.register_account("acct_b");

    // Initially unregistered/unreconciled sibling fails closed.
    let siblings_init = coord.sibling_exposures_for("acct_a", t0);
    let init_violations = check_anti_hedging(
        CorrelationGroup::UsEquityIndex,
        Direction::Long,
        &[],
        &siblings_init,
    );
    assert!(!init_violations.is_empty());

    // acct_b updates with a MANUAL short MNQ position in UsEquityIndex.
    coord.update_account(
        "acct_b",
        vec![mk_port_pos(
            "manual-b1",
            "MNQM26",
            Direction::Short,
            "",
            CorrelationGroup::UsEquityIndex,
            true,
            t0,
            dec!(20500.00),
        )],
        t0,
    );
    let siblings_live = coord.sibling_exposures_for("acct_a", t0 + chrono::Duration::seconds(10));
    assert!(siblings_live[0].healthy);
    // Opposing LONG UsEquityIndex blocked.
    assert!(!check_anti_hedging(
        CorrelationGroup::UsEquityIndex,
        Direction::Long,
        &[],
        &siblings_live,
    )
    .is_empty());
    // Unrelated Metals group allowed while sibling is healthy.
    assert!(check_anti_hedging(
        CorrelationGroup::Metals,
        Direction::Long,
        &[],
        &siblings_live
    )
    .is_empty());

    // Once acct_b heartbeat exceeds max age (31s > 30s), fail closed even for Metals.
    let siblings_stale = coord.sibling_exposures_for("acct_a", t0 + chrono::Duration::seconds(31));
    assert!(!siblings_stale[0].healthy);
    assert!(!check_anti_hedging(
        CorrelationGroup::Metals,
        Direction::Long,
        &[],
        &siblings_stale,
    )
    .is_empty());

    // Explicit disconnect also fails closed.
    coord.mark_disconnected("acct_b", "socket reset");
    let siblings_disc = coord.sibling_exposures_for("acct_a", t0 + chrono::Duration::seconds(10));
    assert!(!siblings_disc[0].healthy);
    assert!(!check_anti_hedging(
        CorrelationGroup::UsEquityIndex,
        Direction::Short,
        &[],
        &siblings_disc,
    )
    .is_empty());
}

#[test]
fn timer_tick_auto_flattens_at_1640_et_and_soft_dll_with_zero_bars() {
    let profile = load_lucid_flex_funded();
    // 2026-06-15 is EDT: 16:40 EDT = 20:40 UTC.
    let t_start = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let mut store = InMemoryStateStore::new();
    let mut orch = AccountOrchestrator::bootstrap("lucid1", profile, &mut store, t_start).unwrap();
    let pos = mk_port_pos(
        "p-1",
        "MESM26",
        Direction::Long,
        "ny_orb_trend",
        CorrelationGroup::UsEquityIndex,
        false,
        t_start,
        dec!(5840.00),
    );

    // Even when NOT reconciled, 16:40 ET mandatory flat MUST fire!
    let t_flat = Utc.with_ymd_and_hms(2026, 6, 15, 20, 40, 0).unwrap();
    let actions = orch
        .on_timer_tick(
            t_flat,
            dec!(50000.00),
            dec!(50000.00),
            std::slice::from_ref(&pos),
            &mut store,
        )
        .unwrap();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        &actions[0],
        EngineOrderAction::EmergencyFlattenAll { .. }
    ));

    // Soft-DLL breach triggers EmergencyFlattenAll and persists soft_dll_tripped = true.
    let t_morning = Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap();
    let mut store2 = InMemoryStateStore::new();
    let mut orch2 =
        AccountOrchestrator::bootstrap("lucid2", load_lucid_flex_funded(), &mut store2, t_morning)
            .unwrap();
    let actions2 = orch2
        .on_timer_tick(
            t_morning,
            dec!(48800.00),
            dec!(48800.00),
            &[pos],
            &mut store2,
        )
        .unwrap();
    assert!(matches!(
        actions2.as_slice(),
        [EngineOrderAction::EmergencyFlattenAll { .. }]
    ));
    let persisted = store2.load_compliance_state("lucid2").unwrap().unwrap();
    assert!(persisted.soft_dll_tripped);
}

#[test]
fn non_emergency_exit_is_deferred_until_min_hold_elapsed_and_cleared_if_closed() {
    let profile = load_lucid_flex_funded(); // min_exit_hold_seconds = 10
    let mes = load_mes();
    let t_open = Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap();
    let t_early = t_open + chrono::Duration::seconds(4);
    let t_ready = t_open + chrono::Duration::seconds(10);

    let mut store = InMemoryStateStore::new();
    let mut orch = AccountOrchestrator::bootstrap("lucid1", profile, &mut store, t_open).unwrap();
    orch.apply_port_reconciliation(
        &PortReconciliationReport {
            balance: None,
            equity: None,
            managed_positions: vec![],
            manual_positions: vec![],
            unprotected_ids: vec![],
            anti_hedge_violations: vec![],
            net_realized_pnl_usd: Decimal::ZERO,
            total_commission_usd: Decimal::ZERO,
            total_fees_usd: Decimal::ZERO,
            safe_to_resume_entries: true,
        },
        &mut store,
        t_open,
    )
    .unwrap();

    let pos = mk_port_pos(
        "p-1",
        "MES",
        Direction::Long,
        "ny_orb_trend",
        CorrelationGroup::UsEquityIndex,
        false,
        t_open,
        dec!(5840.00),
    );
    let sync = PositionSyncState {
        symbol: "MES".to_owned(),
        direction: Direction::Long,
        entry_price: dec!(5850.00),
        stop_loss: dec!(5840.00),
        take_profit: Some(dec!(5870.00)),
        opened_at_utc: t_open,
    };
    let spec = pg_core::LiveSymbolSpec {
        symbol: "MES".to_owned(),
        tick_size: dec!(0.25),
        tick_value: dec!(1.25),
        contract_size: dec!(5.00),
        volume_min: dec!(1),
        volume_max: dec!(40),
        volume_step: dec!(1),
        stops_level_points: 1,
        digits: 2,
        bid: dec!(5850.00),
        ask: dec!(5850.25),
        updated_at_utc: t_early,
    };
    let bars = vec![UtcBar::new(
        "MES".to_owned(),
        Timeframe::M5,
        t_early,
        dec!(5850.00),
        dec!(5852.00),
        dec!(5849.00),
        dec!(5851.00),
        50,
        1,
    )];
    let mut exit_strat = MockFuturesStrategy {
        id: "ny_orb_trend",
        decision: StrategyDecision::Exit(StrategyExitReason::SignalInvalidation {
            reason: "vwap flip".to_owned(),
        }),
    };

    let out = orch
        .on_closed_futures_bar(
            &FuturesBarStepInput {
                now_utc: t_early,
                current_balance: dec!(50000.00),
                current_equity: dec!(50000.00),
                instrument: &mes,
                live_spec: &spec,
                open_positions: &[],
                broker_open_positions: std::slice::from_ref(&pos),
                sibling_accounts: &[],
                managed_position: Some(&sync),
                managed_opened_at_utc: Some(t_open),
                trades_today_for_symbol: 1,
                ltf_bars: &bars,
                htf_bars: &bars,
                news_status: &NewsCalendarStatus::Unavailable, // must NOT block Lucid!
                max_tick_age_seconds: 15,
                max_allowed_spread_price: dec!(0.50),
                max_contracts_cap: 10,
                stops_level_ticks: 1,
            },
            &mut exit_strat,
            &mut store,
        )
        .unwrap();
    assert_eq!(out.order_action, EngineOrderAction::None);
    assert_eq!(orch.deferred_exits.len(), 1);
    assert!(out.notes.iter().any(|n| n.contains("deferred")));

    // Before 10s elapses, timer tick holds the deferred exit.
    let early_actions = orch
        .on_timer_tick(
            t_open + chrono::Duration::seconds(9),
            dec!(50000.00),
            dec!(50000.00),
            std::slice::from_ref(&pos),
            &mut store,
        )
        .unwrap();
    assert!(early_actions.is_empty());
    assert_eq!(orch.deferred_exits.len(), 1);

    // At 10s, timer tick fires ClosePosition!
    let ready_actions = orch
        .on_timer_tick(
            t_ready,
            dec!(50000.00),
            dec!(50000.00),
            std::slice::from_ref(&pos),
            &mut store,
        )
        .unwrap();
    assert!(matches!(
        ready_actions.as_slice(),
        [EngineOrderAction::ClosePosition { symbol, reason, .. }]
        if symbol == "MES" && reason == "vwap flip"
    ));
    assert!(orch.deferred_exits.is_empty());

    // If position closed by SL/TP before deferred exit fires, timer tick drops it cleanly.
    orch.deferred_exits.push(pg_engine::DeferredExit {
        symbol: "MES".to_owned(),
        tag: "ny_orb_trend".to_owned(),
        reason: "late exit".to_owned(),
        execute_after_utc: t_ready,
    });
    let dropped_actions = orch
        .on_timer_tick(t_ready, dec!(50000.00), dec!(50000.00), &[], &mut store)
        .unwrap();
    assert!(dropped_actions.is_empty());
    assert!(orch.deferred_exits.is_empty());
}

#[test]
fn single_strategy_owner_blocks_second_strategy_on_same_contract() {
    let profile = load_lucid_flex_funded();
    let mes = load_mes();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap();
    let mut store = InMemoryStateStore::new();
    let mut orch = AccountOrchestrator::bootstrap("lucid1", profile, &mut store, t0).unwrap();
    let existing = mk_port_pos(
        "p-owner",
        "MES",
        Direction::Long,
        "ny_orb_trend",
        CorrelationGroup::UsEquityIndex,
        false,
        t0,
        dec!(5840.00),
    );
    orch.apply_port_reconciliation(
        &PortReconciliationReport {
            balance: None,
            equity: None,
            managed_positions: vec![existing.clone()],
            manual_positions: vec![],
            unprotected_ids: vec![],
            anti_hedge_violations: vec![],
            net_realized_pnl_usd: Decimal::ZERO,
            total_commission_usd: Decimal::ZERO,
            total_fees_usd: Decimal::ZERO,
            safe_to_resume_entries: true,
        },
        &mut store,
        t0,
    )
    .unwrap();
    assert_eq!(store.load_open_positions("lucid1").unwrap().len(), 1);

    let spec = pg_core::LiveSymbolSpec {
        symbol: "MES".to_owned(),
        tick_size: dec!(0.25),
        tick_value: dec!(1.25),
        contract_size: dec!(5.00),
        volume_min: dec!(1),
        volume_max: dec!(40),
        volume_step: dec!(1),
        stops_level_points: 1,
        digits: 2,
        bid: dec!(5850.00),
        ask: dec!(5850.25),
        updated_at_utc: t0,
    };
    let bars = vec![UtcBar::new(
        "MES".to_owned(),
        Timeframe::M5,
        t0,
        dec!(5850.00),
        dec!(5852.00),
        dec!(5849.00),
        dec!(5851.00),
        50,
        1,
    )];
    let mut second_strat = MockFuturesStrategy {
        id: "vwap_prevday_fade",
        decision: StrategyDecision::Enter(StrategyEntryIntent {
            strategy_id: "vwap_prevday_fade".to_owned(),
            symbol: "MES".to_owned(),
            direction: Direction::Long,
            entry_price: dec!(5850.25),
            stop_loss: dec!(5845.25),
            take_profit: Some(dec!(5860.25)),
            reason: "competing entry".to_owned(),
        }),
    };
    let out = orch
        .on_closed_futures_bar(
            &FuturesBarStepInput {
                now_utc: t0,
                current_balance: dec!(50000.00),
                current_equity: dec!(50000.00),
                instrument: &mes,
                live_spec: &spec,
                open_positions: &[],
                broker_open_positions: &[existing],
                sibling_accounts: &[],
                managed_position: None,
                managed_opened_at_utc: None,
                trades_today_for_symbol: 0,
                ltf_bars: &bars,
                htf_bars: &bars,
                news_status: &NewsCalendarStatus::Unavailable,
                max_tick_age_seconds: 15,
                max_allowed_spread_price: dec!(0.50),
                max_contracts_cap: 10,
                stops_level_ticks: 1,
            },
            &mut second_strat,
            &mut store,
        )
        .unwrap();
    assert_eq!(out.order_action, EngineOrderAction::None);
    assert!(out.notes.iter().any(|n| n.contains("owned by")));
}

#[test]
fn record_fill_updates_microscalp_latch_and_persists_atomically() {
    let profile = load_lucid_flex_funded();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap();
    let mut store = InMemoryStateStore::new();
    let mut orch = AccountOrchestrator::bootstrap("lucid1", profile, &mut store, t0).unwrap();

    let fill = PortBrokerFill {
        fill_id: "f-ms-1".to_owned(),
        symbol: "MESM26".to_owned(),
        tag: "ny_orb_trend".to_owned(),
        direction: Direction::Long,
        quantity: dec!(2),
        price: dec!(5860.00),
        closed_at_utc: t0,
        hold_duration_secs: 3, // <= 5s microscalp!
        gross_pnl_usd: dec!(100.00),
        commission_usd: dec!(-1.00),
        fees_usd: dec!(-1.48),
    };
    let persisted = orch.record_fill(&fill, &mut store).unwrap();
    assert!(persisted);
    assert!(orch.compliance_state.microscalp_halt_latched);
    assert_eq!(orch.compliance_state.cycle_profit_usd, dec!(97.52));

    let reloaded = store.load_compliance_state("lucid1").unwrap().unwrap();
    assert!(reloaded.microscalp_halt_latched);
    assert_eq!(reloaded.microscalp_profit_usd, dec!(97.52));
}

#[test]
fn nt8_execution_adapter_full_mock_peer_lifecycle() {
    let ts = Utc.with_ymd_and_hms(2026, 6, 15, 15, 0, 0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let req: Nt8Request = pg_nt8_bridge::decode_frame(line.as_bytes()).unwrap();
            let data = match req.cmd {
                Nt8Command::Handshake { .. } => {
                    let ack = Nt8HandshakeAck {
                        account_name: "Sim101".to_owned(),
                        is_sim: true,
                        connection_name: "Simulator".to_owned(),
                        currency: "USD".to_owned(),
                        balance: dec!(50000.00),
                        equity: dec!(50000.00),
                        protocol_version: NT8_SCHEMA_VERSION,
                        timestamp_utc: ts,
                        auth_token: String::new(),
                    };
                    serde_json::to_value(ack).unwrap()
                }
                Nt8Command::ReconcileState { .. } => {
                    let pos = Nt8Position {
                        position_id: "nt8-1".to_owned(),
                        symbol: "MESM26".to_owned(),
                        direction: Direction::Long,
                        quantity: 1,
                        open_price: dec!(5850.00),
                        stop_loss: dec!(5840.00),
                        take_profit: Some(dec!(5870.00)),
                        opened_at_utc: ts,
                        signal_tag: "ny_orb_trend".to_owned(),
                        correlation_group: Some(CorrelationGroup::UsEquityIndex),
                        micro_equivalent_count: 1,
                        manual: false,
                        unrealized_pnl_usd: dec!(12.50),
                    };
                    serde_json::json!({
                        "account_name": "Sim101",
                        "balance": "50000.00",
                        "equity": "50012.50",
                        "positions": [pos],
                        "fills": [],
                        "timestamp_utc": ts
                    })
                }
                Nt8Command::GetSymbolSpec { symbol } => {
                    let spec = Nt8SymbolSpec {
                        symbol,
                        root_symbol: "MES".to_owned(),
                        exchange: "CME".to_owned(),
                        tick_size: dec!(0.25),
                        tick_value_usd: dec!(1.25),
                        point_value_usd: dec!(5.00),
                        micro_equivalent_weight: 1,
                        bid: dec!(5850.00),
                        ask: dec!(5850.25),
                    };
                    serde_json::to_value(spec).unwrap()
                }
                Nt8Command::SubmitEntryBracket { .. } => {
                    let fill_ev = Nt8EventEnvelope {
                        kind: "event".to_owned(),
                        schema_version: NT8_SCHEMA_VERSION,
                        event: Nt8Event::ExecutionFill(Nt8ExecutionFill {
                            fill_id: "fill-9".to_owned(),
                            position_id: "nt8-2".to_owned(),
                            symbol: "MESM26".to_owned(),
                            signal_tag: "ny_orb_trend".to_owned(),
                            direction: Direction::Long,
                            quantity: 1,
                            price: dec!(5850.25),
                            opened_at_utc: Some(ts),
                            closed_at_utc: ts + chrono::Duration::seconds(45),
                            hold_duration_secs: 45,
                            gross_pnl_usd: dec!(25.00),
                            commission_usd: dec!(-0.50),
                            fees_usd: dec!(-0.74),
                        }),
                    };
                    stream
                        .write_all(&nt8_encode_frame(&fill_ev).unwrap())
                        .unwrap();
                    serde_json::json!({ "order_id": "nt8-2", "symbol": "MESM26", "quantity": 1, "oco_group": "oco-1" })
                }
                Nt8Command::ModifySl { .. }
                | Nt8Command::ClosePosition { .. }
                | Nt8Command::FlattenAll { .. } => serde_json::json!({ "ok": true }),
                Nt8Command::FetchBars { .. } => serde_json::json!([]),
            };
            let resp = Nt8Response {
                kind: "response".to_owned(),
                schema_version: NT8_SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(data),
                error: None,
            };
            stream.write_all(&nt8_encode_frame(&resp).unwrap()).unwrap();
            stream.flush().unwrap();
        }
    });

    let client = Nt8BridgeClient::connect("127.0.0.1", port, Duration::from_secs(2)).unwrap();
    let mut adapter = Nt8ExecutionAdapter::new(
        client,
        Nt8HandshakePolicy {
            expected_account: "Sim101".to_owned(),
            require_sim: true,
            auth_token: None,
        },
        "America/New_York",
        7,
        ts,
    );
    assert_eq!(adapter.broker_kind(), BrokerKind::Nt8);
    let hs = adapter.handshake().unwrap();
    assert!(hs.is_sim_or_demo);
    let rec = adapter.reconcile().unwrap();
    assert!(rec.safe_to_resume_entries);
    assert_eq!(rec.managed_positions.len(), 1);
    let spec = adapter.fetch_symbol_spec("MESM26").unwrap();
    assert_eq!(spec.tick_size, dec!(0.25));

    let ticket = mk_mes_ticket(
        "lucid1",
        "ny_orb_trend",
        Direction::Long,
        dec!(1),
        dec!(5850.25),
        dec!(5840.25),
        Some(dec!(5865.25)),
        ts,
    );
    let order_id = adapter.submit_bracket_entry(&ticket).unwrap();
    assert_eq!(order_id, "nt8-2");
    adapter
        .modify_stop_loss("MESM26", "ny_orb_trend", dec!(5845.00))
        .unwrap();
    adapter
        .close_position("MESM26", "ny_orb_trend", "test")
        .unwrap();
    adapter.flatten_all("cutoff_1640_et").unwrap();

    let events = adapter.drain_events().unwrap();
    assert!(events
        .iter()
        .any(|ev| matches!(ev, ExecutionEvent::Fill(f) if f.net_pnl_usd() == dec!(23.76))));

    drop(adapter);
    handle.join().unwrap();
}

#[test]
fn mt5_execution_adapter_full_mock_peer_lifecycle() {
    let ts = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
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
                    "positions": [{
                        "ticket": 77,
                        "symbol": "XAUUSD",
                        "direction": "long",
                        "magic_number": 555,
                        "volume": "0.10",
                        "open_price": "2350.00",
                        "stop_loss": "2340.00",
                        "take_profit": "2370.00",
                        "profit": "10.00",
                        "swap": "-0.50"
                    }],
                    "deals": []
                }),
                BridgeCommand::OrderSend { .. } => {
                    serde_json::json!({ "retcode": 10009, "order": 88, "deal": 88, "filled_volume": "0.10", "fill_price": "2350.00", "comment": "ok" })
                }
                BridgeCommand::ModifySltp { .. } | BridgeCommand::ClosePosition { .. } => {
                    serde_json::json!({ "ok": true })
                }
                _ => serde_json::json!({}),
            };
            let resp = BridgeResponse {
                kind: "response".to_owned(),
                schema_version: MT5_SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(data),
                error: None,
            };
            stream.write_all(&mt5_encode_frame(&resp).unwrap()).unwrap();
            stream.flush().unwrap();
        }
    });

    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let client = BridgeClient::from_stream(stream, Duration::from_secs(2)).unwrap();
    let mut adapter = Mt5ExecutionAdapter::new(
        client,
        Mt5HandshakePolicy {
            expected_login: 90241855,
            expected_server: "FundingPips-Demo".to_owned(),
            require_demo: true,
            auth_token: None,
        },
        "Europe/Athens",
        7,
        ts,
    );
    assert_eq!(adapter.broker_kind(), BrokerKind::Mt5);
    assert!(adapter.handshake().unwrap().is_sim_or_demo);
    let rec = adapter.reconcile().unwrap();
    assert!(rec.safe_to_resume_entries);
    assert_eq!(rec.managed_positions.len(), 1);
    assert_eq!(
        rec.managed_positions[0].correlation_group,
        Some(CorrelationGroup::Metals)
    );
    assert!(adapter
        .modify_stop_loss("XAUUSD", "555", dec!(2335.00))
        .is_err());
    adapter
        .modify_stop_loss("XAUUSD", "555", dec!(2345.00))
        .unwrap();
    adapter.flatten_all("test_flatten").unwrap();

    drop(adapter);
    handle.join().unwrap();
}

proptest! {
    #[test]
    fn prop_sim_port_fee_accounting_and_balance_delta_exact(
        ticks_move in -40i64..40i64,
        qty in 1u32..5u32,
    ) {
        let mgc = load_mgc();
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
        let mut sim = SimExecutionPort::new(SimPortConfig {
            account_name: "SimProp".to_owned(),
            server_tz: "America/New_York".to_owned(),
            initial_balance: dec!(50000.00),
            session_flat_window: None,
            slippage_ticks_per_side: dec!(0),
        });
        sim.register_futures_instrument("MGCG26", mgc.clone());
        let entry = dec!(2350.0);
        sim.process_tick("MGCG26", entry, entry, t0);
        let mut ticket = SignalTicket::build(
            "prop".to_owned(),
            "gold_ny_pullback".to_owned(),
            "MGCG26".to_owned(),
            Direction::Long,
            1,
            entry,
            dec!(2340.0),
            None,
            Decimal::from(qty),
            dec!(100.00),
            dec!(50000.00),
            t0,
        )
        .unwrap();
        ticket.correlation_group = Some(CorrelationGroup::Metals);
        sim.submit_bracket_entry(&ticket).unwrap();

        let exit_px = entry + Decimal::from(ticks_move) * mgc.tick_size;
        let t1 = t0 + chrono::Duration::seconds(120);
        sim.process_tick("MGCG26", exit_px, exit_px, t1);
        sim.close_position("MGCG26", "gold_ny_pullback", "prop").unwrap();

        let events = sim.drain_events().unwrap();
        let fill = events.iter().find_map(|ev| match ev {
            ExecutionEvent::Fill(f) => Some(f),
            _ => None,
        }).unwrap();
        prop_assert_eq!(fill.net_pnl_usd(), fill.gross_pnl_usd + fill.commission_usd + fill.fees_usd);
        prop_assert_eq!(sim.balance() - dec!(50000.00), fill.net_pnl_usd());
    }
}
