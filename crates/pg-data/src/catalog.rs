//! Pure-Rust persistent multi-pair UTC bar catalog.
//!
//! Normalizes raw MT5 CSV exports into sorted, deduplicated UTC bar files
//! under `<root>/<SYMBOL>/<TIMEFRAME>/bars.csv` plus `catalog_manifest.json`
//! (zero heavy native C++ bindings required for v1.0 Windows MSVC builds).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bar::{Timeframe, UtcBar};
use crate::csv_loader::load_bars_from_csv_file;
use crate::error::DataError;

const MANIFEST_NAME: &str = "catalog_manifest.json";

/// Metadata record for one normalized `(symbol, timeframe)` bar series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    /// Uppercase instrument symbol (e.g., `"EURUSD"`).
    pub symbol: String,
    /// Timeframe label (`"M15"`, `"H1"`, etc.).
    pub timeframe: Timeframe,
    /// Total normalized unique bars stored.
    pub bar_count: usize,
    /// First bar open time in UTC.
    pub first_bar_utc: DateTime<Utc>,
    /// Last bar open time in UTC.
    pub last_bar_utc: DateTime<Utc>,
    /// Relative path to normalized UTC CSV inside catalog root.
    pub relative_path: String,
    /// UTC timestamp when this entry was last ingested.
    pub ingested_at_utc: DateTime<Utc>,
}

/// On-disk manifest tracking all series stored in [`LocalBarCatalog`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogManifest {
    /// Keyed by `"<SYMBOL>_<TIMEFRAME>"`.
    pub entries: BTreeMap<String, CatalogEntry>,
}

/// Persistent pure-Rust UTC bar catalog stored on local disk.
#[derive(Debug, Clone)]
pub struct LocalBarCatalog {
    root: PathBuf,
}

impl LocalBarCatalog {
    /// Creates a catalog handle rooted at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn manifest_path(&self) -> PathBuf {
        self.root.join(MANIFEST_NAME)
    }

    fn validate_symbol(symbol: &str) -> Result<String, DataError> {
        let sym = symbol.trim().to_ascii_uppercase();
        let valid = !sym.is_empty()
            && sym.len() <= 32
            && !sym.contains("..")
            && sym
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid {
            return Err(DataError::InvalidDataset {
                symbol: sym,
                timeframe: "ALL".to_owned(),
                reason: "symbol contains invalid characters or path traversal".to_owned(),
            });
        }
        Ok(sym)
    }

    fn series_rel_path(symbol: &str, timeframe: Timeframe) -> PathBuf {
        PathBuf::from(symbol.to_ascii_uppercase())
            .join(timeframe.as_str())
            .join("bars.csv")
    }

    /// Reads the catalog manifest (empty default when not yet initialized).
    pub fn load_manifest(&self) -> Result<CatalogManifest, DataError> {
        let p = self.manifest_path();
        if !p.exists() {
            return Ok(CatalogManifest::default());
        }
        let raw = fs::read_to_string(&p).map_err(|err| DataError::InvalidDataset {
            symbol: "CATALOG".to_owned(),
            timeframe: "ALL".to_owned(),
            reason: format!("failed to read manifest '{}': {err}", p.display()),
        })?;
        serde_json::from_str(&raw).map_err(|err| DataError::InvalidDataset {
            symbol: "CATALOG".to_owned(),
            timeframe: "ALL".to_owned(),
            reason: format!("failed to parse manifest '{}': {err}", p.display()),
        })
    }

    /// Lists all indexed catalog entries sorted by key.
    pub fn list_entries(&self) -> Result<Vec<CatalogEntry>, DataError> {
        Ok(self.load_manifest()?.entries.into_values().collect())
    }

    /// Ingests an MT5 broker-local CSV export, converts per-bar to UTC, deduplicates,
    /// writes normalized UTC CSV, and updates `catalog_manifest.json`.
    pub fn ingest_mt5_csv(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        csv_path: &Path,
        server_tz: &str,
    ) -> Result<CatalogEntry, DataError> {
        let sym = Self::validate_symbol(symbol)?;
        let incoming = load_bars_from_csv_file(csv_path, &sym, timeframe, server_tz)?;
        self.upsert_bars(&sym, timeframe, &incoming)
    }

    /// Upserts validated UTC bars into the catalog, deduplicating by `open_time_utc`.
    pub fn upsert_bars(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        incoming: &[UtcBar],
    ) -> Result<CatalogEntry, DataError> {
        let sym = Self::validate_symbol(symbol)?;
        if incoming.is_empty() {
            return Err(DataError::InvalidDataset {
                symbol: sym,
                timeframe: timeframe.as_str().to_owned(),
                reason: "cannot ingest empty bar slice".to_owned(),
            });
        }

        let mut merged: BTreeMap<DateTime<Utc>, UtcBar> = BTreeMap::new();
        let rel = Self::series_rel_path(&sym, timeframe);
        let full = self.root.join(&rel);
        if full.exists() {
            for bar in self.load_bars(&sym, timeframe)? {
                merged.insert(bar.open_time_utc, bar);
            }
        }
        for bar in incoming {
            merged.insert(bar.open_time_utc, bar.clone());
        }

        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|err| DataError::InvalidDataset {
                symbol: sym.clone(),
                timeframe: timeframe.as_str().to_owned(),
                reason: format!("failed to create dir '{}': {err}", parent.display()),
            })?;
        }

        let mut csv = String::from("open_time_utc,open,high,low,close,volume,spread_points\n");
        for bar in merged.values() {
            csv.push_str(&format!(
                "{},{},{},{},{},{},{}\n",
                bar.open_time_utc.to_rfc3339(),
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.tick_volume,
                bar.spread_points
            ));
        }

        let tmp = full.with_extension("csv.tmp");
        fs::write(&tmp, csv).map_err(|err| DataError::InvalidDataset {
            symbol: sym.clone(),
            timeframe: timeframe.as_str().to_owned(),
            reason: format!("failed to write '{}': {err}", tmp.display()),
        })?;
        fs::rename(&tmp, &full).map_err(|err| DataError::InvalidDataset {
            symbol: sym.clone(),
            timeframe: timeframe.as_str().to_owned(),
            reason: format!("failed to rename '{}': {err}", full.display()),
        })?;

        let (first_ts, last_ts) = match (merged.keys().next(), merged.keys().next_back()) {
            (Some(a), Some(b)) => (*a, *b),
            _ => {
                return Err(DataError::InvalidDataset {
                    symbol: sym,
                    timeframe: timeframe.as_str().to_owned(),
                    reason: "merged bar series unexpectedly empty".to_owned(),
                });
            }
        };

        let entry = CatalogEntry {
            symbol: sym.clone(),
            timeframe,
            bar_count: merged.len(),
            first_bar_utc: first_ts,
            last_bar_utc: last_ts,
            relative_path: rel.to_string_lossy().replace('\\', "/"),
            ingested_at_utc: Utc::now(),
        };

        fs::create_dir_all(&self.root).map_err(|err| DataError::InvalidDataset {
            symbol: sym.clone(),
            timeframe: timeframe.as_str().to_owned(),
            reason: format!("failed to create root '{}': {err}", self.root.display()),
        })?;
        let mut manifest = self.load_manifest()?;
        manifest
            .entries
            .insert(format!("{sym}_{}", timeframe.as_str()), entry.clone());
        let mf_json =
            serde_json::to_string_pretty(&manifest).map_err(|err| DataError::InvalidDataset {
                symbol: sym.clone(),
                timeframe: timeframe.as_str().to_owned(),
                reason: format!("failed to serialize manifest: {err}"),
            })?;
        let mf_path = self.manifest_path();
        let mf_tmp = mf_path.with_extension("json.tmp");
        fs::write(&mf_tmp, mf_json).map_err(|err| DataError::InvalidDataset {
            symbol: sym.clone(),
            timeframe: timeframe.as_str().to_owned(),
            reason: format!("failed to write manifest tmp: {err}"),
        })?;
        fs::rename(&mf_tmp, &mf_path).map_err(|err| DataError::InvalidDataset {
            symbol: sym,
            timeframe: timeframe.as_str().to_owned(),
            reason: format!("failed to rename manifest: {err}"),
        })?;

        Ok(entry)
    }

    /// Loads normalized UTC bars sorted ascending by `open_time_utc`.
    pub fn load_bars(&self, symbol: &str, timeframe: Timeframe) -> Result<Vec<UtcBar>, DataError> {
        let sym = symbol.to_ascii_uppercase();
        let full = self.root.join(Self::series_rel_path(&sym, timeframe));
        let raw = fs::read_to_string(&full).map_err(|err| DataError::InvalidDataset {
            symbol: sym.clone(),
            timeframe: timeframe.as_str().to_owned(),
            reason: format!("failed to read '{}': {err}", full.display()),
        })?;

        let mut out = Vec::new();
        for (idx, line) in raw.lines().enumerate() {
            if idx == 0 && line.starts_with("open_time_utc") {
                continue;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cols: Vec<&str> = trimmed.split(',').collect();
            if cols.len() < 7 {
                return Err(DataError::InvalidDataset {
                    symbol: sym,
                    timeframe: timeframe.as_str().to_owned(),
                    reason: format!("malformed catalog line {}: '{trimmed}'", idx + 1),
                });
            }
            let open_time_utc = DateTime::parse_from_rfc3339(cols[0])
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|err| DataError::InvalidDataset {
                    symbol: sym.clone(),
                    timeframe: timeframe.as_str().to_owned(),
                    reason: format!("invalid timestamp on line {}: {err}", idx + 1),
                })?;
            let parse_dec = |s: &str, field: &str| {
                Decimal::from_str(s).map_err(|err| DataError::InvalidDataset {
                    symbol: sym.clone(),
                    timeframe: timeframe.as_str().to_owned(),
                    reason: format!("invalid {field} on line {}: {err}", idx + 1),
                })
            };
            let open = parse_dec(cols[1], "open")?;
            let high = parse_dec(cols[2], "high")?;
            let low = parse_dec(cols[3], "low")?;
            let close = parse_dec(cols[4], "close")?;
            let volume = cols[5]
                .parse::<u64>()
                .map_err(|err| DataError::InvalidDataset {
                    symbol: sym.clone(),
                    timeframe: timeframe.as_str().to_owned(),
                    reason: format!("invalid volume on line {}: {err}", idx + 1),
                })?;
            let spread_points =
                cols[6]
                    .parse::<i64>()
                    .map_err(|err| DataError::InvalidDataset {
                        symbol: sym.clone(),
                        timeframe: timeframe.as_str().to_owned(),
                        reason: format!("invalid spread on line {}: {err}", idx + 1),
                    })?;
            out.push(UtcBar::new(
                sym.clone(),
                timeframe,
                open_time_utc,
                open,
                high,
                low,
                close,
                volume,
                spread_points,
            ));
        }

        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn catalog_round_trips_and_deduplicates_bars() {
        let dir = std::env::temp_dir().join("protogen_catalog_test");
        let _ = fs::remove_dir_all(&dir);
        let catalog = LocalBarCatalog::new(&dir);

        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2026, 6, 15, 8, 15, 0).unwrap();
        let b0 = UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::M15,
            t0,
            dec!(1.08500),
            dec!(1.08600),
            dec!(1.08450),
            dec!(1.08550),
            120,
            4,
        );
        let b1 = UtcBar::new(
            "EURUSD".to_owned(),
            Timeframe::M15,
            t1,
            dec!(1.08550),
            dec!(1.08650),
            dec!(1.08500),
            dec!(1.08620),
            95,
            5,
        );

        let entry1 = catalog
            .upsert_bars("eurusd", Timeframe::M15, &[b1.clone(), b0.clone()])
            .unwrap();
        assert_eq!(entry1.bar_count, 2);

        // Re-upsert overlapping bar: must remain deduplicated (count == 2).
        let entry2 = catalog
            .upsert_bars("EURUSD", Timeframe::M15, std::slice::from_ref(&b0))
            .unwrap();
        assert_eq!(entry2.bar_count, 2);

        let loaded = catalog.load_bars("EURUSD", Timeframe::M15).unwrap();
        assert_eq!(loaded, vec![b0, b1]);
        assert_eq!(catalog.list_entries().unwrap().len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
