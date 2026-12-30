//! Broker-agnostic execution port contract shared by `SimExecutionPort`,
//! `Mt5ExecutionAdapter`, and `Nt8ExecutionAdapter`.

use chrono::{DateTime, Utc};
use pg_core::{
    BrokerKind, CorrelationGroup, Currency, Direction, LiveSymbolSpec, OpenPosition, SignalTicket,
};
use pg_data::{Timeframe, UtcBar};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Normalized open broker position returned across MT5, NT8, and sim adapters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBrokerPosition {
    /// Broker ticket ID (MT5) or position identifier (NT8/sim).
    pub ticket_or_id: String,
    /// Explicit instrument or contract symbol (e.g., `"EURUSD"`, `"MESM26"`).
    pub symbol: String,
    /// Position direction.
    pub direction: Direction,
    /// Open quantity (lots for FX, integer contracts for futures).
    pub quantity: Decimal,
    /// Average entry price.
    pub open_price: Decimal,
    /// Active broker-side Stop-Loss (`0` indicates an unprotected position!).
    pub stop_loss: Decimal,
    /// Optional active broker-side Take-Profit.
    pub take_profit: Option<Decimal>,
    /// UTC timestamp when the position was opened.
    pub opened_at_utc: DateTime<Utc>,
    /// Strategy ownership tag (magic number string on MT5, signal tag on NT8/sim).
    pub tag: String,
    /// Correlation group used for exposure and anti-hedging checks.
    #[serde(default)]
    pub correlation_group: Option<CorrelationGroup>,
    /// Micro-equivalent contract count (`1 * qty` micro, `10 * qty` mini, `0` FX).
    #[serde(default)]
    pub micro_equivalent_count: u32,
    /// `true` when entered manually or outside ProtoGen control.
    #[serde(default)]
    pub manual: bool,
    /// Current unrealized PnL in USD.
    pub unrealized_pnl_usd: Decimal,
}

impl PortBrokerPosition {
    /// Returns `true` when this position is manual / unmanaged by ProtoGen.
    #[must_use]
    pub fn is_manual(&self) -> bool {
        self.manual || self.tag.trim().is_empty()
    }

    /// Returns `true` when the position lacks a broker-side Stop-Loss (`<= 0`).
    #[must_use]
    pub fn is_unprotected(&self) -> bool {
        self.stop_loss <= Decimal::ZERO
    }

    /// Converts this broker position into a risk-engine [`OpenPosition`] snapshot.
    #[must_use]
    pub fn to_open_position(
        &self,
        risk_pct: Decimal,
        base_currency: Currency,
        quote_currency: Currency,
    ) -> OpenPosition {
        OpenPosition {
            symbol: self.symbol.clone(),
            base_currency,
            quote_currency,
            direction: self.direction,
            risk_pct,
            correlation_group: self.correlation_group,
            micro_equivalent_count: self.micro_equivalent_count,
        }
    }
}

/// Type alias matching the normalized broker position concept.
pub type BrokerPosition = PortBrokerPosition;

/// Normalized closed execution fill reported by any broker adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBrokerFill {
    /// Unique fill/deal identifier.
    pub fill_id: String,
    /// Instrument or contract symbol.
    pub symbol: String,
    /// Strategy ownership tag (magic number string on MT5, signal tag on NT8/sim).
    pub tag: String,
    /// Direction of the closed position or execution.
    pub direction: Direction,
    /// Executed quantity (lots for FX, integer contracts for futures).
    pub quantity: Decimal,
    /// Fill price.
    pub price: Decimal,
    /// UTC timestamp when the fill closed.
    pub closed_at_utc: DateTime<Utc>,
    /// Position hold duration in seconds (feeds Lucid `<= 5s` microscalping ledger).
    pub hold_duration_secs: u64,
    /// Realized gross PnL in USD before commissions and fees.
    pub gross_pnl_usd: Decimal,
    /// Commission in USD (typically negative on cost).
    pub commission_usd: Decimal,
    /// Exchange/clearing/NFA fees (or swap on MT5) in USD (typically negative on cost).
    pub fees_usd: Decimal,
}

impl PortBrokerFill {
    /// Net realized PnL in USD (`gross_pnl_usd + commission_usd + fees_usd`).
    #[must_use]
    pub fn net_pnl_usd(&self) -> Decimal {
        self.gross_pnl_usd + self.commission_usd + self.fees_usd
    }
}

/// Type alias matching the normalized closed fill concept.
pub type BrokerFill = PortBrokerFill;

/// Normalized broker command envelope suitable for forwarding over an [`ExecutionPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum BrokerOrderCmd {
    /// Submit a protected bracket entry order.
    SubmitEntryBracket {
        /// Risk-approved ticket carrying exact floored size and mandatory SL.
        ticket: SignalTicket,
    },
    /// Tighten a broker-side Stop-Loss favorably.
    ModifyStopLoss {
        /// Instrument or contract symbol.
        symbol: String,
        /// Strategy ownership tag.
        tag: String,
        /// Proposed tightened Stop-Loss price.
        new_stop_loss: Decimal,
    },
    /// Close an open managed position.
    ClosePosition {
        /// Instrument or contract symbol.
        symbol: String,
        /// Strategy ownership tag.
        tag: String,
        /// Audit reason.
        reason: String,
    },
    /// Emergency flatten all open positions on the bound account.
    FlattenAll {
        /// Audit reason.
        reason: String,
    },
}

/// Tracks an accepted entry order until broker reconciliation confirms it (or it fails/closes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlightOrder {
    /// Client idempotency key sent with the entry order.
    pub idempotency_key: String,
    /// Uppercase broker symbol or contract name.
    pub symbol: String,
    /// Strategy ownership tag (magic number string on MT5, signal tag on NT8/sim).
    pub tag: String,
    /// Broker-assigned order/position ID returned in the entry acknowledgment, if any.
    pub broker_order_id: Option<String>,
    /// UTC timestamp when the order was submitted.
    pub submitted_at_utc: DateTime<Utc>,
}

/// Normalized startup/reconnect reconciliation summary produced by any [`ExecutionPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortReconciliationReport {
    /// Broker-reported account cash balance in USD, when provided by the adapter.
    #[serde(default)]
    pub balance: Option<Decimal>,
    /// Broker-reported account equity / net liquidation in USD, when provided by the adapter.
    #[serde(default)]
    pub equity: Option<Decimal>,
    /// Open positions managed by ProtoGen.
    pub managed_positions: Vec<PortBrokerPosition>,
    /// Manual/external open positions excluded from automated edits.
    pub manual_positions: Vec<PortBrokerPosition>,
    /// Open position IDs missing a broker-side Stop-Loss.
    pub unprotected_ids: Vec<String>,
    /// Anti-hedging violations detected across open positions in the same correlation group.
    pub anti_hedge_violations: Vec<String>,
    /// Net realized PnL across lookback fills/deals.
    pub net_realized_pnl_usd: Decimal,
    /// Total commissions observed across lookback fills/deals.
    pub total_commission_usd: Decimal,
    /// Total exchange/NFA fees (or swaps on MT5) observed across lookback fills/deals.
    pub total_fees_usd: Decimal,
    /// `true` strictly when safe to resume automated new entries.
    pub safe_to_resume_entries: bool,
}

impl PortReconciliationReport {
    /// Returns all open positions (managed + manual) combined.
    #[must_use]
    pub fn all_positions(&self) -> Vec<PortBrokerPosition> {
        let mut all =
            Vec::with_capacity(self.managed_positions.len() + self.manual_positions.len());
        all.extend(self.managed_positions.iter().cloned());
        all.extend(self.manual_positions.iter().cloned());
        all
    }
}

/// Normalized handshake acknowledgment returned by [`ExecutionPort::handshake`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandshakeInfo {
    /// Backing broker/adapter kind.
    pub broker_kind: BrokerKind,
    /// Bound broker account identifier/name.
    pub account_name: String,
    /// `true` strictly when account is simulated, playback, or demo.
    pub is_sim_or_demo: bool,
    /// Broker server/session IANA timezone name.
    pub server_tz: String,
    /// Wire protocol schema version.
    pub protocol_version: u32,
}

/// Normalized unsolicited execution event drained from an [`ExecutionPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionEvent {
    /// Periodic connection & liveness heartbeat.
    Heartbeat {
        /// UTC timestamp of the heartbeat.
        at_utc: DateTime<Utc>,
        /// Broker-reported cash balance in USD, when included in the heartbeat frame.
        #[serde(default)]
        balance: Option<Decimal>,
        /// Broker-reported equity / net liquidation in USD, when included in the heartbeat frame.
        #[serde(default)]
        equity: Option<Decimal>,
    },
    /// Streaming top-of-book quote tick.
    Tick {
        /// Instrument or contract symbol.
        symbol: String,
        /// Best bid quote.
        bid: Decimal,
        /// Best ask quote.
        ask: Decimal,
        /// UTC timestamp of the quote.
        at_utc: DateTime<Utc>,
    },
    /// Newly closed bar emitted on bar rollover.
    BarClosed(UtcBar),
    /// Completed execution fill with hold duration and fee breakdown.
    Fill(PortBrokerFill),
    /// Bridge disconnect notification (fail-closed).
    Disconnected {
        /// Disconnect reason.
        reason: String,
    },
}

/// Broker-agnostic execution port implemented by `SimExecutionPort`,
/// `Mt5ExecutionAdapter`, and `Nt8ExecutionAdapter`.
pub trait ExecutionPort: Send {
    /// Identifies the concrete broker transport backing this port.
    fn broker_kind(&self) -> BrokerKind;

    /// Performs account binding and SIM/DEMO interlock verification.
    fn handshake(&mut self) -> Result<HandshakeInfo, String>;

    /// Reconciles live broker open positions and recent fills before allowing entries.
    fn reconcile(&mut self) -> Result<PortReconciliationReport, String>;

    /// Fetches live specification and quote data for `symbol`.
    fn fetch_symbol_spec(&mut self, symbol: &str) -> Result<LiveSymbolSpec, String>;

    /// Fetches up to `limit` strictly closed historical UTC bars.
    fn fetch_closed_bars(
        &mut self,
        symbol: &str,
        tf: Timeframe,
        limit: usize,
    ) -> Result<Vec<UtcBar>, String>;

    /// Submits a market entry paired with a mandatory broker-side Stop-Loss bracket.
    fn submit_bracket_entry(&mut self, ticket: &SignalTicket) -> Result<String, String>;

    /// Tightens a managed position's Stop-Loss favorably (never widens or removes SL).
    fn modify_stop_loss(&mut self, symbol: &str, tag: &str, new_sl: Decimal) -> Result<(), String>;

    /// Closes a managed position (never blocked by entry halt or kill switch).
    fn close_position(&mut self, symbol: &str, tag: &str, reason: &str) -> Result<(), String>;

    /// Emergency flattens all open positions on the bound account.
    fn flatten_all(&mut self, reason: &str) -> Result<(), String>;

    /// Drains queued unsolicited [`ExecutionEvent`]s without blocking.
    fn drain_events(&mut self) -> Result<Vec<ExecutionEvent>, String>;
}

/// Dispatches a [`BrokerOrderCmd`] directly through an [`ExecutionPort`].
pub fn execute_order_cmd(
    port: &mut dyn ExecutionPort,
    cmd: &BrokerOrderCmd,
) -> Result<Option<String>, String> {
    match cmd {
        BrokerOrderCmd::SubmitEntryBracket { ticket } => {
            let id = port.submit_bracket_entry(ticket)?;
            Ok(Some(id))
        }
        BrokerOrderCmd::ModifyStopLoss {
            symbol,
            tag,
            new_stop_loss,
        } => {
            port.modify_stop_loss(symbol, tag, *new_stop_loss)?;
            Ok(None)
        }
        BrokerOrderCmd::ClosePosition {
            symbol,
            tag,
            reason,
        } => {
            port.close_position(symbol, tag, reason)?;
            Ok(None)
        }
        BrokerOrderCmd::FlattenAll { reason } => {
            port.flatten_all(reason)?;
            Ok(None)
        }
    }
}
