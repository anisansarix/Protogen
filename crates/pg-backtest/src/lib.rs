//! Event-driven multi-asset backtester calling the **exact** `pg-strategy`,
//! `pg-risk`, and `pg-compliance` crates used in live execution.
//!
//! Includes dynamic session spread, adverse slippage, round-trip commission,
//! overnight swap with 3x Wednesday swap for FX, zero-swap tick-based futures
//! cost modeling and Lucid EOD/soft-DLL/scaling/flat-window execution,
//! walk-forward purge/embargo splitting, mandatory end-of-test force-close ledger,
//! and hard `DEMO_APPROVED` promotion gates.

pub mod cost;
pub mod engine;
pub mod futures_cost;
pub mod futures_engine;
pub mod futures_portfolio;
pub mod futures_runner;
pub mod fx_rate;
pub mod gate;
pub mod metrics;
pub mod monte_carlo;
pub mod portfolio;
pub mod runner;
pub mod walk_forward;

pub use cost::CostModel;
pub use engine::{
    run_single_symbol_backtest, run_single_symbol_backtest_with_options, BacktestDiagnostics,
    BacktestError, BacktestOptions, BacktestResult, EntryFillMode,
};
pub use futures_cost::FuturesCostModel;
pub use futures_engine::{run_futures_backtest, FuturesBacktestOptions, FuturesBacktestResult};
pub use futures_portfolio::{
    run_futures_portfolio_backtest, FuturesPortfolioLeg, FuturesPortfolioResult,
};
pub use futures_runner::{
    build_builtin_futures_strategy, filter_futures_series_by_year, run_futures_evaluation,
    FuturesEvaluationReport, LoadedFuturesData, BUILTIN_FUTURES_STRATEGIES,
};
pub use fx_rate::{BarSeriesQuoteRates, QuoteToUsdProvider, StaticQuoteRates};
pub use gate::{
    evaluate_promotion_gate, PromotionGateInput, PromotionGateOutcome, FX_MAX_DD_CAP_PCT,
    LUCID_FUTURES_MAX_DD_CAP_PCT,
};
pub use metrics::{compute_metrics, BacktestMetrics, TradeRecord};
pub use monte_carlo::{
    simulate_lucid_survival, simulate_prop_survival, MonteCarloConfig, MonteCarloResult,
};
pub use portfolio::{run_portfolio_backtest, PortfolioLeg};
pub use runner::{
    build_builtin_strategy, compute_max_pairwise_daily_corr, run_strategy_evaluation,
    LoadedSymbolData, StrategyEvaluationReport, BUILTIN_STRATEGIES,
};
pub use walk_forward::{build_walk_forward_folds, WalkForwardConfig, WalkForwardFold};
