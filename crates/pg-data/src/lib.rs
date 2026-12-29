//! Multi-pair UTC bar store abstraction, data quality validator, and session-aware
//! spread tracker shared by backtest, paper/demo, and live research pipelines.

pub mod bar;
pub mod catalog;
pub mod csv_loader;
pub mod error;
pub mod resample;
pub mod spread;
pub mod store;
pub mod validator;

pub use bar::{Timeframe, UtcBar};
pub use catalog::{CatalogEntry, CatalogManifest, LocalBarCatalog};
pub use csv_loader::{load_bars_from_csv_file, parse_bars_csv};
pub use error::DataError;
pub use resample::resample_h1_to_h4;
pub use spread::{SpreadStats, SpreadTracker};
pub use store::{parquet_partition_path, BarStore, InMemoryBarStore};
pub use validator::{validate_bars, DataIssue, DataQualityReport};
