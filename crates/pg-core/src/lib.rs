//! Core domain types, exact decimal helpers, timezone-safe clocks, and configuration
//! schemas shared across every ProtoGen crate.

pub mod clock;
pub mod decimal;
pub mod error;
pub mod instrument;
pub mod prop_firm;
pub mod ticket;
pub mod types;

pub use clock::{broker_local_to_utc, parse_tz, trading_date_in_tz, trading_session_at};
pub use decimal::{checked_add, checked_div, checked_mul, checked_sub, floor_to_step, round_money};
pub use error::CoreError;
pub use instrument::{InstrumentConfig, LiveSymbolSpec};
pub use prop_firm::PropFirmProfile;
pub use ticket::{OpenPosition, SignalTicket};
pub use types::{
    magic_number, AssetClass, Currency, Direction, ExecutionMode, ProgramType, TradingSession,
};
