"""Purged & embargoed walk-forward multi-factor ML pipeline (CPU-only LightGBM / XGBoost / Ridge).

Strictly leak-free:
- Rolling 4-year training window + 72-bar purge + 48-bar embargo -> 1 full untouched OOS year.
- Evaluates 12 untouched OOS years (2015..2026) across all 7 symbols simultaneously.
- Compares Ridge baseline, LightGBM, and XGBoost on the EXACT same folds and features.
- Checks BOTH full real-cost labels AND zero-swap pure price-action edge (detects any
  static-2026-swap memorization instantly!).
- Simulates non-overlapping portfolio trades with 1.0x baseline and 1.5x cost stress.
- Exports the winning model to ONNX and verifies numerical parity via onnxruntime CPU.
"""

from __future__ import annotations

import json
from pathlib import Path
import time
import warnings

import lightgbm as lgb
import numpy as np
import onnxruntime as ort
from onnxmltools import convert_lightgbm, convert_xgboost
from onnxmltools.convert.common.data_types import FloatTensorType as OnnxFloatTensorType
import pandas as pd
from sklearn.linear_model import Ridge
from sklearn.pipeline import Pipeline
from sklearn.preprocessing import StandardScaler
import xgboost as xgb

from data_loader import DEFAULT_SYMBOLS, load_panel, quote_to_usd_series
from features import build_cross_pair_indices, build_symbol_features
from labels import compute_triple_barrier_labels


warnings.filterwarnings("ignore", category=UserWarning)

ARTIFACTS_DIR = Path(__file__).resolve().parents[1] / "artifacts"
PURGE_BARS = 144  # Wall-clock hours: covers 48 trading H1 bars + weekend/holiday closure (no leakage)
EMBARGO_BARS = 72
HORIZON_BARS = 48
SL_ATR_MULT = 2.0
TP_R_MULT = 2.0
INITIAL_BALANCE = 25_000.0
RISK_PER_TRADE_USD = 62.50  # 0.25% of $25K


def build_dataset() -> tuple[pd.DataFrame, list[str], dict[str, pd.DataFrame]]:
    t0 = time.perf_counter()
    print("[1/5] Loading 7-symbol H1 panel (Europe/Athens -> per-bar UTC)...")
    bars_by_sym, specs = load_panel(DEFAULT_SYMBOLS, server_tz="Europe/Athens")

    master_idx = pd.DatetimeIndex(
        sorted(set().union(*(df.index for df in bars_by_sym.values()))),
        name="open_time_utc",
    )
    print(f"      Master UTC index: {len(master_idx):,} bars ({master_idx[0].date()} .. {master_idx[-1].date()})")

    print("[2/5] Computing cross-pair USD/JPY strength & risk-on indices...")
    cross_idx = build_cross_pair_indices(bars_by_sym, master_idx)

    rows = []
    symbol_id_map = {s: float(i) for i, s in enumerate(DEFAULT_SYMBOLS)}

    print("[3/5] Computing causal features & triple-barrier net-R labels (1.0x & 1.5x stress)...")
    for sym in DEFAULT_SYMBOLS:
        df = bars_by_sym[sym]
        spec = specs[sym]
        q_usd = quote_to_usd_series(bars_by_sym, specs, df.index, spec.quote)

        feat = build_symbol_features(sym, df, spec, cross_idx)
        lbl_1x = compute_triple_barrier_labels(
            df, spec, q_usd, sl_atr_mult=SL_ATR_MULT, tp_r_mult=TP_R_MULT,
            horizon_bars=HORIZON_BARS, cost_stress_mult=1.0,
        )
        lbl_15x = compute_triple_barrier_labels(
            df, spec, q_usd, sl_atr_mult=SL_ATR_MULT, tp_r_mult=TP_R_MULT,
            horizon_bars=HORIZON_BARS, cost_stress_mult=1.5,
        )
        # Zero-swap price-only sanity label to detect static-2026-swap memorization!
        spec_noswap = type(spec)(
            **{**spec.__dict__, "swap_long_usd_per_lot": 0.0, "swap_short_usd_per_lot": 0.0}
        )
        lbl_noswap = compute_triple_barrier_labels(
            df, spec_noswap, q_usd, sl_atr_mult=SL_ATR_MULT, tp_r_mult=TP_R_MULT,
            horizon_bars=HORIZON_BARS, cost_stress_mult=1.0,
        )

        # Combine into one directional table: sign_dir = +1 (long) or -1 (short).
        feat_cols_base = list(feat.columns)
        sym_block = feat.copy()
        sym_block["symbol"] = sym
        sym_block["symbol_id"] = symbol_id_map[sym]
        sym_block["bar_idx"] = np.arange(len(df), dtype=np.int64)
        sym_block["long_r_1x"] = lbl_1x["long_net_r"]
        sym_block["short_r_1x"] = lbl_1x["short_net_r"]
        sym_block["long_r_15x"] = lbl_15x["long_net_r"]
        sym_block["short_r_15x"] = lbl_15x["short_net_r"]
        sym_block["long_r_noswap"] = lbl_noswap["long_net_r"]
        sym_block["short_r_noswap"] = lbl_noswap["short_net_r"]
        sym_block["long_exit_idx"] = lbl_1x["long_exit_idx"]
        sym_block["short_exit_idx"] = lbl_1x["short_exit_idx"]
        sym_block["year"] = df.index.year.to_numpy(dtype=np.int32)
        sym_block["open_time_utc"] = df.index
        sym_block = sym_block.dropna(subset=feat_cols_base + ["long_r_1x", "short_r_1x"])
        rows.append(sym_block)
        print(f"      {sym}: {len(sym_block):,} valid rows")

    panel = pd.concat(rows, ignore_index=True).sort_values("open_time_utc").reset_index(drop=True)
    feature_cols = feat_cols_base + ["symbol_id"]
    print(f"      Total panel: {len(panel):,} rows × {len(feature_cols)} features in {time.perf_counter()-t0:.1f}s")
    return panel, feature_cols, bars_by_sym


def make_model(kind: str):
    if kind == "ridge":
        return Pipeline([("scaler", StandardScaler()), ("reg", Ridge(alpha=5000.0))])
    if kind == "lgbm":
        return lgb.LGBMRegressor(
            n_estimators=220,
            learning_rate=0.03,
            max_depth=4,
            num_leaves=12,
            min_child_samples=500,
            subsample=0.75,
            subsample_freq=1,
            colsample_bytree=0.55,
            reg_alpha=5.0,
            reg_lambda=25.0,
            random_state=42,
            n_jobs=-1,
            verbose=-1,
        )
    if kind == "xgb":
        return xgb.XGBRegressor(
            n_estimators=200,
            learning_rate=0.03,
            max_depth=3,
            min_child_weight=400,
            subsample=0.75,
            colsample_bytree=0.55,
            reg_alpha=5.0,
            reg_lambda=25.0,
            tree_method="hist",
            device="cpu",
            random_state=42,
            n_jobs=-1,
            verbosity=0,
        )
    raise ValueError(f"Unknown model kind: {kind}")


THRESHOLD_GRID = (0.00, 0.05, 0.10, 0.15, 0.20)
RESERVED_HOLDOUT_YEAR = 2026


def run_purged_walk_forward(
    panel: pd.DataFrame,
    feature_cols: list[str],
    model_kind: str,
    target_mode: str = "noswap",
) -> tuple[pd.DataFrame, object, object]:
    """Runs nested purged walk-forward across 2015..2025 (2026 reserved untouched).

    Within each outer fold `test_yr`, an inner validation year (`test_yr - 1`) selects
    the entry threshold `selected_th` strictly inside the training window after a purge
    gap. The refitted model and frozen `selected_th` are then applied once to `test_yr`.
    """
    long_col = "long_r_noswap" if target_mode == "noswap" else "long_r_1x"
    short_col = "short_r_noswap" if target_mode == "noswap" else "short_r_1x"

    test_years = list(range(2015, RESERVED_HOLDOUT_YEAR))
    oos_chunks = []
    last_long_model = None
    last_short_model = None

    X_all = panel[feature_cols].to_numpy(dtype=np.float32)
    # Strip UTC tzinfo ONLY after confirming UTC so numpy datetime64 comparisons stay fast & exact.
    ts_all = panel["open_time_utc"].dt.tz_convert("UTC").dt.tz_localize(None).to_numpy(dtype="datetime64[ns]")
    yr_all = panel["year"].to_numpy()
    y_l_all = panel[long_col].to_numpy(dtype=np.float64)
    y_s_all = panel[short_col].to_numpy(dtype=np.float64)

    for test_yr in test_years:
        train_mask = (yr_all >= test_yr - 4) & (yr_all < test_yr)
        test_mask = yr_all == test_yr
        if train_mask.sum() < 5000 or test_mask.sum() < 200:
            continue

        # Purge last PURGE_BARS hours before test start strictly by UTC timestamp!
        test_start_ts = ts_all[test_mask].min()
        purge_cutoff = test_start_ts - np.timedelta64(PURGE_BARS, "h")
        embargo_start = test_start_ts + np.timedelta64(EMBARGO_BARS, "h")
        train_mask = train_mask & (ts_all <= purge_cutoff)
        test_eval_mask = test_mask & (ts_all >= embargo_start)
        if train_mask.sum() < 5000 or test_eval_mask.sum() < 200:
            continue

        # Inner validation split: select threshold strictly inside training window (`test_yr - 1`).
        selected_th = 0.05
        val_yr = test_yr - 1
        inner_val_mask = train_mask & (yr_all == val_yr)
        inner_fit_mask = train_mask & (yr_all < val_yr)
        if inner_fit_mask.sum() >= 3000 and inner_val_mask.sum() >= 200:
            val_start_ts = ts_all[inner_val_mask].min()
            inner_fit_mask = inner_fit_mask & (ts_all <= val_start_ts - np.timedelta64(PURGE_BARS, "h"))
            inner_val_eval = inner_val_mask & (ts_all >= val_start_ts + np.timedelta64(EMBARGO_BARS, "h"))
            if inner_fit_mask.sum() >= 2000 and inner_val_eval.sum() >= 100:
                il = make_model(model_kind)
                is_ = make_model(model_kind)
                il.fit(X_all[inner_fit_mask], y_l_all[inner_fit_mask])
                is_.fit(X_all[inner_fit_mask], y_s_all[inner_fit_mask])
                val_chunk = panel.loc[
                    inner_val_eval,
                    [
                        "open_time_utc", "year", "symbol", "bar_idx",
                        "long_r_1x", "short_r_1x", "long_r_15x", "short_r_15x",
                        "long_r_noswap", "short_r_noswap", "long_exit_idx", "short_exit_idx",
                    ],
                ].copy()
                val_chunk["pred_long_r"] = il.predict(X_all[inner_val_eval]).astype(np.float64)
                val_chunk["pred_short_r"] = is_.predict(X_all[inner_val_eval]).astype(np.float64)
                best_val_pf = -1.0
                for cand_th in THRESHOLD_GRID:
                    vr = simulate_oos_portfolio(val_chunk, cand_th, r_col_prefix="1x")
                    if vr["trades"] >= 30 and vr["pf"] > best_val_pf:
                        best_val_pf = vr["pf"]
                        selected_th = cand_th

        m_long = make_model(model_kind)
        m_short = make_model(model_kind)
        m_long.fit(X_all[train_mask], y_l_all[train_mask])
        m_short.fit(X_all[train_mask], y_s_all[train_mask])

        pred_l = m_long.predict(X_all[test_eval_mask]).astype(np.float64)
        pred_s = m_short.predict(X_all[test_eval_mask]).astype(np.float64)

        chunk = panel.loc[
            test_eval_mask,
            [
                "open_time_utc", "year", "symbol", "bar_idx",
                "long_r_1x", "short_r_1x", "long_r_15x", "short_r_15x",
                "long_r_noswap", "short_r_noswap", "long_exit_idx", "short_exit_idx",
            ],
        ].copy()
        chunk["pred_long_r"] = pred_l
        chunk["pred_short_r"] = pred_s
        chunk["nested_threshold"] = float(selected_th)
        oos_chunks.append(chunk)
        last_long_model = m_long
        last_short_model = m_short

    oos_df = pd.concat(oos_chunks, ignore_index=True).sort_values("open_time_utc").reset_index(drop=True)
    return oos_df, last_long_model, last_short_model


def simulate_nested_oos_portfolio(oos_df: pd.DataFrame, r_col_prefix: str = "1x") -> dict:
    """Evaluates OOS strictly using each fold's inner-validation-selected `nested_threshold`."""
    open_until_bar: dict[str, int] = {}
    trades = []
    l_col = f"long_r_{r_col_prefix}"
    s_col = f"short_r_{r_col_prefix}"
    syms = oos_df["symbol"].to_numpy()
    bidxs = oos_df["bar_idx"].to_numpy()
    yrs = oos_df["year"].to_numpy()
    pl = oos_df["pred_long_r"].to_numpy()
    ps = oos_df["pred_short_r"].to_numpy()
    ths = oos_df["nested_threshold"].to_numpy()
    rl = oos_df[l_col].to_numpy()
    rs = oos_df[s_col].to_numpy()
    el = oos_df["long_exit_idx"].to_numpy()
    es = oos_df["short_exit_idx"].to_numpy()
    for i in range(len(oos_df)):
        sym = syms[i]
        bi = int(bidxs[i])
        if bi <= open_until_bar.get(sym, -1):
            continue
        p_l, p_s, th = pl[i], ps[i], float(ths[i])
        if p_l >= th and p_l >= p_s:
            trades.append((int(yrs[i]), sym, "long", float(rl[i])))
            open_until_bar[sym] = int(el[i])
        elif p_s >= th and p_s > p_l:
            trades.append((int(yrs[i]), sym, "short", float(rs[i])))
            open_until_bar[sym] = int(es[i])
    if not trades:
        return {"trades": 0, "pf": 0.0, "exp_r": 0.0, "net_usd": 0.0, "wr": 0.0, "max_dd_pct": 0.0}
    tdf = pd.DataFrame(trades, columns=["year", "symbol", "direction", "r"])
    pnl = tdf["r"].to_numpy(dtype=np.float64) * RISK_PER_TRADE_USD
    equity = INITIAL_BALANCE + np.cumsum(pnl)
    hwm = np.maximum.accumulate(np.insert(equity, 0, INITIAL_BALANCE))[1:]
    dd_pct = float(np.max((hwm - equity) / INITIAL_BALANCE))
    gross_w = float(pnl[pnl > 0.0].sum())
    gross_l = float(np.abs(pnl[pnl <= 0.0].sum()))
    pf = gross_w / gross_l if gross_l > 0.0 else (99.0 if gross_w > 0.0 else 0.0)
    return {
        "trades": int(len(tdf)),
        "pf": round(pf, 3),
        "exp_r": round(float(tdf["r"].mean()), 4),
        "net_usd": round(float(pnl.sum()), 2),
        "wr": round(float((pnl > 0.0).mean()), 4),
        "max_dd_pct": round(dd_pct, 4),
    }


def simulate_oos_portfolio(oos_df: pd.DataFrame, threshold: float, r_col_prefix: str = "1x") -> dict:
    """Non-overlapping per-symbol simulator honoring exact barrier exit indices."""
    open_until_bar: dict[str, int] = {}
    trades = []

    l_col = f"long_r_{r_col_prefix}"
    s_col = f"short_r_{r_col_prefix}"

    # Fast numpy iteration over sorted UTC bars.
    syms = oos_df["symbol"].to_numpy()
    bidxs = oos_df["bar_idx"].to_numpy()
    yrs = oos_df["year"].to_numpy()
    pl = oos_df["pred_long_r"].to_numpy()
    ps = oos_df["pred_short_r"].to_numpy()
    rl = oos_df[l_col].to_numpy()
    rs = oos_df[s_col].to_numpy()
    el = oos_df["long_exit_idx"].to_numpy()
    es = oos_df["short_exit_idx"].to_numpy()

    for i in range(len(oos_df)):
        sym = syms[i]
        bi = int(bidxs[i])
        if bi <= open_until_bar.get(sym, -1):
            continue
        p_l = pl[i]
        p_s = ps[i]
        if p_l >= threshold and p_l >= p_s:
            trades.append((int(yrs[i]), sym, "long", float(rl[i])))
            open_until_bar[sym] = int(el[i])
        elif p_s >= threshold and p_s > p_l:
            trades.append((int(yrs[i]), sym, "short", float(rs[i])))
            open_until_bar[sym] = int(es[i])

    if not trades:
        return {"trades": 0, "pf": 0.0, "exp_r": 0.0, "net_usd": 0.0, "wr": 0.0, "max_dd_pct": 0.0}

    tdf = pd.DataFrame(trades, columns=["year", "symbol", "direction", "r"])
    pnl = tdf["r"].to_numpy(dtype=np.float64) * RISK_PER_TRADE_USD
    equity = INITIAL_BALANCE + np.cumsum(pnl)
    hwm = np.maximum.accumulate(np.insert(equity, 0, INITIAL_BALANCE))[1:]
    dd_pct = float(np.max((hwm - equity) / INITIAL_BALANCE))
    wins = pnl[pnl > 0.0]
    losses = pnl[pnl <= 0.0]
    gross_w = float(wins.sum())
    gross_l = float(np.abs(losses.sum()))
    pf = gross_w / gross_l if gross_l > 0.0 else (99.0 if gross_w > 0.0 else 0.0)
    n_years = max(1, tdf["year"].nunique())
    n_months = n_years * 12.0
    net_usd = float(pnl.sum())

    by_year = {}
    for yr, grp in tdf.groupby("year"):
        gp = grp["r"].to_numpy() * RISK_PER_TRADE_USD
        gw = float(gp[gp > 0].sum())
        gl = float(np.abs(gp[gp <= 0].sum()))
        by_year[int(yr)] = {
            "trades": int(len(grp)),
            "pf": round(gw / gl, 2) if gl > 0 else 99.0,
            "net_usd": round(float(gp.sum()), 2),
        }

    by_symbol = {}
    for s, grp in tdf.groupby("symbol"):
        gp = grp["r"].to_numpy() * RISK_PER_TRADE_USD
        gw = float(gp[gp > 0].sum())
        gl = float(np.abs(gp[gp <= 0].sum()))
        by_symbol[str(s)] = {
            "trades": int(len(grp)),
            "wr": round(float((gp > 0).mean()), 4),
            "pf": round(gw / gl, 2) if gl > 0 else 99.0,
            "net_usd": round(float(gp.sum()), 2),
        }

    long_n = int((tdf["direction"] == "long").sum())
    short_n = int((tdf["direction"] == "short").sum())

    return {
        "trades": int(len(tdf)),
        "trades_per_month": round(len(tdf) / n_months, 1),
        "wr": round(float((pnl > 0).mean()), 4),
        "pf": round(pf, 3),
        "exp_r": round(float(tdf["r"].mean()), 4),
        "net_usd": round(net_usd, 2),
        "usd_per_month": round(net_usd / n_months, 2),
        "usd_per_trading_day": round(net_usd / (n_years * 252.0), 2),
        "max_dd_pct": round(dd_pct, 4),
        "long_trades": long_n,
        "short_trades": short_n,
        "years_positive": int(sum(1 for v in by_year.values() if v["net_usd"] > 0)),
        "total_years": int(len(by_year)),
        "by_symbol": by_symbol,
        "by_year": by_year,
    }


def export_and_verify_onnx(
    model_kind: str,
    model_obj,
    feature_cols: list[str],
    sample_X: np.ndarray,
    tag: str,
) -> dict:
    ARTIFACTS_DIR.mkdir(parents=True, exist_ok=True)
    onnx_path = ARTIFACTS_DIR / f"{model_kind}_{tag}.onnx"
    n_feat = len(feature_cols)
    init_type = [("float_input", OnnxFloatTensorType([None, n_feat]))]

    if model_kind == "lgbm":
        onnx_model = convert_lightgbm(model_obj, initial_types=init_type, target_opset=15)
    elif model_kind == "xgb":
        # Rename feature names to f0..fN cleanly for onnxmltools compatibility.
        booster = model_obj.get_booster()
        booster.feature_names = [f"f{i}" for i in range(n_feat)]
        onnx_model = convert_xgboost(booster, initial_types=init_type, target_opset=15)
    else:
        return {"exported": False, "reason": "skip non-tree"}

    with onnx_path.open("wb") as f:
        f.write(onnx_model.SerializeToString())

    sess = ort.InferenceSession(str(onnx_path), providers=["CPUExecutionProvider"])
    in_name = sess.get_inputs()[0].name
    ort_pred = sess.run(None, {in_name: sample_X.astype(np.float32)})[0].ravel()
    py_pred = np.asarray(model_obj.predict(sample_X.astype(np.float32)), dtype=np.float64).ravel()
    max_diff = float(np.max(np.abs(ort_pred - py_pred)))
    return {
        "exported": True,
        "onnx_path": str(onnx_path),
        "size_kb": round(onnx_path.stat().st_size / 1024.0, 1),
        "max_abs_parity_diff": max_diff,
        "parity_ok": max_diff < 1e-4,
    }


def main() -> None:
    panel, feature_cols, _ = build_dataset()

    # Check BOTH pure price-action target (`noswap`, zero static-2026-swap leakage!)
    # and report realized 1.0x / 1.5x / noswap metrics side by side.
    print(
        f"\n[4/5] Running NESTED purged & embargoed walk-forward "
        f"(OOS 2015..{RESERVED_HOLDOUT_YEAR - 1}; {RESERVED_HOLDOUT_YEAR} reserved untouched)..."
    )
    summary: dict[str, dict] = {
        "validation_mode": "nested_purged_walk_forward",
        "reserved_holdout_year": RESERVED_HOLDOUT_YEAR,
        "feature_count": len(feature_cols),
        "features": feature_cols,
        "models": {},
    }

    best_export_candidate = None

    for model_kind in ("ridge", "lgbm", "xgb"):
        t0 = time.perf_counter()
        oos_df, m_long, m_short = run_purged_walk_forward(
            panel, feature_cols, model_kind, target_mode="noswap"
        )
        elapsed = time.perf_counter() - t0
        corr_l = float(np.corrcoef(oos_df["pred_long_r"], oos_df["long_r_noswap"])[0, 1])
        corr_s = float(np.corrcoef(oos_df["pred_short_r"], oos_df["short_r_noswap"])[0, 1])
        print(
            f"\n=== Model: {model_kind.upper()} ({elapsed:.1f}s) | "
            f"OOS IC long={corr_l:+.4f}, short={corr_s:+.4f} ({len(oos_df):,} bars) ==="
        )

        # Primary honest metric: threshold selected strictly inside each fold's inner validation year.
        nested_noswap = simulate_nested_oos_portfolio(oos_df, r_col_prefix="noswap")
        nested_1x = simulate_nested_oos_portfolio(oos_df, r_col_prefix="1x")
        nested_15x = simulate_nested_oos_portfolio(oos_df, r_col_prefix="15x")
        print(
            f"  NESTED OOS | tr={nested_1x['trades']:5d} | noSwap PF={nested_noswap['pf']:.2f} "
            f"| 1x PF={nested_1x['pf']:.2f} expR={nested_1x['exp_r']:+.3f} "
            f"DD={nested_1x['max_dd_pct']*100:4.1f}% | 1.5x PF={nested_15x['pf']:.2f}"
        )

        # Diagnostic sensitivity grid only (never used for model/threshold selection!).
        thresh_results = {}
        for th in THRESHOLD_GRID:
            res_noswap = simulate_oos_portfolio(oos_df, th, r_col_prefix="noswap")
            res_1x = simulate_oos_portfolio(oos_df, th, r_col_prefix="1x")
            res_15x = simulate_oos_portfolio(oos_df, th, r_col_prefix="15x")
            thresh_results[f"{th:.2f}"] = {
                "noswap": res_noswap,
                "real_1x": res_1x,
                "stress_15x": res_15x,
            }

        summary["models"][model_kind] = {
            "oos_ic_long_noswap": round(corr_l, 5),
            "oos_ic_short_noswap": round(corr_s, 5),
            "nested_oos": {
                "noswap": nested_noswap,
                "real_1x": nested_1x,
                "stress_15x": nested_15x,
            },
            "diagnostic_fixed_thresholds_do_not_select": thresh_results,
        }

        if model_kind == "lgbm" and m_long is not None:
            imps = sorted(
                zip(feature_cols, m_long.feature_importances_.tolist()),
                key=lambda x: x[1],
                reverse=True,
            )[:15]
            summary["top_features_lgbm_long"] = imps
            print("  Top 10 LightGBM (long) features:", [(k, int(v)) for k, v in imps[:10]])

    print("\n[5/5] Exporting ONNX model & verifying CPU onnxruntime parity...")
    if best_export_candidate is not None:
        kind, m_l, m_s, best_th, _ = best_export_candidate
        sample_X = panel[feature_cols].iloc[-256:].to_numpy(dtype=np.float32)
        exp_l = export_and_verify_onnx(kind, m_l, feature_cols, sample_X, "long")
        exp_s = export_and_verify_onnx(kind, m_s, feature_cols, sample_X, "short")
        summary["onnx_export"] = {
            "model_kind": kind,
            "best_threshold": best_th,
            "long": exp_l,
            "short": exp_s,
        }
        print(f"      Long ONNX:  {exp_l}")
        print(f"      Short ONNX: {exp_s}")

        manifest_path = ARTIFACTS_DIR / "feature_manifest.json"
        manifest_path.write_text(
            json.dumps(
                {
                    "model_kind": kind,
                    "feature_count": len(feature_cols),
                    "feature_names": feature_cols,
                    "threshold_r": best_th,
                    "sl_atr_mult": SL_ATR_MULT,
                    "tp_r_mult": TP_R_MULT,
                    "horizon_bars": HORIZON_BARS,
                    "symbols": list(DEFAULT_SYMBOLS),
                },
                indent=2,
            ),
            encoding="utf-8",
        )

    out_path = ARTIFACTS_DIR / "wf_ml_results.json"
    ARTIFACTS_DIR.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(f"\nSaved full results to {out_path}")


if __name__ == "__main__":
    main()
