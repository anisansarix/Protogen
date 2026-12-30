"""Phase 4 Experiment #2: Horizon-Matched Macro Cross-Pair ML & Donchian Meta-Labeling.

Tests TWO institutional hypotheses discovered directly from Experiment #1's feature importances:
1. Horizon-Matched Macro ML (5-day / 120h barrier matching 72h-336h cross-pair features).
2. Lopez de Prado Meta-Labeling: filter ONLY structural breakout events (55h / 120h Donchian
   breaks) using cross-pair USD/JPY strength, risk-on divergence, volatility percentile,
   efficiency ratio, and spread/ATR — strictly purged & embargoed across 2015..2026!
"""

from __future__ import annotations

import json
from pathlib import Path
import time
import warnings

import lightgbm as lgb
import numpy as np
import onnxruntime as ort
from onnxmltools import convert_lightgbm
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
HORIZON_BARS = 120  # 5 trading days matching 72h-336h cross-pair features!
PURGE_BARS = 240    # Wall-clock hours (10 days): covers 120 trading H1 bars + 2 weekends/holidays
EMBARGO_BARS = 72
SL_ATR_MULT = 2.5
TP_R_MULT = 2.4
RISK_USD = 62.50
INIT_BAL = 25_000.0


def build_macro_panel() -> tuple[pd.DataFrame, list[str]]:
    t0 = time.perf_counter()
    bars_by_sym, specs = load_panel(DEFAULT_SYMBOLS, server_tz="Europe/Athens")
    master_idx = pd.DatetimeIndex(
        sorted(set().union(*(df.index for df in bars_by_sym.values()))),
        name="open_time_utc",
    )
    cross_idx = build_cross_pair_indices(bars_by_sym, master_idx)

    # Extra macro 14-day cross-pair indices matching 120h horizon.
    for s_name, cols in [
        ("usd_macro", ["usd_strength_72h", "usd_strength_24h"]),
        ("jpy_macro", ["jpy_strength_72h", "jpy_strength_24h"]),
    ]:
        cross_idx[s_name] = cross_idx[cols].mean(axis=1)

    sym_map = {s: float(i) for i, s in enumerate(DEFAULT_SYMBOLS)}
    rows = []
    feat_base: list[str] = []

    for sym in DEFAULT_SYMBOLS:
        df = bars_by_sym[sym]
        spec = specs[sym]
        q_usd = quote_to_usd_series(bars_by_sym, specs, df.index, spec.quote)
        feat = build_symbol_features(sym, df, spec, cross_idx)
        feat_base = list(feat.columns)

        lbl_1x = compute_triple_barrier_labels(
            df, spec, q_usd, sl_atr_mult=SL_ATR_MULT, tp_r_mult=TP_R_MULT,
            horizon_bars=HORIZON_BARS, cost_stress_mult=1.0,
        )
        lbl_15x = compute_triple_barrier_labels(
            df, spec, q_usd, sl_atr_mult=SL_ATR_MULT, tp_r_mult=TP_R_MULT,
            horizon_bars=HORIZON_BARS, cost_stress_mult=1.5,
        )
        spec_ns = type(spec)(**{**spec.__dict__, "swap_long_usd_per_lot": 0.0, "swap_short_usd_per_lot": 0.0})
        lbl_ns = compute_triple_barrier_labels(
            df, spec_ns, q_usd, sl_atr_mult=SL_ATR_MULT, tp_r_mult=TP_R_MULT,
            horizon_bars=HORIZON_BARS, cost_stress_mult=1.0,
        )

        blk = feat.copy()
        blk["symbol"] = sym
        blk["symbol_id"] = sym_map[sym]
        blk["bar_idx"] = np.arange(len(df), dtype=np.int64)
        blk["open_time_utc"] = df.index
        blk["year"] = df.index.year.to_numpy(dtype=np.int32)
        blk["long_r_1x"] = lbl_1x["long_net_r"]
        blk["short_r_1x"] = lbl_1x["short_net_r"]
        blk["long_r_15x"] = lbl_15x["long_net_r"]
        blk["short_r_15x"] = lbl_15x["short_net_r"]
        blk["long_r_noswap"] = lbl_ns["long_net_r"]
        blk["short_r_noswap"] = lbl_ns["short_net_r"]
        blk["long_exit_idx"] = lbl_1x["long_exit_idx"]
        blk["short_exit_idx"] = lbl_1x["short_exit_idx"]
        blk = blk.dropna(subset=feat_base + ["long_r_1x", "short_r_1x"])
        rows.append(blk)

    panel = pd.concat(rows, ignore_index=True).sort_values("open_time_utc").reset_index(drop=True)
    feat_cols = feat_base + ["symbol_id"]
    print(f"Panel built: {len(panel):,} rows x {len(feat_cols)} features in {time.perf_counter()-t0:.1f}s")
    return panel, feat_cols


def make_model(kind: str):
    if kind == "ridge":
        return Pipeline([("scaler", StandardScaler()), ("reg", Ridge(alpha=10000.0))])
    if kind == "lgbm":
        return lgb.LGBMRegressor(
            n_estimators=180, learning_rate=0.03, max_depth=3, num_leaves=8,
            min_child_samples=300, subsample=0.75, subsample_freq=1,
            colsample_bytree=0.55, reg_alpha=5.0, reg_lambda=30.0,
            random_state=42, n_jobs=-1, verbose=-1,
        )
    return xgb.XGBRegressor(
        n_estimators=180, learning_rate=0.03, max_depth=3, min_child_weight=250,
        subsample=0.75, colsample_bytree=0.55, reg_alpha=5.0, reg_lambda=30.0,
        tree_method="hist", device="cpu", random_state=42, n_jobs=-1, verbosity=0,
    )


def eval_trades(df: pd.DataFrame, mask: np.ndarray, side: str, r_prefix: str = "1x") -> dict:
    sub = df.loc[mask].sort_values("open_time_utc")
    open_until: dict[str, int] = {}
    rs = []
    yrs = []
    syms = []
    for row in sub.itertuples(index=False):
        bi = int(row.bar_idx)
        sym = row.symbol
        if bi <= open_until.get(sym, -1):
            continue
        r_val = getattr(row, f"{side}_r_{r_prefix}")
        ex_idx = int(getattr(row, f"{side}_exit_idx"))
        rs.append(float(r_val))
        yrs.append(int(row.year))
        syms.append(sym)
        open_until[sym] = ex_idx
    if not rs:
        return {"trades": 0, "pf": 0.0, "exp_r": 0.0, "net_usd": 0.0, "dd_pct": 0.0, "yrs_pos": 0, "tot_yrs": 0}
    arr = np.asarray(rs, dtype=np.float64) * RISK_USD
    eq = INIT_BAL + np.cumsum(arr)
    hwm = np.maximum.accumulate(np.insert(eq, 0, INIT_BAL))[1:]
    dd = float(np.max((hwm - eq) / INIT_BAL))
    gw = float(arr[arr > 0].sum())
    gl = float(np.abs(arr[arr <= 0].sum()))
    pf = gw / gl if gl > 0 else 99.0
    yr_s = pd.Series(arr).groupby(yrs).sum()
    return {
        "trades": len(rs),
        "wr": round(float((arr > 0).mean()), 4),
        "pf": round(pf, 3),
        "exp_r": round(float(np.mean(rs)), 4),
        "net_usd": round(float(arr.sum()), 2),
        "usd_mo": round(float(arr.sum()) / (12.0 * max(1, yr_s.size)), 2),
        "dd_pct": round(dd, 4),
        "yrs_pos": int((yr_s > 0).sum()),
        "tot_yrs": int(yr_s.size),
    }


def run_meta_labeling(panel: pd.DataFrame, feat_cols: list[str], sym_filter: tuple[str, ...] | None = None, label: str = "ALL7") -> dict:
    """Meta-labels Donchian-120 breakout events (both long & short) across 2015..2026."""
    df = panel if sym_filter is None else panel[panel["symbol"].isin(sym_filter)].reset_index(drop=True)
    ts_all = df["open_time_utc"].dt.tz_convert("UTC").dt.tz_localize(None).to_numpy(dtype="datetime64[ns]")
    yr_all = df["year"].to_numpy()
    X_all = df[feat_cols].to_numpy(dtype=np.float32)

    long_ev = (df["donchian_break_up_120"] > 0.5).to_numpy() & (df["ema200_dist_atr"] > 0).to_numpy()
    short_ev = (df["donchian_break_dn_120"] > 0.5).to_numpy() & (df["ema200_dist_atr"] < 0).to_numpy()

    RESERVED_HOLDOUT_YEAR = 2026
    CAND_THRESHOLDS = (0.00, 0.08, 0.15)
    print(f"\n=== EXP 2B: META-LABELING DONCHIAN-120 BREAKOUTS [{label}] (OOS 2015..{RESERVED_HOLDOUT_YEAR - 1}; {RESERVED_HOLDOUT_YEAR} reserved) ===")
    # Baseline unfiltered breakout events in 2015..2025 (2026 reserved untouched).
    oos_yr_mask = (yr_all >= 2015) & (yr_all < RESERVED_HOLDOUT_YEAR)
    bl_l = eval_trades(df, oos_yr_mask & long_ev, "long", "1x")
    bl_s = eval_trades(df, oos_yr_mask & short_ev, "short", "1x")
    bl_ns_l = eval_trades(df, oos_yr_mask & long_ev, "long", "noswap")
    bl_ns_s = eval_trades(df, oos_yr_mask & short_ev, "short", "noswap")
    print(f"  UNFILTERED Long : tr={bl_l['trades']:4d} PF={bl_l['pf']:.2f} (noSwap={bl_ns_l['pf']:.2f}) expR={bl_l['exp_r']:+.3f} ${bl_l['net_usd']:+.0f} DD={bl_l['dd_pct']*100:.1f}%")
    print(f"  UNFILTERED Short: tr={bl_s['trades']:4d} PF={bl_s['pf']:.2f} (noSwap={bl_ns_s['pf']:.2f}) expR={bl_s['exp_r']:+.3f} ${bl_s['net_usd']:+.0f} DD={bl_s['dd_pct']*100:.1f}%")

    out: dict = {"validation_mode": "nested_purged_walk_forward", "reserved_holdout_year": RESERVED_HOLDOUT_YEAR, "unfiltered": {"long": bl_l, "short": bl_s}}
    for kind in ("ridge", "lgbm", "xgb"):
        # Predict on ALL bars trained on rolling 5y pure-price `noswap` labels, selecting
        # entry thresholds strictly inside each fold's inner validation year (`test_yr - 1`).
        pred_l = np.full(len(df), np.nan)
        pred_s = np.full(len(df), np.nan)
        nested_th_l = np.full(len(df), np.inf)
        nested_th_s = np.full(len(df), np.inf)
        y_l = df["long_r_noswap"].to_numpy(dtype=np.float64)
        y_s = df["short_r_noswap"].to_numpy(dtype=np.float64)
        last_ml = None

        for test_yr in range(2015, RESERVED_HOLDOUT_YEAR):
            tr_m = (yr_all >= test_yr - 5) & (yr_all < test_yr)
            te_m = yr_all == test_yr
            if tr_m.sum() < 5000 or te_m.sum() < 200:
                continue
            te_start = ts_all[te_m].min()
            tr_m = tr_m & (ts_all <= te_start - np.timedelta64(PURGE_BARS, "h"))
            te_eval = te_m & (ts_all >= te_start + np.timedelta64(EMBARGO_BARS, "h"))

            # Inner validation split inside training window to pick thresholds without OOS peeking.
            sel_th_l, sel_th_s = 0.08, 0.08
            val_yr = test_yr - 1
            val_m = tr_m & (yr_all == val_yr)
            fit_in = tr_m & (yr_all < val_yr)
            if fit_in.sum() >= 3000 and val_m.sum() >= 200:
                val_start = ts_all[val_m].min()
                fit_in = fit_in & (ts_all <= val_start - np.timedelta64(PURGE_BARS, "h")) & (df["er_24"].to_numpy() >= 0.15)
                val_ev = val_m & (ts_all >= val_start + np.timedelta64(EMBARGO_BARS, "h"))
                if fit_in.sum() >= 1000 and val_ev.sum() >= 100:
                    iml, ims = make_model(kind), make_model(kind)
                    iml.fit(X_all[fit_in], y_l[fit_in])
                    ims.fit(X_all[fit_in], y_s[fit_in])
                    vp_l = np.full(len(df), np.nan)
                    vp_s = np.full(len(df), np.nan)
                    vp_l[val_ev] = iml.predict(X_all[val_ev])
                    vp_s[val_ev] = ims.predict(X_all[val_ev])
                    best_pl, best_ps = -1.0, -1.0
                    for cand in CAND_THRESHOLDS:
                        vl = eval_trades(df, val_ev & long_ev & (vp_l >= cand), "long", "1x")
                        vs = eval_trades(df, val_ev & short_ev & (vp_s >= cand), "short", "1x")
                        if vl["trades"] >= 15 and vl["pf"] > best_pl:
                            best_pl, sel_th_l = vl["pf"], cand
                        if vs["trades"] >= 15 and vs["pf"] > best_ps:
                            best_ps, sel_th_s = vs["pf"], cand

            # Train specifically on breakout-regime rows (|er_24| >= 0.15) to reduce noise!
            tr_fit = tr_m & (df["er_24"].to_numpy() >= 0.15)
            ml = make_model(kind)
            ms = make_model(kind)
            ml.fit(X_all[tr_fit], y_l[tr_fit])
            ms.fit(X_all[tr_fit], y_s[tr_fit])
            pred_l[te_eval] = ml.predict(X_all[te_eval])
            pred_s[te_eval] = ms.predict(X_all[te_eval])
            nested_th_l[te_eval] = sel_th_l
            nested_th_s[te_eval] = sel_th_s
            last_ml = ml

        # Primary honest nested OOS result (threshold frozen before seeing each test year).
        keep_l_n = oos_yr_mask & long_ev & (pred_l >= nested_th_l)
        keep_s_n = oos_yr_mask & short_ev & (pred_s >= nested_th_s)
        out[f"{kind}_nested_oos"] = {
            "long_1x": eval_trades(df, keep_l_n, "long", "1x"),
            "long_15x": eval_trades(df, keep_l_n, "long", "15x"),
            "long_noswap": eval_trades(df, keep_l_n, "long", "noswap"),
            "short_1x": eval_trades(df, keep_s_n, "short", "1x"),
            "short_15x": eval_trades(df, keep_s_n, "short", "15x"),
            "short_noswap": eval_trades(df, keep_s_n, "short", "noswap"),
        }
        print(
            f"  {kind.upper():5s} NESTED | L: tr={out[f'{kind}_nested_oos']['long_1x']['trades']:4d} PF={out[f'{kind}_nested_oos']['long_1x']['pf']:.2f} "
            f"| S: tr={out[f'{kind}_nested_oos']['short_1x']['trades']:4d} PF={out[f'{kind}_nested_oos']['short_1x']['pf']:.2f}"
        )

        # Diagnostic fixed-threshold grid (do not select thresholds from this table).
        for th in CAND_THRESHOLDS:
            keep_l = oos_yr_mask & long_ev & (pred_l >= th)
            keep_s = oos_yr_mask & short_ev & (pred_s >= th)
            res_l = eval_trades(df, keep_l, "long", "1x")
            res_l_15 = eval_trades(df, keep_l, "long", "15x")
            res_l_ns = eval_trades(df, keep_l, "long", "noswap")
            res_s = eval_trades(df, keep_s, "short", "1x")
            res_s_15 = eval_trades(df, keep_s, "short", "15x")
            res_s_ns = eval_trades(df, keep_s, "short", "noswap")
            out[f"{kind}_diag_th{th:.2f}"] = {
                "long_1x": res_l, "long_15x": res_l_15, "long_noswap": res_l_ns,
                "short_1x": res_s, "short_15x": res_s_15, "short_noswap": res_s_ns,
            }
        if kind == "lgbm" and label == "JPY_GOLD" and last_ml is not None:
            onnx_path = ARTIFACTS_DIR / "meta_lgbm_long_jpy_gold.onnx"
            m_onnx = convert_lightgbm(last_ml, initial_types=[("float_input", OnnxFloatTensorType([None, len(feat_cols)]))], target_opset=15)
            onnx_path.write_bytes(m_onnx.SerializeToString())
            sess = ort.InferenceSession(str(onnx_path), providers=["CPUExecutionProvider"])
            sX = X_all[-128:]
            p_ort = sess.run(None, {sess.get_inputs()[0].name: sX})[0].ravel()
            p_py = np.asarray(last_ml.predict(sX)).ravel()
            print(f"  ONNX meta parity max_diff={np.max(np.abs(p_ort - p_py)):.2e}")
    return out


def main() -> None:
    panel, feat_cols = build_macro_panel()
    results = {
        "horizon_bars": HORIZON_BARS,
        "sl_atr_mult": SL_ATR_MULT,
        "tp_r_mult": TP_R_MULT,
        "all7": run_meta_labeling(panel, feat_cols, None, "ALL7"),
        "jpy_gold": run_meta_labeling(panel, feat_cols, ("USDJPY", "EURJPY", "GBPJPY", "XAUUSD"), "JPY_GOLD"),
    }
    ARTIFACTS_DIR.mkdir(parents=True, exist_ok=True)
    out = ARTIFACTS_DIR / "wf_ml_meta_results.json"
    out.write_text(json.dumps(results, indent=2), encoding="utf-8")
    print(f"\nSaved {out}")


if __name__ == "__main__":
    main()
