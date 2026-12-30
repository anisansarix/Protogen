//! Deterministic UTC OHLCV bar resampling (e.g., `M1 -> M5/M15/H1`, `H1 -> H4`)
//! aligned to UTC epoch boundaries.

use chrono::{DateTime, TimeZone, Utc};

use crate::bar::{Timeframe, UtcBar};
use crate::error::DataError;

/// Resamples closed UTC bars into a coarser `target` timeframe aligned to UTC epoch boundaries.
///
/// Rejects downsampling requests where any input bar has a timeframe coarser than `target`.
pub fn resample_bars(bars: &[UtcBar], target: Timeframe) -> Result<Vec<UtcBar>, DataError> {
    if let Some(bad) = bars
        .iter()
        .find(|b| b.timeframe.duration_seconds() > target.duration_seconds())
    {
        return Err(DataError::InvalidDataset {
            symbol: bad.symbol.clone(),
            timeframe: target.as_str().to_owned(),
            reason: format!("cannot downsample from {} to {}", bad.timeframe, target),
        });
    }
    Ok(resample_aligned(bars, target))
}

/// Resamples closed `M1` UTC bars into closed `M5` bars aligned to 5-minute UTC boundaries.
#[must_use]
pub fn resample_m1_to_m5(m1_bars: &[UtcBar]) -> Vec<UtcBar> {
    resample_aligned(m1_bars, Timeframe::M5)
}

/// Resamples closed `M1` UTC bars into closed `M15` bars aligned to 15-minute UTC boundaries.
#[must_use]
pub fn resample_m1_to_m15(m1_bars: &[UtcBar]) -> Vec<UtcBar> {
    resample_aligned(m1_bars, Timeframe::M15)
}

/// Resamples closed `M1` UTC bars into closed `H1` bars aligned to top-of-hour UTC boundaries.
#[must_use]
pub fn resample_m1_to_h1(m1_bars: &[UtcBar]) -> Vec<UtcBar> {
    resample_aligned(m1_bars, Timeframe::H1)
}

/// Returns the UTC-epoch-aligned bucket start for `ts` at `target` timeframe.
#[must_use]
pub(crate) fn bucket_start_utc(ts: DateTime<Utc>, target: Timeframe) -> Option<DateTime<Utc>> {
    let step = target.duration_seconds();
    let aligned = ts.timestamp().div_euclid(step).checked_mul(step)?;
    Utc.timestamp_opt(aligned, 0).single()
}

/// Resamples closed `H1` UTC bars into closed `H4` bars aligned to `00/04/08/12/16/20 UTC`.
#[must_use]
pub fn resample_h1_to_h4(h1_bars: &[UtcBar]) -> Vec<UtcBar> {
    resample_aligned(h1_bars, Timeframe::H4)
}

/// Resamples strictly closed bars into strictly completed `target` buckets at `now_utc`.
///
/// Drops any input bar not closed by `now_utc` and any trailing output bucket whose
/// `open_time_utc + target.duration_seconds() > now_utc`. Naturally handles weekends
/// and session gaps once the bucket's wall-clock end has passed.
pub fn resample_bars_closed(
    bars: &[UtcBar],
    target: Timeframe,
    now_utc: DateTime<Utc>,
) -> Result<Vec<UtcBar>, DataError> {
    if let Some(bad) = bars
        .iter()
        .find(|b| b.timeframe.duration_seconds() > target.duration_seconds())
    {
        return Err(DataError::InvalidDataset {
            symbol: bad.symbol.clone(),
            timeframe: target.as_str().to_owned(),
            reason: format!("cannot downsample from {} to {}", bad.timeframe, target),
        });
    }
    let closed_input: Vec<UtcBar> = bars
        .iter()
        .filter(|b| b.is_closed_at(now_utc))
        .cloned()
        .collect();
    let mut out = resample_aligned(&closed_input, target);
    out.retain(|b| b.is_closed_at(now_utc));
    Ok(out)
}

/// Resamples strictly closed `H1` bars into strictly completed `H4` bars at `now_utc`.
#[must_use]
pub fn resample_h1_to_h4_closed(h1_bars: &[UtcBar], now_utc: DateTime<Utc>) -> Vec<UtcBar> {
    let closed_input: Vec<UtcBar> = h1_bars
        .iter()
        .filter(|b| b.is_closed_at(now_utc))
        .cloned()
        .collect();
    let mut out = resample_aligned(&closed_input, Timeframe::H4);
    out.retain(|b| b.is_closed_at(now_utc));
    out
}

fn resample_aligned(bars: &[UtcBar], target: Timeframe) -> Vec<UtcBar> {
    let mut out: Vec<UtcBar> = Vec::new();
    let mut current: Option<UtcBar> = None;
    let mut current_bucket: Option<DateTime<Utc>> = None;

    for bar in bars {
        let Some(bucket) = bucket_start_utc(bar.open_time_utc, target) else {
            continue;
        };

        if current_bucket == Some(bucket) {
            if let Some(acc) = current.as_mut() {
                if bar.high > acc.high {
                    acc.high = bar.high;
                }
                if bar.low < acc.low {
                    acc.low = bar.low;
                }
                acc.close = bar.close;
                acc.tick_volume = acc.tick_volume.saturating_add(bar.tick_volume);
                // Conservative: keep worst spread observed inside the resampled bar.
                if bar.spread_points > acc.spread_points {
                    acc.spread_points = bar.spread_points;
                }
            }
        } else {
            if let Some(done) = current.take() {
                out.push(done);
            }
            current_bucket = Some(bucket);
            current = Some(UtcBar::new(
                bar.symbol.clone(),
                target,
                bucket,
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.tick_volume,
                bar.spread_points,
            ));
        }
    }

    if let Some(done) = current {
        out.push(done);
    }
    out
}

/// Output of [`resample_aligned_with_contracts`].
pub(crate) struct ResampledContractSeries {
    pub bars: Vec<UtcBar>,
    pub contracts: Vec<String>,
    pub roll_indices: Vec<usize>,
}

/// Resamples bars together with parallel contract symbols, flagging any bucket that
/// starts on a new contract or experiences an intra-bucket contract roll transition.
pub(crate) fn resample_aligned_with_contracts(
    bars: &[UtcBar],
    contracts: &[String],
    target: Timeframe,
) -> Result<ResampledContractSeries, DataError> {
    if bars.len() != contracts.len() {
        return Err(DataError::InvalidDataset {
            symbol: bars.first().map_or_else(String::new, |b| b.symbol.clone()),
            timeframe: target.as_str().to_owned(),
            reason: format!(
                "bars length ({}) does not match contract_symbols length ({})",
                bars.len(),
                contracts.len()
            ),
        });
    }
    if let Some(bad) = bars
        .iter()
        .find(|b| b.timeframe.duration_seconds() > target.duration_seconds())
    {
        return Err(DataError::InvalidDataset {
            symbol: bad.symbol.clone(),
            timeframe: target.as_str().to_owned(),
            reason: format!("cannot downsample from {} to {}", bad.timeframe, target),
        });
    }

    let mut out_bars: Vec<UtcBar> = Vec::new();
    let mut out_contracts: Vec<String> = Vec::new();
    let mut roll_indices: Vec<usize> = Vec::new();

    let mut current: Option<UtcBar> = None;
    let mut current_bucket: Option<DateTime<Utc>> = None;
    let mut current_contract: Option<String> = None;
    let mut current_bucket_rolled = false;
    let mut prev_emitted_contract: Option<String> = None;

    for (bar, contract) in bars.iter().zip(contracts.iter()) {
        let Some(bucket) = bucket_start_utc(bar.open_time_utc, target) else {
            continue;
        };

        if current_bucket == Some(bucket) {
            if let Some(acc) = current.as_mut() {
                if bar.high > acc.high {
                    acc.high = bar.high;
                }
                if bar.low < acc.low {
                    acc.low = bar.low;
                }
                acc.close = bar.close;
                acc.tick_volume = acc.tick_volume.saturating_add(bar.tick_volume);
                if bar.spread_points > acc.spread_points {
                    acc.spread_points = bar.spread_points;
                }
            }
            if current_contract.as_deref() != Some(contract.as_str()) {
                current_bucket_rolled = true;
                current_contract = Some(contract.clone());
            }
        } else {
            if let (Some(done), Some(done_contract)) = (current.take(), current_contract.take()) {
                let idx = out_bars.len();
                let boundary_roll = prev_emitted_contract
                    .as_deref()
                    .is_some_and(|prev| prev != done_contract.as_str());
                if current_bucket_rolled || boundary_roll {
                    roll_indices.push(idx);
                }
                prev_emitted_contract = Some(done_contract.clone());
                out_bars.push(done);
                out_contracts.push(done_contract);
            }
            current_bucket = Some(bucket);
            current_contract = Some(contract.clone());
            current_bucket_rolled = false;
            current = Some(UtcBar::new(
                bar.symbol.clone(),
                target,
                bucket,
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.tick_volume,
                bar.spread_points,
            ));
        }
    }

    if let (Some(done), Some(done_contract)) = (current, current_contract) {
        let idx = out_bars.len();
        let boundary_roll = prev_emitted_contract
            .as_deref()
            .is_some_and(|prev| prev != done_contract.as_str());
        if current_bucket_rolled || boundary_roll {
            roll_indices.push(idx);
        }
        out_bars.push(done);
        out_contracts.push(done_contract);
    }

    Ok(ResampledContractSeries {
        bars: out_bars,
        contracts: out_contracts,
        roll_indices,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn resamples_h1_bars_into_aligned_h4_buckets() {
        let bars: Vec<UtcBar> = (0..5)
            .map(|h| {
                let ts = Utc.with_ymd_and_hms(2026, 6, 15, h, 0, 0).unwrap();
                UtcBar::new(
                    "USDJPY".to_owned(),
                    Timeframe::H1,
                    ts,
                    dec!(150.0) + Decimal::from(h),
                    dec!(151.0) + Decimal::from(h),
                    dec!(149.0) + Decimal::from(h),
                    dec!(150.5) + Decimal::from(h),
                    100,
                    3 + i64::from(h),
                )
            })
            .collect();
        let h4 = resample_h1_to_h4(&bars);
        assert_eq!(h4.len(), 2);
        assert_eq!(h4[0].timeframe, Timeframe::H4);
        assert_eq!(h4[0].open, dec!(150.0));
        assert_eq!(h4[0].high, dec!(154.0));
        assert_eq!(h4[0].low, dec!(149.0));
        assert_eq!(h4[0].close, dec!(153.5));
        assert_eq!(h4[0].tick_volume, 400);
        assert_eq!(h4[0].spread_points, 6);
    }

    #[test]
    fn resamples_m1_to_m5_m15_h1_with_closed_bar_visibility_and_cme_session() {
        use chrono::Duration;
        use pg_core::CmeSession;

        let start = Utc.with_ymd_and_hms(2026, 6, 15, 13, 30, 0).unwrap(); // 09:30 EDT RTH
        let m1: Vec<UtcBar> = (0..65)
            .map(|m| {
                let ts = start + Duration::minutes(m);
                let base = dec!(5500.00) + Decimal::from(m) * dec!(0.25);
                UtcBar::new(
                    "MES".to_owned(),
                    Timeframe::M1,
                    ts,
                    base,
                    base + dec!(0.50),
                    base - dec!(0.25),
                    base + dec!(0.25),
                    10,
                    0,
                )
            })
            .collect();

        let m5 = resample_m1_to_m5(&m1);
        assert_eq!(m5.len(), 13);
        assert_eq!(m5[0].timeframe, Timeframe::M5);
        assert_eq!(m5[0].open_time_utc, start);
        assert_eq!(m5[0].tick_volume, 50);
        assert_eq!(m5[0].cme_session(), CmeSession::Rth);
        assert!(!m5[0].is_closed_at(start + Duration::seconds(299)));
        assert!(m5[0].is_closed_at(start + Duration::seconds(300)));

        let m15 = resample_m1_to_m15(&m1);
        assert_eq!(m15.len(), 5);
        assert_eq!(m15[0].tick_volume, 150);
        assert!(!m15[0].is_closed_at(start + Duration::seconds(899)));
        assert!(m15[0].is_closed_at(start + Duration::seconds(900)));

        let h1 = resample_m1_to_h1(&m1);
        assert_eq!(h1.len(), 2);
        assert_eq!(
            h1[0].open_time_utc,
            Utc.with_ymd_and_hms(2026, 6, 15, 13, 0, 0).unwrap()
        );
        assert_eq!(h1[0].tick_volume, 300); // 13:30..13:59
        assert_eq!(h1[1].tick_volume, 350); // 14:00..14:34
        assert!(!h1[0].is_closed_at(Utc.with_ymd_and_hms(2026, 6, 15, 13, 59, 59).unwrap()));
        assert!(h1[0].is_closed_at(Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap()));

        // Reject downsampling H1 -> M5.
        assert!(resample_bars(&h1, Timeframe::M5).is_err());
    }
}
