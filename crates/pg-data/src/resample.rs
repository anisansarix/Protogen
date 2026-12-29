//! Deterministic UTC OHLCV bar resampling (e.g., `H1 -> H4`) aligned to UTC epoch boundaries.

use chrono::{DateTime, Timelike, Utc};

use crate::bar::{Timeframe, UtcBar};

/// Resamples closed `H1` UTC bars into closed `H4` bars aligned to `00/04/08/12/16/20 UTC`.
#[must_use]
pub fn resample_h1_to_h4(h1_bars: &[UtcBar]) -> Vec<UtcBar> {
    let mut out: Vec<UtcBar> = Vec::new();
    let mut current: Option<UtcBar> = None;
    let mut current_bucket: Option<DateTime<Utc>> = None;

    for bar in h1_bars {
        let h4_hour = (bar.open_time_utc.hour() / 4) * 4;
        let bucket = match bar
            .open_time_utc
            .date_naive()
            .and_hms_opt(h4_hour, 0, 0)
            .map(|ndt| ndt.and_utc())
        {
            Some(ts) => ts,
            None => continue,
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
                // Conservative: keep worst spread observed inside the H4 bar.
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
                Timeframe::H4,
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
}
