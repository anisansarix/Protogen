//! [`ExecutionPort`] adapter wrapping `pg_mt5_bridge::BridgeClient` without
//! introducing a circular Cargo dependency.

use chrono::{DateTime, Utc};
use pg_core::{
    broker_local_to_utc, parse_tz, BrokerKind, CorrelationGroup, LiveSymbolSpec, SignalTicket,
};
use pg_data::{Timeframe, UtcBar};
use pg_mt5_bridge::{
    convert_broker_bars_to_utc, parse_broker_naive, reconcile_startup_state,
    validate_favorable_sltp_ratchet, verify_handshake_binding, BridgeClient, BridgeCommand,
    BridgeEvent, BrokerDeal, BrokerPosition as Mt5BrokerPosition, HandshakeAck, HandshakePolicy,
    RawBrokerBar, ReconciliationReport, ReconciliationSnapshot, SCHEMA_VERSION,
};
use rust_decimal::Decimal;

use crate::port::{
    ExecutionEvent, ExecutionPort, HandshakeInfo, PortBrokerPosition, PortReconciliationReport,
};

/// Adapter exposing an MT5 loopback TCP [`BridgeClient`] as a broker-agnostic [`ExecutionPort`].
pub struct Mt5ExecutionAdapter {
    client: BridgeClient,
    policy: HandshakePolicy,
    server_tz: String,
    reconcile_lookback_days: u32,
    fallback_now_utc: DateTime<Utc>,
    cached_positions: Vec<Mt5BrokerPosition>,
    default_deviation_points: u32,
}

impl Mt5ExecutionAdapter {
    /// Creates a new [`Mt5ExecutionAdapter`] bound to one MT5 account policy.
    #[must_use]
    pub fn new(
        client: BridgeClient,
        policy: HandshakePolicy,
        server_tz: impl Into<String>,
        reconcile_lookback_days: u32,
        fallback_now_utc: DateTime<Utc>,
    ) -> Self {
        Self {
            client,
            policy,
            server_tz: server_tz.into(),
            reconcile_lookback_days,
            fallback_now_utc,
            cached_positions: Vec::new(),
            default_deviation_points: 20,
        }
    }

    /// Updates the fallback UTC clock used for timestamp conversion when raw broker time is absent.
    pub fn set_clock_utc(&mut self, now_utc: DateTime<Utc>) {
        self.fallback_now_utc = now_utc;
    }

    /// Returns a borrow of the underlying [`BridgeClient`].
    #[must_use]
    pub fn client(&self) -> &BridgeClient {
        &self.client
    }

    /// Converts an MT5 raw broker timestamp string to UTC using `self.server_tz` (fail-closed).
    fn raw_to_utc(&self, raw: &str) -> Result<DateTime<Utc>, String> {
        let naive = parse_broker_naive(raw)
            .map_err(|err| format!("invalid MT5 timestamp '{raw}': {err}"))?;
        let tz = parse_tz(&self.server_tz)
            .map_err(|err| format!("invalid MT5 server_tz '{}': {err}", self.server_tz))?;
        broker_local_to_utc(naive, tz).map_err(|err| {
            format!(
                "DST conversion failed for '{raw}' in '{}': {err}",
                self.server_tz
            )
        })
    }

    fn find_cached_position(&self, symbol: &str, tag: &str) -> Result<&Mt5BrokerPosition, String> {
        let sym_up = symbol.to_ascii_uppercase();
        let magic = tag
            .parse::<u64>()
            .map_err(|err| format!("invalid MT5 magic tag '{tag}': {err}"))?;
        self.cached_positions
            .iter()
            .find(|p| p.symbol.to_ascii_uppercase() == sym_up && p.magic_number == magic)
            .ok_or_else(|| format!("no cached MT5 position for ({sym_up}, magic={magic})"))
    }
}

/// Maps an MT5 [`Mt5BrokerPosition`] to a normalized [`PortBrokerPosition`].
#[must_use]
pub fn mt5_position_to_port_position(
    pos: &Mt5BrokerPosition,
    opened_at_utc: DateTime<Utc>,
) -> PortBrokerPosition {
    let manual = pos.magic_number == 0;
    let sym_up = pos.symbol.to_ascii_uppercase();
    let correlation_group = if sym_up.starts_with("XAU") || sym_up.starts_with("XAG") {
        CorrelationGroup::Metals
    } else {
        CorrelationGroup::FxG10
    };
    PortBrokerPosition {
        ticket_or_id: pos.ticket.to_string(),
        symbol: pos.symbol.clone(),
        direction: pos.direction,
        quantity: pos.volume,
        open_price: pos.open_price,
        stop_loss: pos.stop_loss,
        take_profit: if pos.take_profit > Decimal::ZERO {
            Some(pos.take_profit)
        } else {
            None
        },
        opened_at_utc,
        tag: if manual {
            String::new()
        } else {
            pos.magic_number.to_string()
        },
        correlation_group: Some(correlation_group),
        micro_equivalent_count: 0,
        manual,
        unrealized_pnl_usd: pos.profit + pos.swap,
    }
}

/// Converts an MT5 [`ReconciliationReport`] to a normalized [`PortReconciliationReport`].
///
/// MT5 accrued swap is mapped to `total_fees_usd` so `net_realized_pnl_usd` remains exact.
#[must_use]
pub fn mt5_report_to_port_report(
    report: &ReconciliationReport,
    opened_at_fallback_utc: DateTime<Utc>,
) -> PortReconciliationReport {
    PortReconciliationReport {
        balance: None,
        equity: None,
        managed_positions: report
            .managed_positions
            .iter()
            .map(|p| mt5_position_to_port_position(p, opened_at_fallback_utc))
            .collect(),
        manual_positions: report
            .manual_positions
            .iter()
            .map(|p| mt5_position_to_port_position(p, opened_at_fallback_utc))
            .collect(),
        unprotected_ids: report
            .unprotected_tickets
            .iter()
            .map(ToString::to_string)
            .collect(),
        anti_hedge_violations: Vec::new(),
        net_realized_pnl_usd: report.net_realized_deal_pnl,
        total_commission_usd: report.total_commission,
        total_fees_usd: report.total_swap,
        safe_to_resume_entries: report.safe_to_resume_entries,
    }
}

impl ExecutionPort for Mt5ExecutionAdapter {
    fn broker_kind(&self) -> BrokerKind {
        BrokerKind::Mt5
    }

    fn handshake(&mut self) -> Result<HandshakeInfo, String> {
        let resp = self
            .client
            .call(BridgeCommand::Handshake {
                expected_login: self.policy.expected_login,
                expected_server: self.policy.expected_server.clone(),
                require_demo: self.policy.require_demo,
                auth_token: self.policy.auth_token.clone().unwrap_or_default(),
            })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 handshake rejected".to_owned()));
        }
        let ack: HandshakeAck = serde_json::from_value(resp.data.unwrap_or_default())
            .map_err(|e| format!("invalid MT5 handshake ack: {e}"))?;
        verify_handshake_binding(&self.policy, &ack).map_err(|e| e.to_string())?;
        self.fallback_now_utc = self.raw_to_utc(&ack.server_time_raw)?;
        Ok(HandshakeInfo {
            broker_kind: BrokerKind::Mt5,
            account_name: format!("{}@{}", ack.account_login, ack.account_server),
            is_sim_or_demo: ack.is_demo,
            server_tz: self.server_tz.clone(),
            protocol_version: SCHEMA_VERSION,
        })
    }

    fn reconcile(&mut self) -> Result<PortReconciliationReport, String> {
        let resp = self
            .client
            .call(BridgeCommand::ReconcileState {
                lookback_days: self.reconcile_lookback_days,
            })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 reconcile_state failed".to_owned()));
        }
        let data = resp.data.unwrap_or_default();
        let positions: Vec<Mt5BrokerPosition> = data
            .get("positions")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("invalid MT5 positions payload: {e}"))?
            .unwrap_or_default();
        let deals: Vec<BrokerDeal> = data
            .get("deals")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("invalid MT5 deals payload: {e}"))?
            .unwrap_or_default();

        let parse_opt_dec = |k: &str| {
            data.get(k).and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<Decimal>().ok())
                    .or_else(|| v.to_string().parse::<Decimal>().ok())
            })
        };
        let balance = parse_opt_dec("balance");
        let equity = parse_opt_dec("equity");
        let snapshot = ReconciliationSnapshot {
            balance: balance.unwrap_or(Decimal::ZERO),
            equity: equity.unwrap_or(Decimal::ZERO),
            positions: positions.clone(),
            deals,
            server_time_raw: String::new(),
        };
        let report = reconcile_startup_state(&snapshot);
        self.cached_positions = positions;
        let mut out = mt5_report_to_port_report(&report, self.fallback_now_utc);
        out.balance = balance;
        out.equity = equity;
        Ok(out)
    }

    fn fetch_symbol_spec(&mut self, symbol: &str) -> Result<LiveSymbolSpec, String> {
        let sym_up = symbol.to_ascii_uppercase();
        let resp = self
            .client
            .call(BridgeCommand::GetSymbolSpec { symbol: sym_up })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 get_symbol_spec failed".to_owned()));
        }
        let data = resp
            .data
            .ok_or_else(|| "missing get_symbol_spec payload".to_owned())?;
        parse_mt5_live_symbol_spec(&data, &self.server_tz)
            .ok_or_else(|| "invalid MT5 LiveSymbolSpec payload".to_owned())
    }

    fn fetch_closed_bars(
        &mut self,
        symbol: &str,
        tf: Timeframe,
        limit: usize,
    ) -> Result<Vec<UtcBar>, String> {
        let sym_up = symbol.to_ascii_uppercase();
        let count = u32::try_from(limit).unwrap_or(u32::MAX);
        let resp = self
            .client
            .call(BridgeCommand::FetchBars {
                symbol: sym_up.clone(),
                timeframe: tf.as_str().to_owned(),
                count,
            })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 fetch_bars failed".to_owned()));
        }
        let data = resp.data.unwrap_or_default();
        let raw_bars: Vec<RawBrokerBar> = data
            .get("bars")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("invalid MT5 bars payload: {e}"))?
            .unwrap_or_default();
        let converted =
            convert_broker_bars_to_utc(&raw_bars, &self.server_tz).map_err(|e| e.to_string())?;
        Ok(converted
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
            .collect())
    }

    fn submit_bracket_entry(&mut self, ticket: &SignalTicket) -> Result<String, String> {
        if ticket.final_lot_size <= Decimal::ZERO {
            return Err("entry volume must be positive".to_owned());
        }
        if ticket.stop_loss <= Decimal::ZERO {
            return Err("mandatory broker-side stop_loss must be positive".to_owned());
        }
        let idempotency_key = format!(
            "{}-{}-{}-{}",
            ticket.account_id,
            ticket.magic_number,
            ticket.symbol,
            ticket.created_at_utc.timestamp_millis()
        );
        let resp = self
            .client
            .call(BridgeCommand::OrderSend {
                idempotency_key,
                symbol: ticket.symbol.clone(),
                direction: ticket.direction,
                volume: ticket.final_lot_size,
                stop_loss: ticket.stop_loss,
                take_profit: ticket.take_profit,
                magic_number: ticket.magic_number,
                deviation_points: self.default_deviation_points,
            })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 order_send failed".to_owned()));
        }
        // ProtoGenBridge.mq5 returns "order" (and "deal"); never mask missing IDs as "unknown".
        let ticket_val = resp
            .data
            .as_ref()
            .and_then(|d| d.get("order").or_else(|| d.get("ticket")))
            .ok_or_else(|| "MT5 order_send response missing 'order' id".to_owned())?;
        let ticket_num = ticket_val
            .as_u64()
            .or_else(|| ticket_val.as_str().and_then(|s| s.parse::<u64>().ok()))
            .ok_or_else(|| format!("invalid MT5 order id in response: {ticket_val}"))?;
        let fill_price = resp
            .data
            .as_ref()
            .and_then(|d| d.get("fill_price"))
            .and_then(serde_json::Value::as_str)
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(ticket.entry_price);
        let filled_vol = resp
            .data
            .as_ref()
            .and_then(|d| d.get("filled_volume"))
            .and_then(serde_json::Value::as_str)
            .and_then(|s| s.parse::<Decimal>().ok())
            .filter(|v| *v > Decimal::ZERO)
            .unwrap_or(ticket.final_lot_size);
        self.cached_positions.push(Mt5BrokerPosition {
            ticket: ticket_num,
            symbol: ticket.symbol.clone(),
            direction: ticket.direction,
            magic_number: ticket.magic_number,
            volume: filled_vol,
            open_price: fill_price,
            stop_loss: ticket.stop_loss,
            take_profit: ticket.take_profit.unwrap_or(Decimal::ZERO),
            profit: Decimal::ZERO,
            swap: Decimal::ZERO,
        });
        Ok(ticket_num.to_string())
    }

    fn modify_stop_loss(&mut self, symbol: &str, tag: &str, new_sl: Decimal) -> Result<(), String> {
        let pos = self.find_cached_position(symbol, tag)?.clone();
        validate_favorable_sltp_ratchet(pos.direction, pos.stop_loss, new_sl)
            .map_err(|e| e.to_string())?;
        let resp = self
            .client
            .call(BridgeCommand::ModifySltp {
                ticket: pos.ticket,
                magic_number: pos.magic_number,
                new_stop_loss: new_sl,
                new_take_profit: if pos.take_profit > Decimal::ZERO {
                    Some(pos.take_profit)
                } else {
                    None
                },
            })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 modify_sltp failed".to_owned()));
        }
        if let Some(cached) = self
            .cached_positions
            .iter_mut()
            .find(|p| p.ticket == pos.ticket)
        {
            cached.stop_loss = new_sl;
        }
        Ok(())
    }

    fn close_position(&mut self, symbol: &str, tag: &str, _reason: &str) -> Result<(), String> {
        let pos = self.find_cached_position(symbol, tag)?.clone();
        let resp = self
            .client
            .call(BridgeCommand::ClosePosition {
                ticket: pos.ticket,
                magic_number: pos.magic_number,
                emergency_flatten: false,
            })
            .map_err(|e| e.to_string())?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "MT5 close_position failed".to_owned()));
        }
        self.cached_positions.retain(|p| p.ticket != pos.ticket);
        Ok(())
    }

    fn flatten_all(&mut self, _reason: &str) -> Result<(), String> {
        let to_close = self.cached_positions.clone();
        let mut errors = Vec::new();
        for pos in to_close {
            match self.client.call(BridgeCommand::ClosePosition {
                ticket: pos.ticket,
                magic_number: pos.magic_number,
                emergency_flatten: true,
            }) {
                Ok(resp) if resp.ok => {
                    self.cached_positions.retain(|p| p.ticket != pos.ticket);
                }
                Ok(resp) => errors.push(format!(
                    "ticket {}: {}",
                    pos.ticket,
                    resp.error.unwrap_or_else(|| "close rejected".to_owned())
                )),
                Err(err) => errors.push(format!("ticket {}: {err}", pos.ticket)),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "MT5 flatten_all partial failures: {}",
                errors.join("; ")
            ))
        }
    }

    fn drain_events(&mut self) -> Result<Vec<ExecutionEvent>, String> {
        let raw_events = self.client.drain_events();
        let mut out = Vec::with_capacity(raw_events.len());
        for ev in raw_events {
            match ev {
                BridgeEvent::Heartbeat {
                    balance,
                    equity,
                    server_time_raw,
                    ..
                } => {
                    let at_utc = self.raw_to_utc(&server_time_raw)?;
                    self.fallback_now_utc = at_utc;
                    out.push(ExecutionEvent::Heartbeat {
                        at_utc,
                        balance: Some(balance),
                        equity: Some(equity),
                    });
                }
                BridgeEvent::Tick {
                    symbol,
                    bid,
                    ask,
                    server_time_raw,
                    ..
                } => {
                    let at_utc = self.raw_to_utc(&server_time_raw)?;
                    self.fallback_now_utc = at_utc;
                    out.push(ExecutionEvent::Tick {
                        symbol: symbol.to_ascii_uppercase(),
                        bid,
                        ask,
                        at_utc,
                    });
                }
            }
        }
        Ok(out)
    }
}

/// Parses an MT5 `get_symbol_spec` JSON payload into [`LiveSymbolSpec`] (fail-closed on bad timestamps).
pub(crate) fn parse_mt5_live_symbol_spec(
    data: &serde_json::Value,
    server_tz: &str,
) -> Option<LiveSymbolSpec> {
    if let Ok(direct) = serde_json::from_value::<LiveSymbolSpec>(data.clone()) {
        return Some(direct);
    }
    let get_str = |k: &str| data.get(k).and_then(serde_json::Value::as_str);
    let parse_dec = |k: &str| get_str(k)?.parse::<Decimal>().ok();
    let raw_ts = get_str("server_time_raw")?;
    let naive = parse_broker_naive(raw_ts).ok()?;
    let tz = parse_tz(server_tz).ok()?;
    let updated_at_utc = broker_local_to_utc(naive, tz).ok()?;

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
