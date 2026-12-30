"""Triple-barrier realistic net-R labeling (Marcos Lopez de Prado standard).

For every bar `t`, simulates BOTH a LONG entry and a SHORT entry entering at `close(t)`
with:
- Worst-case intrabar check: Stop-Loss checked BEFORE Take-Profit.
- Exact real costs: bar spread (or typical floor), 0.3 pip adverse slippage each side,
  $5/lot RT commission, and overnight swap INCLUDING **3x Wednesday swap**.
- Vertical time barrier (`horizon_bars`, default 48 H1 bars = 2 trading days).
"""

from __future__ import annotations

import numpy as np
import pandas as pd

from data_loader import InstrumentSpec


def compute_triple_barrier_labels(
    df: pd.DataFrame,
    spec: InstrumentSpec,
    q_to_usd: pd.Series,
    atr_period: int = 14,
    sl_atr_mult: float = 2.0,
    tp_r_mult: float = 2.0,
    horizon_bars: int = 48,
    min_sl_pips: float = 15.0,
    slippage_pips: float = 0.3,
    cost_stress_mult: float = 1.0,
) -> pd.DataFrame:
    """Computes realized net R-multiple and exit bar index for long & short entries."""
    n = len(df)
    close = df["close"].to_numpy(dtype=np.float64)
    high = df["high"].to_numpy(dtype=np.float64)
    open_px = df["open"].to_numpy(dtype=np.float64)
    low = df["low"].to_numpy(dtype=np.float64)
    spread_pts = df["spread_points"].to_numpy(dtype=np.float64)
    q_usd = q_to_usd.reindex(df.index).ffill().to_numpy(dtype=np.float64)
    # Anchor rollover sessions to 17:00 America/New_York (DST-aware), not 00:00 UTC.
    ny_shifted = df.index.tz_convert("America/New_York") + pd.Timedelta(hours=7)
    rollover_sessions = ny_shifted - pd.Timedelta(days=1)
    dates_ord = rollover_sessions.date
    weekdays = rollover_sessions.dayofweek.to_numpy(dtype=np.int64)

    prev_c = np.roll(close, 1)
    prev_c[0] = close[0]
    tr = np.maximum(high - low, np.maximum(np.abs(high - prev_c), np.abs(low - prev_c)))
    atr_arr = (
        pd.Series(tr)
        .rolling(atr_period, min_periods=atr_period)
        .mean()
        .to_numpy(dtype=np.float64)
    )

    slip_px = slippage_pips * spec.pip_size * cost_stress_mult
    min_sl_px = min_sl_pips * spec.pip_size
    triple_wd = {"Wednesday": 2, "Thursday": 3, "Friday": 4}.get(spec.triple_swap_weekday, 2)

    long_net_r = np.full(n, np.nan, dtype=np.float64)
    short_net_r = np.full(n, np.nan, dtype=np.float64)
    long_exit_idx = np.full(n, -1, dtype=np.int64)
    short_exit_idx = np.full(n, -1, dtype=np.int64)

    end_limit = n - horizon_bars - 1
    for i in range(atr_period + 1, max(atr_period + 1, end_limit)):
        a = atr_arr[i]
        qu = q_usd[i]
        if not np.isfinite(a) or a <= 0.0 or not np.isfinite(qu) or qu <= 0.0:
            continue

        base_spread = (
            spread_pts[i] * spec.tick_size
            if spread_pts[i] > 0.0
            else spec.typical_spread_pips * spec.pip_size
        )
        eff_spread = base_spread * cost_stress_mult
        sl_dist = max(a * sl_atr_mult, min_sl_px)
        tp_dist = sl_dist * tp_r_mult
        risk_per_lot_usd = sl_dist * spec.contract_size * qu
        if risk_per_lot_usd <= 0.0:
            continue
        comm_r = (spec.commission_per_lot_rt_usd * cost_stress_mult) / risk_per_lot_usd

        # --- LONG ---
        entry_l = close[i] + eff_spread + slip_px
        sl_l = entry_l - sl_dist
        tp_l = entry_l + tp_dist
        swap_acc_l = 0.0
        last_d = dates_ord[i]
        exit_px_l = close[i + horizon_bars] - slip_px
        exit_j_l = i + horizon_bars
        for j in range(i + 1, i + horizon_bars + 1):
            cur_d = dates_ord[j]
            if cur_d > last_d:
                mult = 3.0 if weekdays[j] == triple_wd else 1.0
                swap_acc_l += spec.swap_long_usd_per_lot * mult
                last_d = cur_d
            if low[j] <= sl_l:
                exit_px_l = min(open_px[j], sl_l) - slip_px
                exit_j_l = j
                break
            if high[j] >= tp_l:
                exit_px_l = tp_l - slip_px
                exit_j_l = j
                break
        gross_l_r = (exit_px_l - entry_l) / sl_dist
        long_net_r[i] = gross_l_r - comm_r + (swap_acc_l / risk_per_lot_usd)
        long_exit_idx[i] = exit_j_l

        # --- SHORT (SL/TP checked and filled on Ask = Bid + eff_spread) ---
        entry_s = close[i] - slip_px
        sl_s = entry_s + sl_dist
        tp_s = entry_s - tp_dist
        swap_acc_s = 0.0
        last_d = dates_ord[i]
        exit_px_s = close[i + horizon_bars] + eff_spread + slip_px
        exit_j_s = i + horizon_bars
        for j in range(i + 1, i + horizon_bars + 1):
            cur_d = dates_ord[j]
            if cur_d > last_d:
                mult = 3.0 if weekdays[j] == triple_wd else 1.0
                swap_acc_s += spec.swap_short_usd_per_lot * mult
                last_d = cur_d
            ask_high_j = high[j] + eff_spread
            ask_low_j = low[j] + eff_spread
            ask_open_j = open_px[j] + eff_spread
            if ask_high_j >= sl_s:
                exit_px_s = max(ask_open_j, sl_s) + slip_px
                exit_j_s = j
                break
            if ask_low_j <= tp_s:
                exit_px_s = tp_s + slip_px
                exit_j_s = j
                break
        gross_s_r = (entry_s - exit_px_s) / sl_dist
        short_net_r[i] = gross_s_r - comm_r + (swap_acc_s / risk_per_lot_usd)
        short_exit_idx[i] = exit_j_s

    return pd.DataFrame(
        {
            "long_net_r": long_net_r,
            "short_net_r": short_net_r,
            "long_exit_idx": long_exit_idx,
            "short_exit_idx": short_exit_idx,
        },
        index=df.index,
    )
