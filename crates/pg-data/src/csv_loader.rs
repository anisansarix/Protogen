//! CSV historical bar loader supporting both ProtoGen comma-separated CSV and
//! native MetaTrader 5 tab-separated bar exports (`Symbols -> Bars -> Export Bars`).
//!
//! Converts every bar's broker-local timestamp to UTC **individually** via explicit
//! `MT5_SERVER_TZ` (`chrono-tz`) and validates structural integrity before returning.

use std::fs;
use std::path::Path;
use std::str::FromStr;

use chrono::NaiveDateTime;
use pg_core::{broker_local_to_utc, parse_tz};
use rust_decimal::Decimal;

use crate::bar::{Timeframe, UtcBar};
use crate::error::DataError;
use crate::validator::validate_bars;

/// Loads, converts per-bar to UTC, and validates bars from a CSV/TSV file.
pub fn load_bars_from_csv_file(
    path: &Path,
    symbol: &str,
    timeframe: Timeframe,
    server_tz_name: &str,
) -> Result<Vec<UtcBar>, DataError> {
    let raw = fs::read_to_string(path).map_err(|err| DataError::InvalidDataset {
        symbol: symbol.to_owned(),
        timeframe: timeframe.as_str().to_owned(),
        reason: format!("failed to read '{}': {err}", path.display()),
    })?;
    parse_bars_csv(&raw, symbol, timeframe, server_tz_name)
}

/// Parses comma-separated or MT5 tab-separated bar text with per-bar `server_tz_name` -> UTC.
pub fn parse_bars_csv(
    content: &str,
    symbol: &str,
    timeframe: Timeframe,
    server_tz_name: &str,
) -> Result<Vec<UtcBar>, DataError> {
    let tz = parse_tz(server_tz_name).map_err(|err| DataError::InvalidDataset {
        symbol: symbol.to_owned(),
        timeframe: timeframe.as_str().to_owned(),
        reason: err.to_string(),
    })?;

    let mut bars = Vec::new();
    let upper_sym = symbol.to_ascii_uppercase();

    for (line_idx, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Skip header lines containing alphabetic labels (e.g., "<DATE>" or "broker_time_raw").
        if line.starts_with('<') || line.starts_with("broker_time") || line.starts_with("date") {
            continue;
        }

        let bar = if line.contains('\t') {
            parse_mt5_tsv_row(line, &upper_sym, timeframe, tz, line_idx + 1)?
        } else {
            parse_pg_csv_row(line, &upper_sym, timeframe, tz, line_idx + 1)?
        };
        bars.push(bar);
    }

    let report = validate_bars(&bars);
    if !report.is_valid {
        return Err(DataError::InvalidDataset {
            symbol: upper_sym,
            timeframe: timeframe.as_str().to_owned(),
            reason: format!(
                "validation failed with {} critical issue(s)",
                report.critical_issues.len()
            ),
        });
    }

    Ok(bars)
}

fn parse_mt5_tsv_row(
    line: &str,
    symbol: &str,
    timeframe: Timeframe,
    tz: chrono_tz::Tz,
    line_no: usize,
) -> Result<UtcBar, DataError> {
    // MT5 Export Bars columns: <DATE> <TIME> <OPEN> <HIGH> <LOW> <CLOSE> <TICKVOL> <VOL> <SPREAD>
    let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
    let mk_err = |reason: String| DataError::InvalidDataset {
        symbol: symbol.to_owned(),
        timeframe: timeframe.as_str().to_owned(),
        reason: format!("line {line_no}: {reason}"),
    };
    if cols.len() < 9 {
        return Err(mk_err(format!(
            "expected >= 9 tab-separated MT5 columns, got {}",
            cols.len()
        )));
    }
    let dt_str = format!("{} {}", cols[0], cols[1]);
    let naive = NaiveDateTime::parse_from_str(&dt_str, "%Y.%m.%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(&dt_str, "%Y-%m-%d %H:%M:%S"))
        .map_err(|e| mk_err(format!("invalid MT5 timestamp '{dt_str}': {e}")))?;
    let utc = broker_local_to_utc(naive, tz).map_err(|e| mk_err(e.to_string()))?;

    let open = Decimal::from_str(cols[2]).map_err(|e| mk_err(format!("bad open: {e}")))?;
    let high = Decimal::from_str(cols[3]).map_err(|e| mk_err(format!("bad high: {e}")))?;
    let low = Decimal::from_str(cols[4]).map_err(|e| mk_err(format!("bad low: {e}")))?;
    let close = Decimal::from_str(cols[5]).map_err(|e| mk_err(format!("bad close: {e}")))?;
    let tick_vol = cols[6]
        .parse::<u64>()
        .map_err(|e| mk_err(format!("bad tick_volume: {e}")))?;
    let spread = cols[8]
        .parse::<i64>()
        .map_err(|e| mk_err(format!("bad spread: {e}")))?;

    Ok(UtcBar::new(
        symbol.to_owned(),
        timeframe,
        utc,
        open,
        high,
        low,
        close,
        tick_vol,
        spread,
    ))
}

fn parse_pg_csv_row(
    line: &str,
    symbol: &str,
    timeframe: Timeframe,
    tz: chrono_tz::Tz,
    line_no: usize,
) -> Result<UtcBar, DataError> {
    // ProtoGen CSV: broker_time_raw,open,high,low,close,tick_volume,spread_points
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    let mk_err = |reason: String| DataError::InvalidDataset {
        symbol: symbol.to_owned(),
        timeframe: timeframe.as_str().to_owned(),
        reason: format!("line {line_no}: {reason}"),
    };
    if cols.len() < 7 {
        return Err(mk_err(format!(
            "expected 7 CSV columns, got {}",
            cols.len()
        )));
    }
    let naive = NaiveDateTime::parse_from_str(cols[0], "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(cols[0], "%Y-%m-%d %H:%M:%S"))
        .map_err(|e| mk_err(format!("invalid timestamp '{}': {e}", cols[0])))?;
    let utc = broker_local_to_utc(naive, tz).map_err(|e| mk_err(e.to_string()))?;

    let open = Decimal::from_str(cols[1]).map_err(|e| mk_err(format!("bad open: {e}")))?;
    let high = Decimal::from_str(cols[2]).map_err(|e| mk_err(format!("bad high: {e}")))?;
    let low = Decimal::from_str(cols[3]).map_err(|e| mk_err(format!("bad low: {e}")))?;
    let close = Decimal::from_str(cols[4]).map_err(|e| mk_err(format!("bad close: {e}")))?;
    let tick_vol = cols[5]
        .parse::<u64>()
        .map_err(|e| mk_err(format!("bad tick_volume: {e}")))?;
    let spread = cols[6]
        .parse::<i64>()
        .map_err(|e| mk_err(format!("bad spread: {e}")))?;

    Ok(UtcBar::new(
        symbol.to_owned(),
        timeframe,
        utc,
        open,
        high,
        low,
        close,
        tick_vol,
        spread,
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    #[test]
    fn parses_mt5_tsv_with_per_bar_dst_conversion() {
        let sample = "\
<DATE>\t<TIME>\t<OPEN>\t<HIGH>\t<LOW>\t<CLOSE>\t<TICKVOL>\t<VOL>\t<SPREAD>
2026.01.15\t12:00:00\t1.08000\t1.08120\t1.07950\t1.08080\t320\t0\t4
2026.07.15\t12:00:00\t1.09000\t1.09150\t1.08940\t1.09100\t410\t0\t5
";
        let bars = parse_bars_csv(sample, "eurusd", Timeframe::H1, "Europe/Athens").unwrap();
        assert_eq!(bars.len(), 2);
        // Winter EET (UTC+2) -> 10:00 UTC
        assert_eq!(
            bars[0].open_time_utc,
            Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap()
        );
        // Summer EEST (UTC+3) -> 09:00 UTC
        assert_eq!(
            bars[1].open_time_utc,
            Utc.with_ymd_and_hms(2026, 7, 15, 9, 0, 0).unwrap()
        );
    }

    #[test]
    fn parses_protogen_comma_csv_cleanly() {
        let sample = "\
broker_time_raw,open,high,low,close,tick_volume,spread_points
2026-06-15T12:00:00,1.08500,1.08600,1.08450,1.08550,250,4
2026-06-15T12:15:00,1.08550,1.08620,1.08500,1.08590,210,4
";
        let bars = parse_bars_csv(sample, "EURUSD", Timeframe::M15, "Europe/Athens").unwrap();
        assert_eq!(bars.len(), 2);
    }
}
