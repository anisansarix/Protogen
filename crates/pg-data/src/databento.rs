//! Databento `GLBX.MDP3` `ohlcv-1m` continuous (`*.v.0`) CSV loader,
//! contract-roll boundary detection, and deterministic synthetic fixture helpers.
//!
//! No real Databento CSV files are committed in `data/futures/` yet; the synthetic
//! helpers in this module are strictly for CI and pipeline verification and MUST NOT
//! be used to claim strategy viability.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::str::FromStr;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use pg_core::CmeSession;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bar::{Timeframe, UtcBar};
use crate::error::DataError;
use crate::resample::resample_aligned_with_contracts;
use crate::validator::validate_futures_bars;

/// Continuous futures bar series paired with per-bar underlying contract metadata
/// and detected roll transition indices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesBarSeries {
    /// Root futures symbol (e.g., `"MES"`, `"MNQ"`, `"MGC"`).
    pub root_symbol: String,
    /// Validated canonical UTC bars sorted strictly ascending.
    pub bars: Vec<UtcBar>,
    /// Indices where the underlying contract transitioned to a new contract.
    ///
    /// For raw `M1` series this is strictly indices `i >= 1` where
    /// `contract_symbols[i] != contract_symbols[i - 1]`. For resampled series it may
    /// include `0` if a contract roll occurred inside the first aggregated bucket.
    pub roll_indices: Vec<usize>,
    /// Parallel underlying outright contract symbol for each bar (same length as `bars`).
    pub contract_symbols: Vec<String>,
}

impl FuturesBarSeries {
    /// Returns `true` when `index` marks a transition to a new underlying contract.
    #[must_use]
    pub fn is_roll_boundary(&self, index: usize) -> bool {
        self.roll_indices.binary_search(&index).is_ok()
    }

    /// Returns the underlying outright contract symbol at `index`.
    #[must_use]
    pub fn contract_at(&self, index: usize) -> Option<&str> {
        self.contract_symbols.get(index).map(String::as_str)
    }

    /// Returns the DST-aware CME session for the bar at `index`.
    #[must_use]
    pub fn cme_session_at_index(&self, index: usize) -> Option<CmeSession> {
        self.bars.get(index).map(UtcBar::cme_session)
    }

    /// Returns the CME trading date (rolling at `18:00 ET`) for the bar at `index`.
    #[must_use]
    pub fn cme_trading_date_at_index(&self, index: usize) -> Option<NaiveDate> {
        self.bars.get(index).map(UtcBar::cme_trading_date)
    }

    /// Deterministically resamples this series to a coarser `target` timeframe while
    /// preserving roll transition indices and unique strictly increasing timestamps.
    pub fn resample(&self, target: Timeframe) -> Result<Self, DataError> {
        let resampled =
            resample_aligned_with_contracts(&self.bars, &self.contract_symbols, target)?;
        Ok(Self {
            root_symbol: self.root_symbol.clone(),
            bars: resampled.bars,
            roll_indices: resampled.roll_indices,
            contract_symbols: resampled.contracts,
        })
    }
}

/// Column indices resolved from the Databento `ohlcv-1m` CSV header row.
struct DatabentoColumns {
    ts_event: usize,
    open: usize,
    high: usize,
    low: usize,
    close: usize,
    volume: usize,
    symbol: usize,
    min_len: usize,
}

impl DatabentoColumns {
    fn from_header(header: &str, root: &str) -> Result<Self, DataError> {
        let mk_err = |reason: String| DataError::InvalidDataset {
            symbol: root.to_owned(),
            timeframe: Timeframe::M1.as_str().to_owned(),
            reason,
        };
        let names: Vec<String> = header
            .split(',')
            .map(|c| strip_matching_quotes(c.trim()).to_ascii_lowercase())
            .collect();

        let find = |col: &str| {
            names
                .iter()
                .position(|n| n == col)
                .ok_or_else(|| mk_err(format!("missing required Databento column '{col}'")))
        };

        let ts_event = find("ts_event")?;
        let open = find("open")?;
        let high = find("high")?;
        let low = find("low")?;
        let close = find("close")?;
        let volume = find("volume")?;
        let symbol = find("symbol")?;
        let max_idx = [ts_event, open, high, low, close, volume, symbol]
            .into_iter()
            .max()
            .unwrap_or(0);

        Ok(Self {
            ts_event,
            open,
            high,
            low,
            close,
            volume,
            symbol,
            min_len: max_idx.saturating_add(1),
        })
    }
}

/// Loads a Databento `GLBX.MDP3` `ohlcv-1m` continuous (`*.v.0`) CSV file from disk.
pub fn load_databento_ohlcv_1m(
    path: &Path,
    root_symbol: &str,
) -> Result<FuturesBarSeries, DataError> {
    let root = normalize_root_symbol(root_symbol)?;
    let file = File::open(path).map_err(|err| DataError::InvalidDataset {
        symbol: root.clone(),
        timeframe: Timeframe::M1.as_str().to_owned(),
        reason: format!("failed to open '{}': {err}", path.display()),
    })?;
    load_databento_ohlcv_1m_from_reader(file, &root)
}

/// Loads a Databento `GLBX.MDP3` `ohlcv-1m` continuous (`*.v.0`) CSV stream from any [`Read`].
pub fn load_databento_ohlcv_1m_from_reader<R: Read>(
    mut reader: R,
    root_symbol: &str,
) -> Result<FuturesBarSeries, DataError> {
    let root = normalize_root_symbol(root_symbol)?;
    let mut content = String::new();
    reader
        .read_to_string(&mut content)
        .map_err(|err| DataError::InvalidDataset {
            symbol: root.clone(),
            timeframe: Timeframe::M1.as_str().to_owned(),
            reason: format!("failed to read Databento stream: {err}"),
        })?;
    parse_databento_ohlcv_1m(&content, &root)
}

/// Parses Databento `GLBX.MDP3` `ohlcv-1m` continuous CSV text strictly requiring UTC timestamps.
pub fn parse_databento_ohlcv_1m(
    content: &str,
    root_symbol: &str,
) -> Result<FuturesBarSeries, DataError> {
    let root = normalize_root_symbol(root_symbol)?;
    let mk_err = |reason: String| DataError::InvalidDataset {
        symbol: root.clone(),
        timeframe: Timeframe::M1.as_str().to_owned(),
        reason,
    };

    let mut columns: Option<DatabentoColumns> = None;
    let mut bars = Vec::new();
    let mut contract_symbols: Vec<String> = Vec::new();
    let mut roll_indices = Vec::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx.saturating_add(1);
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(cols_meta) = columns.as_ref() else {
            columns = Some(DatabentoColumns::from_header(line, &root)?);
            continue;
        };

        let fields: Vec<&str> = line
            .split(',')
            .map(|c| strip_matching_quotes(c.trim()))
            .collect();
        if fields.len() < cols_meta.min_len {
            return Err(mk_err(format!(
                "line {line_no}: expected at least {} columns, got {}",
                cols_meta.min_len,
                fields.len()
            )));
        }

        let ts_utc = parse_strict_utc_timestamp(fields[cols_meta.ts_event], &root, line_no)?;
        let parse_price = |raw: &str, field: &str| {
            Decimal::from_str(raw)
                .map_err(|err| mk_err(format!("line {line_no}: invalid {field} '{raw}': {err}")))
        };
        let open = parse_price(fields[cols_meta.open], "open")?;
        let high = parse_price(fields[cols_meta.high], "high")?;
        let low = parse_price(fields[cols_meta.low], "low")?;
        let close = parse_price(fields[cols_meta.close], "close")?;
        let volume = fields[cols_meta.volume].parse::<u64>().map_err(|err| {
            mk_err(format!(
                "line {line_no}: invalid volume '{}': {err}",
                fields[cols_meta.volume]
            ))
        })?;

        let contract = fields[cols_meta.symbol].trim().to_ascii_uppercase();
        if contract.is_empty() {
            return Err(mk_err(format!("line {line_no}: empty contract symbol")));
        }
        if contract.contains('-') {
            return Err(mk_err(format!(
                "line {line_no}: calendar spread symbol '{contract}' is not supported"
            )));
        }
        if !contract.starts_with(&root) {
            return Err(mk_err(format!(
                "line {line_no}: contract symbol '{contract}' does not match root '{root}'"
            )));
        }

        if let Some(prev_contract) = contract_symbols.last() {
            if prev_contract != &contract {
                roll_indices.push(bars.len());
            }
        }
        contract_symbols.push(contract);
        bars.push(UtcBar::new(
            root.clone(),
            Timeframe::M1,
            ts_utc,
            open,
            high,
            low,
            close,
            volume,
            0,
        ));
    }

    if columns.is_none() {
        return Err(mk_err("missing Databento CSV header row".to_owned()));
    }

    let report = validate_futures_bars(&bars);
    if !report.is_valid {
        return Err(mk_err(format!(
            "validation failed with {} critical issue(s) across {} bar(s)",
            report.critical_issues.len(),
            report.total_bars
        )));
    }

    Ok(FuturesBarSeries {
        root_symbol: root,
        bars,
        roll_indices,
        contract_symbols,
    })
}

fn normalize_root_symbol(raw: &str) -> Result<String, DataError> {
    let root = raw.trim().to_ascii_uppercase();
    if root.is_empty() {
        return Err(DataError::InvalidDataset {
            symbol: String::new(),
            timeframe: Timeframe::M1.as_str().to_owned(),
            reason: "root symbol must not be empty".to_owned(),
        });
    }
    Ok(root)
}

fn strip_matching_quotes(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(s)
}

fn parse_strict_utc_timestamp(
    raw: &str,
    root: &str,
    line_no: usize,
) -> Result<DateTime<Utc>, DataError> {
    let mk_err = |reason: String| DataError::InvalidDataset {
        symbol: root.to_owned(),
        timeframe: Timeframe::M1.as_str().to_owned(),
        reason: format!("line {line_no}: {reason}"),
    };
    let parsed = DateTime::parse_from_rfc3339(raw)
        .map_err(|err| mk_err(format!("invalid or tz-naive UTC timestamp '{raw}': {err}")))?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(mk_err(format!(
            "non-UTC timestamp offset in '{raw}'; Databento timestamps must use Z or +00:00"
        )));
    }
    Ok(parsed.with_timezone(&Utc))
}

/// Configuration for deterministic synthetic Databento `ohlcv-1m` fixture generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntheticFuturesConfig {
    /// Root futures symbol (e.g., `"MES"`, `"MNQ"`, `"MGC"`).
    pub root_symbol: String,
    /// Front-month contract symbol used before `roll_at`.
    pub front_contract: String,
    /// Next-month contract symbol used starting at `roll_at`.
    pub next_contract: String,
    /// UTC timestamp of the first 1-minute bar.
    pub start_utc: DateTime<Utc>,
    /// Number of 1-minute bars to emit.
    pub bar_count: usize,
    /// Optional bar index where `symbol` transitions from `front_contract` to `next_contract`.
    pub roll_at: Option<usize>,
    /// Starting price (exact `Decimal`).
    pub base_price: Decimal,
    /// Minimum price increment (exact `Decimal`).
    pub tick_size: Decimal,
    /// Directional tick amplitude used for deterministic oscillation.
    pub step_ticks: i64,
}

impl SyntheticFuturesConfig {
    /// Default deterministic synthetic config for `MES` (`5500.00`, tick `0.25`).
    #[must_use]
    pub fn mes_default(start_utc: DateTime<Utc>, bar_count: usize) -> Self {
        Self {
            root_symbol: "MES".to_owned(),
            front_contract: "MESM26".to_owned(),
            next_contract: "MESU26".to_owned(),
            start_utc,
            bar_count,
            roll_at: None,
            base_price: Decimal::new(550_000, 2),
            tick_size: Decimal::new(25, 2),
            step_ticks: 2,
        }
    }

    /// Default deterministic synthetic config for `MNQ` (`20000.00`, tick `0.25`).
    #[must_use]
    pub fn mnq_default(start_utc: DateTime<Utc>, bar_count: usize) -> Self {
        Self {
            root_symbol: "MNQ".to_owned(),
            front_contract: "MNQM26".to_owned(),
            next_contract: "MNQU26".to_owned(),
            start_utc,
            bar_count,
            roll_at: None,
            base_price: Decimal::new(2_000_000, 2),
            tick_size: Decimal::new(25, 2),
            step_ticks: 4,
        }
    }

    /// Default deterministic synthetic config for `MGC` (`3200.0`, tick `0.10`).
    #[must_use]
    pub fn mgc_default(start_utc: DateTime<Utc>, bar_count: usize) -> Self {
        Self {
            root_symbol: "MGC".to_owned(),
            front_contract: "MGCM26".to_owned(),
            next_contract: "MGCQ26".to_owned(),
            start_utc,
            bar_count,
            roll_at: None,
            base_price: Decimal::new(32_000, 1),
            tick_size: Decimal::new(10, 2),
            step_ticks: 3,
        }
    }
}

/// Generates deterministic Databento `GLBX.MDP3` `ohlcv-1m` CSV text for tests/E2E pipelines.
#[must_use]
pub fn synthetic_databento_ohlcv_1m_csv(cfg: &SyntheticFuturesConfig) -> String {
    let mut csv = String::from(
        "ts_event,rtype,publisher_id,instrument_id,open,high,low,close,volume,symbol\n",
    );
    let step = Decimal::from(cfg.step_ticks.abs().max(1)) * cfg.tick_size;
    let roll_jump = Decimal::from(40_i64) * cfg.tick_size;
    let mut prev_close = cfg.base_price;

    for i in 0..cfg.bar_count {
        let rolled = cfg.roll_at.is_some_and(|r| i >= r);
        if cfg.roll_at == Some(i) {
            prev_close += roll_jump;
        }
        let open = prev_close;
        // Deterministic 6-bar wave: 3 up, 3 down.
        let close = if (i % 6) < 3 {
            open + step
        } else {
            let candidate = open - step;
            if candidate > Decimal::ZERO {
                candidate
            } else {
                open + step
            }
        };
        let high = open.max(close) + cfg.tick_size;
        let low_cand = open.min(close) - cfg.tick_size;
        let low = if low_cand > Decimal::ZERO {
            low_cand
        } else {
            open.min(close)
        };
        let ts = cfg.start_utc + Duration::minutes(i64::try_from(i).unwrap_or(i64::MAX));
        let volume = 80_u64.saturating_add(u64::try_from((i % 10) * 15).unwrap_or(0));
        let (instrument_id, symbol) = if rolled {
            (42_002_u32, cfg.next_contract.as_str())
        } else {
            (42_001_u32, cfg.front_contract.as_str())
        };
        csv.push_str(&format!(
            "{},33,1,{instrument_id},{open},{high},{low},{close},{volume},{symbol}\n",
            ts.to_rfc3339()
        ));
        prev_close = close;
    }

    csv
}

/// Generates and parses a deterministic [`FuturesBarSeries`] for tests/E2E pipelines.
pub fn synthetic_futures_series(
    cfg: &SyntheticFuturesConfig,
) -> Result<FuturesBarSeries, DataError> {
    parse_databento_ohlcv_1m(&synthetic_databento_ohlcv_1m_csv(cfg), &cfg.root_symbol)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;

    const SAMPLE_FULL_CSV: &str = "\
ts_event,rtype,publisher_id,instrument_id,open,high,low,close,volume,symbol
2026-06-15T13:30:00.000000000Z,33,1,42001,5500.25,5501.00,5500.00,5500.75,120,MESM26
2026-06-15T13:31:00.000000000Z,33,1,42001,5500.75,5501.50,5500.50,5501.25,95,MESM26
2026-06-15T13:32:00.000000000Z,33,1,42002,5520.00,5521.00,5519.50,5520.50,210,MESU26
2026-06-15T13:33:00+00:00,33,1,42002,5520.50,5521.25,5520.25,5521.00,150,MESU26
";

    #[test]
    fn loads_full_databento_csv_and_detects_contract_roll() {
        let series =
            load_databento_ohlcv_1m_from_reader(SAMPLE_FULL_CSV.as_bytes(), "mes").unwrap();
        assert_eq!(series.root_symbol, "MES");
        assert_eq!(series.bars.len(), 4);
        assert_eq!(
            series.contract_symbols,
            vec!["MESM26", "MESM26", "MESU26", "MESU26"]
        );
        assert_eq!(series.roll_indices, vec![2]);
        assert!(!series.is_roll_boundary(0));
        assert!(!series.is_roll_boundary(1));
        assert!(series.is_roll_boundary(2));
        assert!(!series.is_roll_boundary(3));
        assert_eq!(series.contract_at(2), Some("MESU26"));

        assert_eq!(series.bars[0].symbol, "MES");
        assert_eq!(series.bars[0].timeframe, Timeframe::M1);
        assert_eq!(series.bars[0].open, dec!(5500.25));
        assert_eq!(series.bars[0].close, dec!(5500.75));
        assert_eq!(series.bars[0].tick_volume, 120);
        assert_eq!(series.bars[0].spread_points, 0);
        assert_eq!(series.cme_session_at_index(0), Some(CmeSession::Rth));
        assert_eq!(
            series.cme_trading_date_at_index(0),
            NaiveDate::from_ymd_opt(2026, 6, 15)
        );
    }

    #[test]
    fn rejects_tz_naive_and_non_utc_timestamps() {
        let naive = "\
ts_event,open,high,low,close,volume,symbol
2026-06-15T13:30:00,5500.25,5501.00,5500.00,5500.75,120,MESM26
";
        assert!(parse_databento_ohlcv_1m(naive, "MES").is_err());

        let naive_space = "\
ts_event,open,high,low,close,volume,symbol
2026-06-15 13:30:00,5500.25,5501.00,5500.00,5500.75,120,MESM26
";
        assert!(parse_databento_ohlcv_1m(naive_space, "MES").is_err());

        let non_utc = "\
ts_event,open,high,low,close,volume,symbol
2026-06-15T09:30:00-04:00,5500.25,5501.00,5500.00,5500.75,120,MESM26
";
        assert!(parse_databento_ohlcv_1m(non_utc, "MES").is_err());
    }

    #[test]
    fn rejects_wrong_root_symbol_and_missing_columns() {
        assert!(parse_databento_ohlcv_1m(SAMPLE_FULL_CSV, "MNQ").is_err());

        let missing_symbol_col = "\
ts_event,open,high,low,close,volume
2026-06-15T13:30:00Z,5500.25,5501.00,5500.00,5500.75,120
";
        assert!(parse_databento_ohlcv_1m(missing_symbol_col, "MES").is_err());
    }

    #[test]
    fn rejects_bad_ohlc_duplicates_and_out_of_order_rows() {
        let bad_ohlc = "\
ts_event,open,high,low,close,volume,symbol
2026-06-15T13:30:00Z,5500.25,5499.00,5500.00,5500.75,120,MESM26
";
        assert!(parse_databento_ohlcv_1m(bad_ohlc, "MES").is_err());

        let dup = "\
ts_event,open,high,low,close,volume,symbol
2026-06-15T13:30:00Z,5500.25,5501.00,5500.00,5500.75,120,MESM26
2026-06-15T13:30:00Z,5500.50,5501.25,5500.25,5501.00,100,MESM26
";
        assert!(parse_databento_ohlcv_1m(dup, "MES").is_err());

        let ooo = "\
ts_event,open,high,low,close,volume,symbol
2026-06-15T13:31:00Z,5500.25,5501.00,5500.00,5500.75,120,MESM26
2026-06-15T13:30:00Z,5500.50,5501.25,5500.25,5501.00,100,MESM26
";
        assert!(parse_databento_ohlcv_1m(ooo, "MES").is_err());
    }

    #[test]
    fn supports_reordered_minimal_columns_and_crlf_and_quotes() {
        let reordered = "symbol,volume,close,low,high,open,ts_event\r\n\"MGCQ26\",50,3201.2,3200.8,3201.5,3201.0,\"2026-06-15T13:30:00Z\"\r\n";
        let series = parse_databento_ohlcv_1m(reordered, "MGC").unwrap();
        assert_eq!(series.bars.len(), 1);
        assert_eq!(series.contract_symbols, vec!["MGCQ26"]);
        assert_eq!(series.bars[0].open, dec!(3201.0));
    }

    #[test]
    fn handles_sunday_reopen_cme_trading_date_across_dst() {
        // 2026-03-08 22:00 UTC == Sunday 18:00 EDT -> Monday 2026-03-09 Globex.
        let csv = "\
ts_event,open,high,low,close,volume,symbol
2026-03-08T22:00:00Z,5500.00,5501.00,5499.75,5500.50,40,MESM26
";
        let series = parse_databento_ohlcv_1m(csv, "MES").unwrap();
        assert_eq!(series.cme_session_at_index(0), Some(CmeSession::Globex));
        assert_eq!(
            series.cme_trading_date_at_index(0),
            NaiveDate::from_ymd_opt(2026, 3, 9)
        );
    }

    #[test]
    fn synthetic_fixture_is_deterministic_and_rolls_cleanly() {
        let start = Utc.with_ymd_and_hms(2026, 6, 15, 13, 30, 0).unwrap();
        let mut cfg = SyntheticFuturesConfig::mes_default(start, 60);
        cfg.roll_at = Some(30);

        let csv1 = synthetic_databento_ohlcv_1m_csv(&cfg);
        let csv2 = synthetic_databento_ohlcv_1m_csv(&cfg);
        assert_eq!(csv1, csv2);

        let series = synthetic_futures_series(&cfg).unwrap();
        assert_eq!(series.bars.len(), 60);
        assert_eq!(series.roll_indices, vec![30]);
        assert_eq!(series.contract_at(29), Some("MESM26"));
        assert_eq!(series.contract_at(30), Some("MESU26"));

        let m5 = series.resample(Timeframe::M5).unwrap();
        assert_eq!(m5.bars.len(), 12);
        assert_eq!(m5.roll_indices, vec![6]);
        assert_eq!(m5.contract_at(5), Some("MESM26"));
        assert_eq!(m5.contract_at(6), Some("MESU26"));

        let m15 = series.resample(Timeframe::M15).unwrap();
        assert_eq!(m15.bars.len(), 4);
        assert_eq!(m15.roll_indices, vec![2]);

        let h1 = series.resample(Timeframe::H1).unwrap();
        assert_eq!(h1.bars.len(), 2); // 13:30..13:59 -> 13:00 bucket; 14:00..14:29 -> 14:00 bucket
        assert_eq!(h1.roll_indices, vec![1]);
    }

    #[test]
    fn synthetic_resample_marks_mid_bucket_roll_without_duplicate_timestamps() {
        let start = Utc.with_ymd_and_hms(2026, 6, 15, 13, 30, 0).unwrap();
        let mut cfg = SyntheticFuturesConfig::mes_default(start, 10);
        cfg.roll_at = Some(3);
        let series = synthetic_futures_series(&cfg).unwrap();
        let m5 = series.resample(Timeframe::M5).unwrap();
        assert_eq!(m5.bars.len(), 2);
        assert!(m5.bars[0].open_time_utc < m5.bars[1].open_time_utc);
        assert_eq!(m5.contract_symbols, vec!["MESU26", "MESU26"]);
        assert_eq!(m5.roll_indices, vec![0]);
    }

    proptest::proptest! {
        #[test]
        fn prop_synthetic_series_is_always_valid_and_preserves_volume_on_resample(
            bar_count in 5usize..120,
            roll_opt in proptest::option::of(1usize..119),
            step_ticks in 1i64..6,
        ) {
            let start = Utc.with_ymd_and_hms(2026, 6, 15, 13, 30, 0).unwrap();
            let roll_at = roll_opt.filter(|&r| r < bar_count);
            let mut cfg = SyntheticFuturesConfig::mes_default(start, bar_count);
            cfg.roll_at = roll_at;
            cfg.step_ticks = step_ticks;

            let m1 = synthetic_futures_series(&cfg).unwrap();
            let expected_vol: u64 = m1.bars.iter().map(|b| b.tick_volume).sum();
            let m5 = m1.resample(Timeframe::M5).unwrap();
            let m5_vol: u64 = m5.bars.iter().map(|b| b.tick_volume).sum();
            proptest::prop_assert_eq!(m1.bars.len(), bar_count);
            proptest::prop_assert_eq!(m1.contract_symbols.len(), bar_count);
            proptest::prop_assert_eq!(m5_vol, expected_vol);
            proptest::prop_assert_eq!(m5.bars.len(), m5.contract_symbols.len());
            if let Some(r) = roll_at {
                proptest::prop_assert_eq!(m1.roll_indices, vec![r]);
                proptest::prop_assert!(!m5.roll_indices.is_empty());
            } else {
                proptest::prop_assert!(m1.roll_indices.is_empty());
                proptest::prop_assert!(m5.roll_indices.is_empty());
            }
        }
    }
}
