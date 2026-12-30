//! Exact `rust_decimal` technical indicator helpers (zero floating-point math).

use pg_core::decimal::{checked_add, checked_div, checked_mul, checked_sub};
use pg_data::UtcBar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

/// Simple moving average of the last `period` closing prices.
#[must_use]
pub fn sma(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period {
        return None;
    }
    let slice = &bars[bars.len() - period..];
    let mut sum = Decimal::ZERO;
    for bar in slice {
        sum = checked_add(sum, bar.close, "sma_sum").ok()?;
    }
    checked_div(sum, Decimal::from(period), "sma_div").ok()
}

/// Exponential moving average over closing prices (`k = 2 / (period + 1)`).
#[must_use]
pub fn ema(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period {
        return None;
    }
    let seed = sma(&bars[..period], period)?;
    let denom = Decimal::from(period + 1);
    let k = checked_div(dec!(2), denom, "ema_k").ok()?;
    let one_minus_k = checked_sub(Decimal::ONE, k, "ema_1_minus_k").ok()?;

    let mut current = seed;
    for bar in &bars[period..] {
        let term1 = checked_mul(bar.close, k, "ema_term1").ok()?;
        let term2 = checked_mul(current, one_minus_k, "ema_term2").ok()?;
        current = checked_add(term1, term2, "ema_update").ok()?;
    }
    Some(current)
}

/// Simple Average True Range (ATR) over the last `period` completed bars.
///
/// Requires `bars.len() >= period + 1` so every True Range uses a valid prior close.
#[must_use]
pub fn atr(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period + 1 {
        return None;
    }
    let start = bars.len() - period;
    let mut tr_sum = Decimal::ZERO;
    for i in start..bars.len() {
        let prev_close = bars[i - 1].close;
        let curr = &bars[i];
        let hl = checked_sub(curr.high, curr.low, "tr_hl").ok()?;
        let hc = checked_sub(curr.high, prev_close, "tr_hc").ok()?.abs();
        let lc = checked_sub(curr.low, prev_close, "tr_lc").ok()?.abs();
        let tr = hl.max(hc).max(lc);
        tr_sum = checked_add(tr_sum, tr, "tr_sum").ok()?;
    }
    checked_div(tr_sum, Decimal::from(period), "atr_div").ok()
}

/// Highest high across the `period` completed bars strictly BEFORE the last bar.
#[must_use]
pub fn donchian_high_prior(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period + 1 {
        return None;
    }
    let end = bars.len() - 1;
    let slice = &bars[end - period..end];
    slice.iter().map(|b| b.high).max()
}

/// Lowest low across the `period` completed bars strictly BEFORE the last bar.
#[must_use]
pub fn donchian_low_prior(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period + 1 {
        return None;
    }
    let end = bars.len() - 1;
    let slice = &bars[end - period..end];
    slice.iter().map(|b| b.low).min()
}

/// Relative Strength Index (RSI) in `[0, 100]` over the last `period` changes (exact `Decimal`).
#[must_use]
pub fn rsi(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period + 1 {
        return None;
    }
    let start = bars.len() - period;
    let mut gain_sum = Decimal::ZERO;
    let mut loss_sum = Decimal::ZERO;
    for i in start..bars.len() {
        let delta = checked_sub(bars[i].close, bars[i - 1].close, "rsi_delta").ok()?;
        if delta > Decimal::ZERO {
            gain_sum = checked_add(gain_sum, delta, "rsi_gain").ok()?;
        } else if delta < Decimal::ZERO {
            loss_sum = checked_add(loss_sum, delta.abs(), "rsi_loss").ok()?;
        }
    }
    if loss_sum <= Decimal::ZERO {
        return Some(dec!(100));
    }
    if gain_sum <= Decimal::ZERO {
        return Some(Decimal::ZERO);
    }
    let rs = checked_div(gain_sum, loss_sum, "rsi_rs").ok()?;
    let denom = checked_add(Decimal::ONE, rs, "rsi_denom").ok()?;
    let frac = checked_div(dec!(100), denom, "rsi_frac").ok()?;
    checked_sub(dec!(100), frac, "rsi_val").ok()
}

/// Kaufman Efficiency Ratio in `[0, 1]`: `|close - close[n]| / sum(|delta close|)`.
///
/// Values near `1.0` indicate clean directional trending; values near `0.0` indicate choppy range.
#[must_use]
pub fn efficiency_ratio(bars: &[UtcBar], period: usize) -> Option<Decimal> {
    if period == 0 || bars.len() < period + 1 {
        return None;
    }
    let end = bars.len() - 1;
    let start = end - period;
    let net_move = checked_sub(bars[end].close, bars[start].close, "er_net")
        .ok()?
        .abs();
    let mut volatility = Decimal::ZERO;
    for i in (start + 1)..=end {
        let step = checked_sub(bars[i].close, bars[i - 1].close, "er_step")
            .ok()?
            .abs();
        volatility = checked_add(volatility, step, "er_vol").ok()?;
    }
    if volatility <= Decimal::ZERO {
        return Some(Decimal::ZERO);
    }
    checked_div(net_move, volatility, "er_div").ok()
}

/// Exact `Decimal` square root via magnitude-scaled Newton-Raphson iterations
/// (zero floating-point math; converges accurately across tiny FX variances like `1e-12`).
#[must_use]
pub fn decimal_sqrt(value: Decimal) -> Option<Decimal> {
    if value < Decimal::ZERO {
        return None;
    }
    if value == Decimal::ZERO {
        return Some(Decimal::ZERO);
    }
    // Scale initial guess to ~sqrt(value) using powers of 100 so 1e-12..1e20 converge fast.
    let mut scaled = value;
    let mut guess_scale = Decimal::ONE;
    while scaled < dec!(0.01) {
        scaled *= dec!(100);
        guess_scale /= dec!(10);
    }
    while scaled > dec!(100) {
        scaled /= dec!(100);
        guess_scale *= dec!(10);
    }
    let mut x = guess_scale * dec!(3);
    if x <= Decimal::ZERO {
        x = value;
    }
    for _ in 0..32 {
        let next = (x + value / x) / dec!(2);
        let tol = (x * dec!(0.000000000001)).max(Decimal::new(1, 24));
        if (next - x).abs() <= tol {
            return Some(next);
        }
        x = next;
    }
    Some(x)
}

/// Bollinger Bands `(lower, middle_sma, upper)` using exact `Decimal` math.
#[must_use]
pub fn bollinger_bands(
    bars: &[UtcBar],
    period: usize,
    std_mult: Decimal,
) -> Option<(Decimal, Decimal, Decimal)> {
    let mean = sma(bars, period)?;
    let slice = &bars[bars.len() - period..];
    let mut var_sum = Decimal::ZERO;
    for bar in slice {
        let diff = checked_sub(bar.close, mean, "bb_diff").ok()?;
        let sq = checked_mul(diff, diff, "bb_sq").ok()?;
        var_sum = checked_add(var_sum, sq, "bb_var_sum").ok()?;
    }
    checked_div(var_sum, Decimal::from(period), "bb_var")
        .ok()
        .and_then(|variance| {
            let std = decimal_sqrt(variance)?;
            let band = checked_mul(std, std_mult, "bb_band").ok()?;
            Some((mean - band, mean, mean + band))
        })
}

/// Volume-Weighted Average Price (VWAP) using exact `Decimal` math and typical price `(H + L + C) / 3`.
///
/// Returns `None` when `bars` is empty, total volume is zero, or checked arithmetic overflows.
#[must_use]
pub fn vwap(bars: &[UtcBar]) -> Option<Decimal> {
    if bars.is_empty() {
        return None;
    }
    let mut pv_sum = Decimal::ZERO;
    let mut vol_sum = Decimal::ZERO;
    for bar in bars {
        if bar.tick_volume == 0 {
            continue;
        }
        let hl = checked_add(bar.high, bar.low, "vwap_hl").ok()?;
        let hlc = checked_add(hl, bar.close, "vwap_hlc").ok()?;
        let tp = checked_div(hlc, dec!(3), "vwap_tp").ok()?;
        let vol = Decimal::from(bar.tick_volume);
        let pv = checked_mul(tp, vol, "vwap_pv").ok()?;
        pv_sum = checked_add(pv_sum, pv, "vwap_pv_sum").ok()?;
        vol_sum = checked_add(vol_sum, vol, "vwap_vol_sum").ok()?;
    }
    if vol_sum <= Decimal::ZERO {
        return None;
    }
    checked_div(pv_sum, vol_sum, "vwap_div").ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use chrono::{Duration, TimeZone, Utc};
    use pg_data::Timeframe;
    use rust_decimal_macros::dec;

    use super::*;

    fn mk_series(closes: &[Decimal]) -> Vec<UtcBar> {
        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 0, 0, 0).unwrap();
        closes
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                UtcBar::new(
                    "EURUSD".to_owned(),
                    Timeframe::M15,
                    t0 + Duration::minutes(15 * i as i64),
                    c,
                    c + dec!(0.0010),
                    c - dec!(0.0010),
                    c,
                    100,
                    4,
                )
            })
            .collect()
    }

    #[test]
    fn computes_exact_sma_ema_and_atr() {
        let closes = [dec!(1.0), dec!(2.0), dec!(3.0), dec!(4.0), dec!(5.0)];
        let bars = mk_series(&closes);

        assert_eq!(sma(&bars, 5), Some(dec!(3.0)));
        assert_eq!(sma(&bars, 6), None);
        assert!(ema(&bars, 3).unwrap() > dec!(3.0));
        assert!(atr(&bars, 3).unwrap() > dec!(0.0));
    }

    #[test]
    fn decimal_sqrt_converges_for_small_fx_variances_and_large_values() {
        let tiny = decimal_sqrt(dec!(0.0000000001)).unwrap(); // 1e-10 -> 1e-5
        assert!((tiny - dec!(0.00001)).abs() <= dec!(0.000000001));

        let ultra_tiny = decimal_sqrt(dec!(0.000000000001)).unwrap(); // 1e-12 -> 1e-6
        assert!((ultra_tiny - dec!(0.000001)).abs() <= dec!(0.0000000001));

        let big = decimal_sqrt(dec!(10000000000)).unwrap(); // 1e10 -> 1e5
        assert!((big - dec!(100000)).abs() <= dec!(0.001));
    }

    #[test]
    fn computes_exact_vwap_and_handles_empty_or_zero_volume() {
        assert_eq!(vwap(&[]), None);

        let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 13, 30, 0).unwrap();
        let zero_vol = vec![UtcBar::new(
            "MES".to_owned(),
            Timeframe::M5,
            t0,
            dec!(5500.00),
            dec!(5502.00),
            dec!(5498.00),
            dec!(5500.00),
            0,
            1,
        )];
        assert_eq!(vwap(&zero_vol), None);

        // Bar 1: TP = (12 + 6 + 9)/3 = 9, vol = 10 -> PV = 90
        // Bar 2: TP = (18 + 12 + 15)/3 = 15, vol = 30 -> PV = 450
        // VWAP = (90 + 450) / (10 + 30) = 540 / 40 = 13.5
        let bars = vec![
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0,
                dec!(8),
                dec!(12),
                dec!(6),
                dec!(9),
                10,
                1,
            ),
            UtcBar::new(
                "MES".to_owned(),
                Timeframe::M5,
                t0 + Duration::minutes(5),
                dec!(14),
                dec!(18),
                dec!(12),
                dec!(15),
                30,
                1,
            ),
        ];
        assert_eq!(vwap(&bars), Some(dec!(13.5)));
    }
}
