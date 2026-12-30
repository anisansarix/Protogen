//! Deterministic in-process [`ExecutionPort`] for bar/tick replay with exact
//! `Decimal` tick fills, separate commission/fee ledgers, OCO bracket SL/TP triggers,
//! favorable-only SL ratchets, and wall-clock `16:40 ET` auto-flat.

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Utc};
use pg_core::decimal::{checked_div, checked_mul, round_money};
use pg_core::{
    is_in_flat_window, BrokerKind, CorrelationGroup, Direction, FuturesInstrumentConfig,
    LiveSymbolSpec, SessionFlatWindow, SignalTicket,
};
use pg_data::{Timeframe, UtcBar};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::port::{
    ExecutionEvent, ExecutionPort, HandshakeInfo, PortBrokerFill, PortBrokerPosition,
    PortReconciliationReport,
};

/// Configuration for [`SimExecutionPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimPortConfig {
    /// Simulated account identifier.
    pub account_name: String,
    /// Session IANA timezone (e.g., `"America/New_York"`).
    pub server_tz: String,
    /// Starting cash balance in USD.
    pub initial_balance: Decimal,
    /// Optional mandatory flat window triggering automatic flatten in `advance_clock`.
    pub session_flat_window: Option<SessionFlatWindow>,
    /// Adverse slippage applied per side in ticks on market/SL fills.
    pub slippage_ticks_per_side: Decimal,
}

#[derive(Debug, Clone)]
struct SimQuote {
    bid: Decimal,
    ask: Decimal,
    at_utc: DateTime<Utc>,
}

/// Deterministic replay adapter implementing [`ExecutionPort`].
pub struct SimExecutionPort {
    config: SimPortConfig,
    balance: Decimal,
    instruments: BTreeMap<String, FuturesInstrumentConfig>,
    quotes: BTreeMap<String, SimQuote>,
    bars: BTreeMap<(String, Timeframe), Vec<UtcBar>>,
    positions: Vec<PortBrokerPosition>,
    fills: Vec<PortBrokerFill>,
    events: VecDeque<ExecutionEvent>,
    next_order_seq: u64,
    next_fill_seq: u64,
    clock_utc: Option<DateTime<Utc>>,
}

impl SimExecutionPort {
    /// Constructs a new empty [`SimExecutionPort`] starting at `config.initial_balance`.
    #[must_use]
    pub fn new(config: SimPortConfig) -> Self {
        let balance = config.initial_balance;
        Self {
            config,
            balance,
            instruments: BTreeMap::new(),
            quotes: BTreeMap::new(),
            bars: BTreeMap::new(),
            positions: Vec::new(),
            fills: Vec::new(),
            events: VecDeque::new(),
            next_order_seq: 1,
            next_fill_seq: 1,
            clock_utc: None,
        }
    }

    /// Registers futures contract metadata for `symbol` (e.g., `"MESM26"` -> `MES` config).
    pub fn register_futures_instrument(&mut self, symbol: &str, cfg: FuturesInstrumentConfig) {
        self.instruments.insert(symbol.to_ascii_uppercase(), cfg);
    }

    /// Appends a closed historical bar to the replay cache.
    pub fn push_bar(&mut self, bar: UtcBar) {
        let key = (bar.symbol.to_ascii_uppercase(), bar.timeframe);
        self.bars.entry(key).or_default().push(bar);
    }

    /// Injects an open position directly (useful for reconciliation & anti-hedging tests).
    pub fn inject_position(&mut self, pos: PortBrokerPosition) {
        self.positions.push(pos);
    }

    /// Returns the current realized cash balance in USD.
    #[must_use]
    pub const fn balance(&self) -> Decimal {
        self.balance
    }

    /// Returns the current floating equity (balance + unrealized PnL across open positions).
    #[must_use]
    pub fn equity(&self) -> Decimal {
        let unreal: Decimal = self.positions.iter().map(|p| p.unrealized_pnl_usd).sum();
        self.balance + unreal
    }

    /// Returns all completed fills recorded so far.
    #[must_use]
    pub fn fills(&self) -> &[PortBrokerFill] {
        &self.fills
    }

    /// Advances the internal wall clock and triggers mandatory auto-flat when inside
    /// `config.session_flat_window`'s `force_flat` range (e.g., `16:40 ET`).
    pub fn advance_clock(&mut self, now_utc: DateTime<Utc>) {
        self.clock_utc = Some(now_utc);
        if let Some(win) = &self.config.session_flat_window {
            let (_halt, force_flat) = is_in_flat_window(now_utc, win);
            if force_flat && !self.positions.is_empty() {
                let _ = self.flatten_all_at("auto_flat_window", now_utc);
            }
        }
    }

    /// Processes one quote tick: updates bid/ask, marks unrealized PnL, and evaluates
    /// OCO bracket SL/TP triggers (conservative: SL wins if both are crossed on one tick).
    pub fn process_tick(
        &mut self,
        symbol: &str,
        bid: Decimal,
        ask: Decimal,
        at_utc: DateTime<Utc>,
    ) {
        let sym_up = symbol.to_ascii_uppercase();
        self.clock_utc = Some(at_utc);
        self.quotes
            .insert(sym_up.clone(), SimQuote { bid, ask, at_utc });
        self.events.push_back(ExecutionEvent::Tick {
            symbol: sym_up.clone(),
            bid,
            ask,
            at_utc,
        });

        let mut remaining = Vec::with_capacity(self.positions.len());
        let pending = std::mem::take(&mut self.positions);
        let mut to_close: Vec<(PortBrokerPosition, Decimal, bool)> = Vec::new();

        for mut pos in pending {
            if pos.symbol.to_ascii_uppercase() != sym_up {
                remaining.push(pos);
                continue;
            }
            let trigger = match pos.direction {
                Direction::Long => {
                    if pos.stop_loss > Decimal::ZERO && bid <= pos.stop_loss {
                        Some((pos.stop_loss, true))
                    } else if let Some(tp) = pos.take_profit {
                        if bid >= tp {
                            Some((tp, false))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                Direction::Short => {
                    if pos.stop_loss > Decimal::ZERO && ask >= pos.stop_loss {
                        Some((pos.stop_loss, true))
                    } else if let Some(tp) = pos.take_profit {
                        if ask <= tp {
                            Some((tp, false))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };

            if let Some((raw_px, is_sl)) = trigger {
                to_close.push((pos, raw_px, is_sl));
            } else {
                let mark = match pos.direction {
                    Direction::Long => bid,
                    Direction::Short => ask,
                };
                pos.unrealized_pnl_usd =
                    self.compute_gross_pnl(&pos, mark).unwrap_or(Decimal::ZERO);
                remaining.push(pos);
            }
        }
        self.positions = remaining;

        for (pos, raw_px, is_sl) in to_close {
            let slippage = if is_sl {
                self.slippage_price(&pos.symbol)
            } else {
                Decimal::ZERO
            };
            let fill_px = apply_adverse_exit_slippage(pos.direction, raw_px, slippage);
            let _ = self.record_position_close(pos, fill_px, at_utc);
        }

        if let Some(win) = &self.config.session_flat_window {
            let (_halt, force_flat) = is_in_flat_window(at_utc, win);
            if force_flat && !self.positions.is_empty() {
                let _ = self.flatten_all_at("auto_flat_window", at_utc);
            }
        }
    }

    fn flatten_all_at(&mut self, _reason: &str, now_utc: DateTime<Utc>) -> Result<(), String> {
        let pending = std::mem::take(&mut self.positions);
        for pos in pending {
            let exit_px = self.market_exit_price(&pos)?;
            self.record_position_close(pos, exit_px, now_utc)?;
        }
        Ok(())
    }

    fn slippage_price(&self, symbol: &str) -> Decimal {
        let tick_size = self
            .instruments
            .get(&symbol.to_ascii_uppercase())
            .map_or(Decimal::ZERO, |cfg| cfg.tick_size);
        self.config.slippage_ticks_per_side * tick_size
    }

    fn market_entry_price(&self, symbol: &str, direction: Direction, fallback: Decimal) -> Decimal {
        let sym_up = symbol.to_ascii_uppercase();
        let base = self
            .quotes
            .get(&sym_up)
            .map_or(fallback, |q| match direction {
                Direction::Long => q.ask,
                Direction::Short => q.bid,
            });
        let slip = self.slippage_price(&sym_up);
        match direction {
            Direction::Long => base + slip,
            Direction::Short => base - slip,
        }
    }

    fn market_exit_price(&self, pos: &PortBrokerPosition) -> Result<Decimal, String> {
        let sym_up = pos.symbol.to_ascii_uppercase();
        let base = self
            .quotes
            .get(&sym_up)
            .map_or(pos.open_price, |q| match pos.direction {
                Direction::Long => q.bid,
                Direction::Short => q.ask,
            });
        let slip = self.slippage_price(&sym_up);
        Ok(apply_adverse_exit_slippage(pos.direction, base, slip))
    }

    fn compute_gross_pnl(
        &self,
        pos: &PortBrokerPosition,
        exit_price: Decimal,
    ) -> Result<Decimal, String> {
        let diff = match pos.direction {
            Direction::Long => exit_price - pos.open_price,
            Direction::Short => pos.open_price - exit_price,
        };
        let sym_up = pos.symbol.to_ascii_uppercase();
        let gross = if let Some(cfg) = self.instruments.get(&sym_up) {
            let ticks = checked_div(diff, cfg.tick_size, "sim_ticks").map_err(|e| e.to_string())?;
            let per_contract = checked_mul(ticks, cfg.tick_value_usd, "sim_pnl_per_contract")
                .map_err(|e| e.to_string())?;
            checked_mul(per_contract, pos.quantity, "sim_gross_pnl").map_err(|e| e.to_string())?
        } else {
            checked_mul(diff, pos.quantity, "sim_gross_pnl_fallback").map_err(|e| e.to_string())?
        };
        Ok(round_money(gross))
    }

    fn compute_rt_costs(
        &self,
        symbol: &str,
        quantity: Decimal,
    ) -> Result<(Decimal, Decimal), String> {
        let sym_up = symbol.to_ascii_uppercase();
        let Some(cfg) = self.instruments.get(&sym_up) else {
            return Ok((Decimal::ZERO, Decimal::ZERO));
        };
        let two = Decimal::from(2_u32);
        let comm_per_contract = checked_mul(cfg.commission_per_side_usd, two, "sim_comm_rt")
            .map_err(|e| e.to_string())?;
        let exch_nfa_side = cfg.exchange_fee_per_side_usd + cfg.nfa_fee_per_side_usd;
        let fees_per_contract =
            checked_mul(exch_nfa_side, two, "sim_fees_rt").map_err(|e| e.to_string())?;

        let commission = -round_money(
            checked_mul(comm_per_contract, quantity, "sim_comm_total")
                .map_err(|e| e.to_string())?,
        );
        let fees = -round_money(
            checked_mul(fees_per_contract, quantity, "sim_fees_total")
                .map_err(|e| e.to_string())?,
        );
        Ok((commission, fees))
    }

    fn record_position_close(
        &mut self,
        pos: PortBrokerPosition,
        exit_price: Decimal,
        closed_at_utc: DateTime<Utc>,
    ) -> Result<PortBrokerFill, String> {
        let gross_pnl_usd = self.compute_gross_pnl(&pos, exit_price)?;
        let (commission_usd, fees_usd) = self.compute_rt_costs(&pos.symbol, pos.quantity)?;
        let hold_secs = (closed_at_utc - pos.opened_at_utc).num_seconds().max(0) as u64;
        let fill_id = format!("sim-fill-{:06}", self.next_fill_seq);
        self.next_fill_seq += 1;

        let fill = PortBrokerFill {
            fill_id,
            symbol: pos.symbol,
            tag: pos.tag,
            direction: pos.direction,
            quantity: pos.quantity,
            price: exit_price,
            closed_at_utc,
            hold_duration_secs: hold_secs,
            gross_pnl_usd,
            commission_usd,
            fees_usd,
        };
        self.balance = round_money(self.balance + fill.net_pnl_usd());
        self.fills.push(fill.clone());
        self.events.push_back(ExecutionEvent::Fill(fill.clone()));
        Ok(fill)
    }
}

impl ExecutionPort for SimExecutionPort {
    fn broker_kind(&self) -> BrokerKind {
        BrokerKind::Sim
    }

    fn handshake(&mut self) -> Result<HandshakeInfo, String> {
        Ok(HandshakeInfo {
            broker_kind: BrokerKind::Sim,
            account_name: self.config.account_name.clone(),
            is_sim_or_demo: true,
            server_tz: self.config.server_tz.clone(),
            protocol_version: 1,
        })
    }

    fn reconcile(&mut self) -> Result<PortReconciliationReport, String> {
        let mut managed_positions = Vec::new();
        let mut manual_positions = Vec::new();
        let mut unprotected_ids = Vec::new();
        let mut group_dirs: BTreeMap<CorrelationGroup, (bool, bool)> = BTreeMap::new();

        for pos in &self.positions {
            if pos.is_unprotected() {
                unprotected_ids.push(pos.ticket_or_id.clone());
            }
            if let Some(group) = pos.correlation_group {
                let entry = group_dirs.entry(group).or_insert((false, false));
                match pos.direction {
                    Direction::Long => entry.0 = true,
                    Direction::Short => entry.1 = true,
                }
            }
            if pos.is_manual() {
                manual_positions.push(pos.clone());
            } else {
                managed_positions.push(pos.clone());
            }
        }

        let anti_hedge_violations: Vec<String> = group_dirs
            .into_iter()
            .filter_map(|(group, (has_long, has_short))| {
                if has_long && has_short {
                    Some(format!(
                        "opposing open positions detected in correlation group '{}'",
                        group.as_str()
                    ))
                } else {
                    None
                }
            })
            .collect();

        let mut total_gross = Decimal::ZERO;
        let mut total_commission = Decimal::ZERO;
        let mut total_fees = Decimal::ZERO;
        for fill in &self.fills {
            total_gross += fill.gross_pnl_usd;
            total_commission += fill.commission_usd;
            total_fees += fill.fees_usd;
        }

        let safe_to_resume_entries = unprotected_ids.is_empty() && anti_hedge_violations.is_empty();
        Ok(PortReconciliationReport {
            balance: Some(self.balance),
            equity: Some(self.equity()),
            managed_positions,
            manual_positions,
            unprotected_ids,
            anti_hedge_violations,
            net_realized_pnl_usd: total_gross + total_commission + total_fees,
            total_commission_usd: total_commission,
            total_fees_usd: total_fees,
            safe_to_resume_entries,
        })
    }

    fn fetch_symbol_spec(&mut self, symbol: &str) -> Result<LiveSymbolSpec, String> {
        let sym_up = symbol.to_ascii_uppercase();
        let cfg = self
            .instruments
            .get(&sym_up)
            .ok_or_else(|| format!("unregistered sim symbol '{sym_up}'"))?;
        let quote = self
            .quotes
            .get(&sym_up)
            .ok_or_else(|| format!("no sim quote available for '{sym_up}'"))?;
        Ok(LiveSymbolSpec {
            symbol: sym_up,
            tick_size: cfg.tick_size,
            tick_value: cfg.tick_value_usd,
            contract_size: cfg.point_value_usd,
            volume_min: cfg.volume_min,
            volume_max: cfg.volume_max,
            volume_step: cfg.volume_step,
            stops_level_points: 1,
            digits: cfg.digits,
            bid: quote.bid,
            ask: quote.ask,
            updated_at_utc: quote.at_utc,
        })
    }

    fn fetch_closed_bars(
        &mut self,
        symbol: &str,
        tf: Timeframe,
        limit: usize,
    ) -> Result<Vec<UtcBar>, String> {
        let sym_up = symbol.to_ascii_uppercase();
        let Some(all) = self.bars.get(&(sym_up, tf)) else {
            return Ok(Vec::new());
        };
        let start = all.len().saturating_sub(limit);
        Ok(all[start..].to_vec())
    }

    fn submit_bracket_entry(&mut self, ticket: &SignalTicket) -> Result<String, String> {
        if ticket.final_lot_size <= Decimal::ZERO {
            return Err("entry quantity must be positive".to_owned());
        }
        if ticket.stop_loss <= Decimal::ZERO {
            return Err("mandatory broker-side stop_loss must be positive".to_owned());
        }
        let sym_up = ticket.symbol.to_ascii_uppercase();
        if self.instruments.contains_key(&sym_up) && ticket.contracts_u32().is_none() {
            return Err(format!(
                "futures entry quantity must be an integer, got {}",
                ticket.final_lot_size
            ));
        }

        let fill_price = self.market_entry_price(&sym_up, ticket.direction, ticket.entry_price);
        let sl_ok = match ticket.direction {
            Direction::Long => ticket.stop_loss < fill_price,
            Direction::Short => ticket.stop_loss > fill_price,
        };
        if !sl_ok {
            return Err(format!(
                "stop_loss {} is on invalid side of fill price {} for {:?}",
                ticket.stop_loss, fill_price, ticket.direction
            ));
        }
        if let Some(tp) = ticket.take_profit {
            let tp_ok = match ticket.direction {
                Direction::Long => tp > fill_price,
                Direction::Short => tp < fill_price,
            };
            if !tp_ok {
                return Err(format!(
                    "take_profit {tp} is on invalid side of fill price {fill_price} for {:?}",
                    ticket.direction
                ));
            }
        }

        let pos_id = format!("sim-pos-{:06}", self.next_order_seq);
        self.next_order_seq += 1;

        let weight = self
            .instruments
            .get(&sym_up)
            .map_or(0, |cfg| cfg.micro_equivalent_weight);
        let micro_equivalent_count = ticket.contracts_u32().unwrap_or(0).saturating_mul(weight);
        let opened_at_utc = self.clock_utc.unwrap_or(ticket.created_at_utc);
        let correlation_group = ticket.correlation_group.or_else(|| {
            self.instruments
                .get(&sym_up)
                .map(|cfg| cfg.correlation_group)
        });

        self.positions.push(PortBrokerPosition {
            ticket_or_id: pos_id.clone(),
            symbol: sym_up,
            direction: ticket.direction,
            quantity: ticket.final_lot_size,
            open_price: fill_price,
            stop_loss: ticket.stop_loss,
            take_profit: ticket.take_profit,
            opened_at_utc,
            tag: ticket.strategy_id.clone(),
            correlation_group,
            micro_equivalent_count,
            manual: false,
            unrealized_pnl_usd: Decimal::ZERO,
        });
        Ok(pos_id)
    }

    fn modify_stop_loss(&mut self, symbol: &str, tag: &str, new_sl: Decimal) -> Result<(), String> {
        if new_sl <= Decimal::ZERO {
            return Err("new_sl must be positive".to_owned());
        }
        let sym_up = symbol.to_ascii_uppercase();
        let pos = self
            .positions
            .iter_mut()
            .find(|p| p.symbol.to_ascii_uppercase() == sym_up && p.tag == tag)
            .ok_or_else(|| format!("no open sim position for ({sym_up}, {tag})"))?;

        let favorable = match pos.direction {
            Direction::Long => new_sl >= pos.stop_loss,
            Direction::Short => pos.stop_loss <= Decimal::ZERO || new_sl <= pos.stop_loss,
        };
        if !favorable {
            return Err(format!(
                "refusing unfavorable SL ratchet from {} to {new_sl} for {:?}",
                pos.stop_loss, pos.direction
            ));
        }
        pos.stop_loss = new_sl;
        Ok(())
    }

    fn close_position(&mut self, symbol: &str, tag: &str, _reason: &str) -> Result<(), String> {
        let sym_up = symbol.to_ascii_uppercase();
        let idx = self
            .positions
            .iter()
            .position(|p| p.symbol.to_ascii_uppercase() == sym_up && p.tag == tag)
            .ok_or_else(|| format!("no open sim position for ({sym_up}, {tag})"))?;
        let pos = self.positions.remove(idx);
        let exit_price = self.market_exit_price(&pos)?;
        let closed_at = self.clock_utc.unwrap_or(pos.opened_at_utc);
        let _ = self.record_position_close(pos, exit_price, closed_at)?;
        Ok(())
    }

    fn flatten_all(&mut self, reason: &str) -> Result<(), String> {
        let now = self
            .clock_utc
            .or_else(|| self.positions.first().map(|p| p.opened_at_utc))
            .unwrap_or_else(Utc::now);
        self.flatten_all_at(reason, now)
    }

    fn drain_events(&mut self) -> Result<Vec<ExecutionEvent>, String> {
        Ok(self.events.drain(..).collect())
    }
}

fn apply_adverse_exit_slippage(
    direction: Direction,
    raw_price: Decimal,
    slippage: Decimal,
) -> Decimal {
    match direction {
        Direction::Long => raw_price - slippage,
        Direction::Short => raw_price + slippage,
    }
}
