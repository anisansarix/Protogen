//! Event-driven multi-asset backtester calling the **exact** `pg-strategy`,
//! `pg-risk`, and `pg-compliance` crates used in live execution.
//!
//! Includes dynamic session spread, adverse slippage, round-trip commission,
//! overnight swap with 3x Wednesday swap, walk-forward purge/embargo splitting,
//! mandatory end-of-test force-close ledger, and hard `DEMO_APPROVED` promotion gates.

pub mod cost;
pub mod engine;
pub mod fx_rate;
pub mod gate;
pub mod metrics;
pub mod monte_carlo;
pub mod portfolio;
pub mod runner;
pub mod walk_forward;

pub use cost::CostModel;
pub use engine::{
    run_single_symbol_backtest, BacktestDiagnostics, BacktestError, BacktestOptions, BacktestResult,
};
pub use fx_rate::{BarSeriesQuoteRates, QuoteToUsdProvider, StaticQuoteRates};
pub use gate::{evaluate_promotion_gate, PromotionGateInput, PromotionGateOutcome};
pub use metrics::{compute_metrics, BacktestMetrics, TradeRecord};
pub use monte_carlo::{simulate_prop_survival, MonteCarloConfig, MonteCarloResult};
pub use portfolio::{run_portfolio_backtest, PortfolioLeg};
pub use runner::{
    build_builtin_strategy, run_strategy_evaluation, LoadedSymbolData, StrategyEvaluationReport,
    BUILTIN_STRATEGIES,
};
pub use walk_forward::{build_walk_forward_folds, WalkForwardConfig, WalkForwardFold};
