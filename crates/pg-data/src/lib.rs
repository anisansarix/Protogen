//! Multi-pair UTC bar store abstraction, data quality validator, Databento futures
//! loader, and session-aware spread tracker shared by backtest, paper/demo, and live
//! research pipelines.

pub mod bar;
pub mod catalog;
pub mod csv_loader;
pub mod databento;
pub mod error;
pub mod resample;
pub mod spread;
pub mod store;
pub mod validator;

pub use bar::{Timeframe, UtcBar};
pub use catalog::{CatalogEntry, CatalogManifest, LocalBarCatalog};
pub use csv_loader::{load_bars_from_csv_file, parse_bars_csv};
pub use databento::{
    load_databento_ohlcv_1m, load_databento_ohlcv_1m_from_reader, parse_databento_ohlcv_1m,
    synthetic_databento_ohlcv_1m_csv, synthetic_futures_series, FuturesBarSeries,
    SyntheticFuturesConfig,
};
pub use error::DataError;
pub use resample::{
    resample_bars, resample_bars_closed, resample_h1_to_h4, resample_h1_to_h4_closed,
    resample_m1_to_h1, resample_m1_to_m15, resample_m1_to_m5,
};
pub use spread::{SpreadStats, SpreadTracker};
pub use store::{parquet_partition_path, BarStore, InMemoryBarStore};
pub use validator::{validate_bars, validate_futures_bars, DataIssue, DataQualityReport};
