//! Single source of truth for prop-firm compliance rules:
//! daily loss limits (`Etc/GMT-3`), trailing drawdown with lock-at-initial,
//! 15% consistency cap + Daily Profit Lock, qualifying days, and currency-aware news blackouts.

pub mod consistency;
pub mod error;
pub mod evaluator;
pub mod news;
pub mod news_file;
pub mod state;

pub use consistency::{evaluate_consistency, ConsistencySnapshot};
pub use error::ComplianceError;
pub use evaluator::{evaluate_compliance, ComplianceDecision, ComplianceStatus};
pub use news::{check_news_blackout, NewsCalendarStatus, NewsEvent, NewsGate, NewsImpact};
pub use news_file::{
    load_news_calendar_file, load_news_status, save_news_calendar, NewsCalendarFile,
    DEFAULT_MAX_NEWS_AGE_HOURS,
};
pub use state::AccountComplianceState;
