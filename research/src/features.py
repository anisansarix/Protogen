"""Strictly causal multi-factor & cross-pair feature engineering for Phase 4 ML.

Every feature computed at bar index `t` depends ONLY on completed data `<= close(t)`.
Covers:
1. Cross-pair USD & JPY strength indices + risk-on/gold divergence
2. Volatility percentiles & compression-expansion ratios
3. DST-aware session liquidity clock (Europe/London, America/New_York, Asia/Tokyo)
4. Multi-timeframe return & EMA-distance z-scores (H1 / H4 / D1 / W1 horizons)
5. Market structure distances (Asian range, PDH/PDL, Donchian position, spread/ATR)
"""

from __future__ import annotations

import numpy as np
import pandas as pd

from data_loader import InstrumentSpec


def _ema(s: pd.Series, span: int) -> pd.Series:
    return s.ewm(span=span, adjust=False, min_periods=span).mean()


def _atr(df: pd.DataFrame, period: int) -> pd.Series:
    prev_close = df["close"].shift(1)
    tr = pd.concat(
        [
            df["high"] - df["low"],
            (df["high"] - prev_close).abs(),
            (df["low"] - prev_close).abs(),
        ],
        axis=1,
    ).max(axis=1)
    return tr.rolling(period, min_periods=period).mean()


def _rsi(close: pd.Series, period: int = 14) -> pd.Series:
    delta = close.diff()
    gain = delta.clip(lower=0.0).rolling(period, min_periods=period).mean()
    loss = (-delta.clip(upper=0.0)).rolling(period, min_periods=period).mean()
    rs = gain / loss.replace(0.0, np.nan)
    return (100.0 - 100.0 / (1.0 + rs)).fillna(50.0)


def _efficiency_ratio(close: pd.Series, period: int) -> pd.Series:
    net = (close - close.shift(period)).abs()
    vol = close.diff().abs().rolling(period, min_periods=period).sum()
    return (net / vol.replace(0.0, np.nan)).clip(0.0, 1.0)


def _rolling_zscore(s: pd.Series, window: int) -> pd.Series:
    mu = s.rolling(window, min_periods=max(20, window // 4)).mean()
    sd = s.rolling(window, min_periods=max(20, window // 4)).std(ddof=0)
    return ((s - mu) / sd.replace(0.0, np.nan)).clip(-5.0, 5.0)


def build_cross_pair_indices(
    bars_by_sym: dict[str, pd.DataFrame],
    master_index: pd.DatetimeIndex,
) -> pd.DataFrame:
    """Computes strictly causal USD strength, JPY strength, and risk-on indices."""
    log_rets: dict[str, pd.Series] = {}
    for sym, df in bars_by_sym.items():
        c = df["close"].reindex(master_index).ffill()
        log_rets[sym] = np.log(c / c.shift(1))

    def sum_ret(sym: str, h: int) -> pd.Series:
        return log_rets[sym].rolling(h, min_periods=h).sum()

    idx_df = pd.DataFrame(index=master_index)
    for h in (6, 24, 72):
        # Positive USD strength = USD appreciating against EUR, GBP, AUD, and vs JPY.
        usd_terms = []
        for s in ("EURUSD", "GBPUSD", "AUDUSD"):
            if s in log_rets:
                usd_terms.append(-sum_ret(s, h))
        if "USDJPY" in log_rets:
            usd_terms.append(sum_ret("USDJPY", h))
        usd_raw = pd.concat(usd_terms, axis=1).mean(axis=1)
        idx_df[f"usd_strength_{h}h"] = _rolling_zscore(usd_raw, 240)

        # Positive JPY strength = JPY appreciating (USDJPY, EURJPY, GBPJPY falling).
        jpy_terms = [-sum_ret(s, h) for s in ("USDJPY", "EURJPY", "GBPJPY") if s in log_rets]
        jpy_raw = pd.concat(jpy_terms, axis=1).mean(axis=1)
        idx_df[f"jpy_strength_{h}h"] = _rolling_zscore(jpy_raw, 240)

        # Risk-on / Gold divergence: AUDUSD + GBPJPY - XAUUSD.
        ro_terms = []
        if "AUDUSD" in log_rets:
            ro_terms.append(sum_ret("AUDUSD", h))
        if "GBPJPY" in log_rets:
            ro_terms.append(sum_ret("GBPJPY", h))
        if "XAUUSD" in log_rets:
            ro_terms.append(-sum_ret("XAUUSD", h))
        ro_raw = pd.concat(ro_terms, axis=1).mean(axis=1)
        idx_df[f"risk_on_{h}h"] = _rolling_zscore(ro_raw, 240)

    # Cross-pair dispersion (regime indicator: trending currencies vs quiet chop).
    disp_24 = pd.concat([sum_ret(s, 24) for s in log_rets], axis=1).std(axis=1)
    idx_df["fx_dispersion_24h"] = _rolling_zscore(disp_24, 240)
    return idx_df


def build_symbol_features(
    symbol: str,
    df: pd.DataFrame,
    spec: InstrumentSpec,
    cross_indices: pd.DataFrame,
) -> pd.DataFrame:
    """Builds causal feature matrix for one symbol aligned to `df.index`."""
    c = df["close"]
    h = df["high"]
    l = df["low"]
    o = df["open"]
    atr10 = _atr(df, 10)
    atr14 = _atr(df, 14)
    atr50 = _atr(df, 50)
    atr60 = _atr(df, 60)
    atr120 = _atr(df, 120)

    feat = pd.DataFrame(index=df.index)

    # 1. Multi-timeframe return z-scores (6h, 24h~D1, 72h~3D, 168h~W1, 336h~2W).
    for horizon in (3, 6, 12, 24, 72, 168, 336):
        lr = np.log(c / c.shift(horizon))
        feat[f"ret_z_{horizon}h"] = _rolling_zscore(lr, max(240, horizon * 2))

    # 2. EMA trend distances normalized by ATR(14).
    safe_atr = atr14.replace(0.0, np.nan)
    e20 = _ema(c, 20)
    e50 = _ema(c, 50)
    e200 = _ema(c, 200)
    feat["ema20_dist_atr"] = ((c - e20) / safe_atr).clip(-8.0, 8.0)
    feat["ema50_dist_atr"] = ((c - e50) / safe_atr).clip(-10.0, 10.0)
    feat["ema200_dist_atr"] = ((c - e200) / safe_atr).clip(-15.0, 15.0)
    feat["ema50_200_spread_atr"] = ((e50 - e200) / safe_atr).clip(-15.0, 15.0)
    feat["ema20_slope_atr"] = ((e20 - e20.shift(6)) / safe_atr).clip(-5.0, 5.0)

    # 3. Volatility percentiles, squeeze ratios, and realized vol.
    atr_pct = atr14 / c.replace(0.0, np.nan)
    feat["atr_pct_rank_120"] = atr_pct.rolling(120, min_periods=60).rank(pct=True)
    feat["atr_pct_rank_240"] = atr_pct.rolling(240, min_periods=100).rank(pct=True)
    feat["atr_ratio_10_60"] = (atr10 / atr60.replace(0.0, np.nan)).clip(0.1, 4.0)
    feat["atr_ratio_14_120"] = (atr14 / atr120.replace(0.0, np.nan)).clip(0.1, 4.0)
    feat["atr_ratio_14_50"] = (atr14 / atr50.replace(0.0, np.nan)).clip(0.1, 4.0)
    lr1 = np.log(c / c.shift(1))
    rv24 = lr1.rolling(24, min_periods=24).std(ddof=0)
    rv120 = lr1.rolling(120, min_periods=60).std(ddof=0)
    feat["rvol_ratio_24_120"] = (rv24 / rv120.replace(0.0, np.nan)).clip(0.1, 4.0)
    feat["vol_of_vol_120"] = _rolling_zscore(rv24, 240)

    # 4. Trend cleanliness (Kaufman Efficiency Ratio) + Oscillators + Structure.
    feat["er_12"] = _efficiency_ratio(c, 12)
    feat["er_24"] = _efficiency_ratio(c, 24)
    feat["er_72"] = _efficiency_ratio(c, 72)
    feat["rsi_14"] = (_rsi(c, 14) - 50.0) / 50.0
    sma20 = c.rolling(20, min_periods=20).mean()
    std20 = c.rolling(20, min_periods=20).std(ddof=0).replace(0.0, np.nan)
    feat["bb_pos_20"] = ((c - sma20) / (2.0 * std20)).clip(-3.0, 3.0)
    feat["bb_width_rank_120"] = (4.0 * std20 / sma20).rolling(120, min_periods=60).rank(pct=True)

    # Prior completed Donchian positions (shift(1) ensures zero self-inclusion).
    for ch in (24, 55, 120):
        hi = h.shift(1).rolling(ch, min_periods=ch).max()
        lo = l.shift(1).rolling(ch, min_periods=ch).min()
        width = (hi - lo).replace(0.0, np.nan)
        feat[f"donchian_pos_{ch}"] = ((c - lo) / width).clip(-0.5, 1.5)
        feat[f"donchian_break_up_{ch}"] = (c > hi).astype(np.float64)
        feat[f"donchian_break_dn_{ch}"] = (c < lo).astype(np.float64)

    # Candle anatomy.
    bar_range = (h - l).replace(0.0, np.nan)
    feat["candle_body_signed"] = ((c - o) / bar_range).clip(-1.0, 1.0)
    feat["upper_wick_ratio"] = ((h - np.maximum(o, c)) / bar_range).clip(0.0, 1.0)
    feat["lower_wick_ratio"] = ((np.minimum(o, c) - l) / bar_range).clip(0.0, 1.0)
    feat["bar_range_atr"] = (bar_range / safe_atr).clip(0.0, 8.0)

    # Cost-awareness feature (spread relative to ATR).
    spread_px = np.where(
        df["spread_points"] > 0,
        df["spread_points"] * spec.tick_size,
        spec.typical_spread_pips * spec.pip_size,
    )
    feat["spread_atr_ratio"] = (spread_px / safe_atr).clip(0.0, 2.0)

    # Prior UTC day high/low distances normalized by ATR (strictly previous completed day!).
    daily = pd.DataFrame({"high": h, "low": l, "close": c}).resample("1D").agg(
        {"high": "max", "low": "min", "close": "last"}
    )
    prev_day = daily.shift(1).reindex(df.index, method="ffill")
    feat["dist_pdh_atr"] = ((c - prev_day["high"]) / safe_atr).clip(-8.0, 8.0)
    feat["dist_pdl_atr"] = ((c - prev_day["low"]) / safe_atr).clip(-8.0, 8.0)
    feat["dist_pdc_atr"] = ((c - prev_day["close"]) / safe_atr).clip(-8.0, 8.0)

    # 5. DST-aware session liquidity clock (Europe/London, America/New_York, Asia/Tokyo).
    lon_t = df.index.tz_convert("Europe/London")
    ny_t = df.index.tz_convert("America/New_York")
    tky_t = df.index.tz_convert("Asia/Tokyo")

    lon_h = lon_t.hour.to_numpy(dtype=np.float64)
    ny_h = ny_t.hour.to_numpy(dtype=np.float64)
    dow = df.index.dayofweek.to_numpy(dtype=np.float64)

    feat["lon_hour_sin"] = np.sin(2.0 * np.pi * lon_h / 24.0)
    feat["lon_hour_cos"] = np.cos(2.0 * np.pi * lon_h / 24.0)
    feat["ny_hour_sin"] = np.sin(2.0 * np.pi * ny_h / 24.0)
    feat["ny_hour_cos"] = np.cos(2.0 * np.pi * ny_h / 24.0)
    feat["dow_sin"] = np.sin(2.0 * np.pi * dow / 5.0)
    feat["dow_cos"] = np.cos(2.0 * np.pi * dow / 5.0)
    feat["is_london"] = ((lon_t.hour >= 8) & (lon_t.hour < 16)).astype(np.float64)
    feat["is_ny"] = ((ny_t.hour >= 8) & (ny_t.hour < 17)).astype(np.float64)
    feat["is_overlap"] = ((lon_t.hour >= 13) & (lon_t.hour < 17) & (ny_t.hour >= 8)).astype(
        np.float64
    )
    feat["is_tokyo"] = ((tky_t.hour >= 9) & (tky_t.hour < 18)).astype(np.float64)
    feat["is_wed_pre_rollover"] = (
        (df.index.dayofweek == 2) & (ny_t.hour >= 14) & (ny_t.hour <= 17)
    ).astype(np.float64)

    # 6. Join cross-pair strength indices + idiosyncratic pair-vs-index strength.
    cross_aligned = cross_indices.reindex(df.index).ffill()
    for col in cross_aligned.columns:
        feat[col] = cross_aligned[col]

    # Relative strength of this pair's 24h return vs USD/JPY indices.
    if spec.base == "USD":
        feat["pair_minus_usd_24h"] = feat["ret_z_24h"] - feat["usd_strength_24h"]
    elif spec.quote == "USD":
        feat["pair_minus_usd_24h"] = feat["ret_z_24h"] + feat["usd_strength_24h"]
    else:
        feat["pair_minus_usd_24h"] = feat["ret_z_24h"]

    if spec.quote == "JPY":
        feat["pair_minus_jpy_24h"] = feat["ret_z_24h"] + feat["jpy_strength_24h"]
    else:
        feat["pair_minus_jpy_24h"] = 0.0

    # Replace infinities cleanly; callers drop initial warmup NaNs.
    feat = feat.replace([np.inf, -np.inf], np.nan)
    return feat
