//! Core domain types, exact decimal helpers, timezone-safe clocks, and configuration
//! schemas shared across every ProtoGen crate.

pub mod clock;
pub mod decimal;
pub mod error;
pub mod instrument;
pub mod prop_firm;
pub mod ticket;
pub mod types;

pub use clock::{
    broker_local_to_utc, cme_session_at, cme_trading_date, is_in_flat_window, parse_hhmm, parse_tz,
    seconds_until_cutoff, trading_date_in_tz, trading_session_at,
};
pub use decimal::{checked_add, checked_div, checked_mul, checked_sub, floor_to_step, round_money};
pub use error::CoreError;
pub use instrument::{FuturesInstrumentConfig, InstrumentConfig, InstrumentSpec, LiveSymbolSpec};
pub use prop_firm::{
    ConsistencyRule, DailyLossKind, DrawdownMode, LucidScaleDllConfig, MicroscalpGuardConfig,
    PayoutRuleConfig, PropFirmProfile, ScalingTier, SessionFlatWindow, TrailingLockMode,
};
pub use ticket::{OpenPosition, SignalTicket};
pub use types::{
    magic_number, AssetClass, BrokerKind, CmeSession, CorrelationGroup, Currency, Direction,
    ExecutionMode, ProgramType, TradingSession,
};
