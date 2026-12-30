//! [`ExecutionPort`] adapter wrapping `pg_nt8_bridge::Nt8BridgeClient` without
//! introducing a circular Cargo dependency.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use pg_core::{BrokerKind, LiveSymbolSpec, SignalTicket};
use pg_data::{Timeframe, UtcBar};
use pg_nt8_bridge::{
    BracketEntryRequest, ModifySlRequest, Nt8Bar, Nt8BridgeClient, Nt8Event, Nt8ExecutionFill,
    Nt8HandshakePolicy, Nt8Position, Nt8ReconciliationReport, Nt8SymbolSpec,
};
use rust_decimal::Decimal;

use crate::port::{
    ExecutionEvent, ExecutionPort, HandshakeInfo, PortBrokerFill, PortBrokerPosition,
    PortReconciliationReport,
};

/// Adapter exposing a NinjaTrader 8 [`Nt8BridgeClient`] as a broker-agnostic [`ExecutionPort`].
pub struct Nt8ExecutionAdapter {
    client: Nt8BridgeClient,
    policy: Nt8HandshakePolicy,
    server_tz: String,
    reconcile_lookback_days: u32,
    last_time_utc: DateTime<Utc>,
    cached_positions: Vec<Nt8Position>,
    cached_specs: BTreeMap<String, Nt8SymbolSpec>,
    min_stop_ticks: u32,
}

/// Alias matching the plan name `Nt8ExecutionPort`.
pub type Nt8ExecutionPort = Nt8ExecutionAdapter;

impl Nt8ExecutionAdapter {
    /// Creates a new [`Nt8ExecutionAdapter`] bound to one NT8 account policy (`require_sim = true` recommended).
    #[must_use]
    pub fn new(
        client: Nt8BridgeClient,
        policy: Nt8HandshakePolicy,
        server_tz: impl Into<String>,
        reconcile_lookback_days: u32,
        initial_utc: DateTime<Utc>,
    ) -> Self {
        Self {
            client,
            policy,
            server_tz: server_tz.into(),
            reconcile_lookback_days,
            last_time_utc: initial_utc,
            cached_positions: Vec::new(),
            cached_specs: BTreeMap::new(),
            min_stop_ticks: 1,
        }
    }

    /// Configures the minimum stop distance (in ticks) verified on bracket entries.
    pub fn set_min_stop_ticks(&mut self, ticks: u32) {
        self.min_stop_ticks = ticks.max(1);
    }

    /// Returns a borrow of the underlying [`Nt8BridgeClient`].
    #[must_use]
    pub fn client(&self) -> &Nt8BridgeClient {
        &self.client
    }

    fn find_cached_position(&self, symbol: &str, tag: &str) -> Result<&Nt8Position, String> {
        let sym_up = symbol.to_ascii_uppercase();
        self.cached_positions
            .iter()
            .find(|p| p.symbol.to_ascii_uppercase() == sym_up && p.signal_tag == tag)
            .ok_or_else(|| format!("no cached NT8 position for ({sym_up}, tag='{tag}')"))
    }
}

/// Maps an [`Nt8Position`] to a normalized [`PortBrokerPosition`].
#[must_use]
pub fn nt8_position_to_port_position(pos: &Nt8Position) -> PortBrokerPosition {
    PortBrokerPosition {
        ticket_or_id: pos.position_id.clone(),
        symbol: pos.symbol.clone(),
        direction: pos.direction,
        quantity: Decimal::from(pos.quantity),
        open_price: pos.open_price,
        stop_loss: pos.stop_loss,
        take_profit: pos.take_profit,
        opened_at_utc: pos.opened_at_utc,
        tag: pos.signal_tag.clone(),
        correlation_group: pos.correlation_group,
        micro_equivalent_count: pos.micro_equivalent_count,
        manual: pos.is_manual(),
        unrealized_pnl_usd: pos.unrealized_pnl_usd,
    }
}

/// Maps an [`Nt8ExecutionFill`] to a normalized [`PortBrokerFill`].
#[must_use]
pub fn nt8_fill_to_port_fill(fill: &Nt8ExecutionFill) -> PortBrokerFill {
    PortBrokerFill {
        fill_id: fill.fill_id.clone(),
        symbol: fill.symbol.clone(),
        tag: fill.signal_tag.clone(),
        direction: fill.direction,
        quantity: Decimal::from(fill.quantity),
        price: fill.price,
        closed_at_utc: fill.closed_at_utc,
        hold_duration_secs: fill.hold_duration_secs,
        gross_pnl_usd: fill.gross_pnl_usd,
        commission_usd: fill.commission_usd,
        fees_usd: fill.fees_usd,
    }
}

/// Maps an [`Nt8ReconciliationReport`] to a normalized [`PortReconciliationReport`].
#[must_use]
pub fn nt8_report_to_port_report(report: &Nt8ReconciliationReport) -> PortReconciliationReport {
    PortReconciliationReport {
        balance: Some(report.balance),
        equity: Some(report.equity),
        managed_positions: report
            .managed_positions
            .iter()
            .map(nt8_position_to_port_position)
            .collect(),
        manual_positions: report
            .manual_positions
            .iter()
            .map(nt8_position_to_port_position)
            .collect(),
        unprotected_ids: report.unprotected_ids.clone(),
        anti_hedge_violations: report.anti_hedge_violations.clone(),
        net_realized_pnl_usd: report.net_realized_pnl_usd,
        total_commission_usd: report.total_commission_usd,
        total_fees_usd: report.total_fees_usd,
        safe_to_resume_entries: report.safe_to_resume_entries,
    }
}

/// Maps an [`Nt8SymbolSpec`] to a normalized [`LiveSymbolSpec`].
#[must_use]
pub fn nt8_spec_to_live_spec(
    spec: &Nt8SymbolSpec,
    updated_at_utc: DateTime<Utc>,
) -> LiveSymbolSpec {
    let digits = u8::try_from(spec.tick_size.normalize().scale()).unwrap_or(2);
    LiveSymbolSpec {
        symbol: spec.symbol.to_ascii_uppercase(),
        tick_size: spec.tick_size,
        tick_value: spec.tick_value_usd,
        contract_size: spec.point_value_usd,
        volume_min: Decimal::ONE,
        volume_max: Decimal::from(1000_u32),
        volume_step: Decimal::ONE,
        stops_level_points: 1,
        digits,
        bid: spec.bid,
        ask: spec.ask,
        updated_at_utc,
    }
}

/// Maps an [`Nt8Bar`] to a normalized [`UtcBar`].
#[must_use]
pub fn nt8_bar_to_utc_bar(bar: Nt8Bar, tf: Timeframe) -> UtcBar {
    UtcBar::new(
        bar.symbol.to_ascii_uppercase(),
        tf,
        bar.timestamp_utc,
        bar.open,
        bar.high,
        bar.low,
        bar.close,
        bar.volume,
        0,
    )
}

impl ExecutionPort for Nt8ExecutionAdapter {
    fn broker_kind(&self) -> BrokerKind {
        BrokerKind::Nt8
    }

    fn handshake(&mut self) -> Result<HandshakeInfo, String> {
        let ack = self
            .client
            .handshake(&self.policy)
            .map_err(|e| e.to_string())?;
        self.last_time_utc = ack.timestamp_utc;
        Ok(HandshakeInfo {
            broker_kind: BrokerKind::Nt8,
            account_name: ack.account_name,
            is_sim_or_demo: ack.is_sim,
            server_tz: self.server_tz.clone(),
            protocol_version: ack.protocol_version,
        })
    }

    fn reconcile(&mut self) -> Result<PortReconciliationReport, String> {
        let report = self
            .client
            .reconcile_state(self.reconcile_lookback_days)
            .map_err(|e| e.to_string())?;
        let mut all = report.managed_positions.clone();
        all.extend(report.manual_positions.iter().cloned());
        self.cached_positions = all;
        Ok(nt8_report_to_port_report(&report))
    }

    fn fetch_symbol_spec(&mut self, symbol: &str) -> Result<LiveSymbolSpec, String> {
        let sym_up = symbol.to_ascii_uppercase();
        let spec = self
            .client
            .get_symbol_spec(&sym_up)
            .map_err(|e| e.to_string())?;
        self.cached_specs.insert(sym_up, spec.clone());
        Ok(nt8_spec_to_live_spec(&spec, self.last_time_utc))
    }

    fn fetch_closed_bars(
        &mut self,
        symbol: &str,
        tf: Timeframe,
        limit: usize,
    ) -> Result<Vec<UtcBar>, String> {
        let count = u32::try_from(limit).unwrap_or(u32::MAX);
        let bars = self
            .client
            .fetch_bars(symbol, tf.as_str(), count)
            .map_err(|e| e.to_string())?;
        Ok(bars
            .into_iter()
            .map(|b| nt8_bar_to_utc_bar(b, tf))
            .collect())
    }

    fn submit_bracket_entry(&mut self, ticket: &SignalTicket) -> Result<String, String> {
        let quantity = ticket.contracts_u32().filter(|q| *q >= 1).ok_or_else(|| {
            format!(
                "NT8 entry quantity must be an integer >= 1, got {}",
                ticket.final_lot_size
            )
        })?;
        let sym_up = ticket.symbol.to_ascii_uppercase();
        let tick_size = self
            .cached_specs
            .get(&sym_up)
            .map(|s| s.tick_size)
            .ok_or_else(|| {
                format!(
                    "missing cached NT8 symbol spec for '{sym_up}': call fetch_symbol_spec before entry"
                )
            })?;
        let ts_ms = ticket.created_at_utc.timestamp_millis();
        let req = BracketEntryRequest {
            idempotency_key: format!(
                "{}-{}-{sym_up}-{ts_ms}",
                ticket.account_id, ticket.strategy_id
            ),
            symbol: sym_up,
            direction: ticket.direction,
            quantity,
            reference_price: ticket.entry_price,
            stop_loss: ticket.stop_loss,
            take_profit: ticket.take_profit,
            min_stop_ticks: self.min_stop_ticks,
            tick_size,
            signal_tag: ticket.strategy_id.clone(),
            oco_group: format!("oco-{}-{ts_ms}", ticket.magic_number),
        };
        let resp = self
            .client
            .submit_entry_bracket(&req)
            .map_err(|e| e.to_string())?;
        let pos_id = resp
            .data
            .as_ref()
            .and_then(|d| d.get("order_id").or_else(|| d.get("position_id")))
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "NT8 submit_entry_bracket response missing 'order_id'".to_owned())?;
        self.cached_positions.push(Nt8Position {
            position_id: pos_id.clone(),
            symbol: req.symbol,
            correlation_group: ticket.correlation_group,
            direction: req.direction,
            quantity,
            open_price: ticket.entry_price,
            stop_loss: ticket.stop_loss,
            take_profit: ticket.take_profit,
            signal_tag: req.signal_tag,
            micro_equivalent_count: quantity,
            manual: false,
            unrealized_pnl_usd: Decimal::ZERO,
            opened_at_utc: ticket.created_at_utc,
        });
        Ok(pos_id)
    }

    fn modify_stop_loss(&mut self, symbol: &str, tag: &str, new_sl: Decimal) -> Result<(), String> {
        let pos = self.find_cached_position(symbol, tag)?.clone();
        let req = ModifySlRequest {
            position_id: pos.position_id.clone(),
            symbol: pos.symbol.clone(),
            signal_tag: pos.signal_tag.clone(),
            direction: pos.direction,
            current_stop_loss: pos.stop_loss,
            new_stop_loss: new_sl,
        };
        self.client.modify_sl(&req).map_err(|e| e.to_string())?;
        if let Some(cached) = self
            .cached_positions
            .iter_mut()
            .find(|p| p.position_id == pos.position_id)
        {
            cached.stop_loss = new_sl;
        }
        Ok(())
    }

    fn close_position(&mut self, symbol: &str, tag: &str, _reason: &str) -> Result<(), String> {
        let pos = self.find_cached_position(symbol, tag)?.clone();
        self.client
            .close_position(&pos.position_id, &pos.symbol, &pos.signal_tag, false)
            .map_err(|e| e.to_string())?;
        self.cached_positions
            .retain(|p| p.position_id != pos.position_id);
        Ok(())
    }

    fn flatten_all(&mut self, reason: &str) -> Result<(), String> {
        self.client.flatten_all(reason).map_err(|e| e.to_string())?;
        self.cached_positions.clear();
        Ok(())
    }

    fn drain_events(&mut self) -> Result<Vec<ExecutionEvent>, String> {
        let events = self.client.drain_events();
        let mut out = Vec::with_capacity(events.len());
        for ev in events {
            match ev {
                Nt8Event::Heartbeat {
                    balance,
                    equity,
                    timestamp_utc,
                    ..
                } => {
                    self.last_time_utc = timestamp_utc;
                    out.push(ExecutionEvent::Heartbeat {
                        at_utc: timestamp_utc,
                        balance: Some(balance),
                        equity: Some(equity),
                    });
                }
                Nt8Event::Tick {
                    symbol,
                    bid,
                    ask,
                    timestamp_utc,
                    ..
                } => {
                    self.last_time_utc = timestamp_utc;
                    out.push(ExecutionEvent::Tick {
                        symbol: symbol.to_ascii_uppercase(),
                        bid,
                        ask,
                        at_utc: timestamp_utc,
                    });
                }
                Nt8Event::BarClosed(bar) => {
                    let tf = bar.timeframe.parse::<Timeframe>().unwrap_or(Timeframe::M1);
                    self.last_time_utc = bar.timestamp_utc;
                    out.push(ExecutionEvent::BarClosed(nt8_bar_to_utc_bar(bar, tf)));
                }
                Nt8Event::ExecutionFill(fill) => {
                    self.last_time_utc = fill.closed_at_utc;
                    out.push(ExecutionEvent::Fill(nt8_fill_to_port_fill(&fill)));
                }
            }
        }
        Ok(out)
    }
}
