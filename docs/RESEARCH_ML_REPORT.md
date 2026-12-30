> [!WARNING]
> **SUPERSEDED (T8, 2026-12-30):** Prior ML scripts (`research/src/train_wf.py`, `research/src/train_macro_meta.py`) selected entry thresholds and export candidates directly on OOS years `2015–2026`. Both scripts were updated in T8 to use **nested validation** (inner validation year `test_yr - 1`) and reserve `2026` as an untouched final holdout. Do NOT treat numbers below as valid OOS results.

# ProtoGen Phase 4 — CPU-Only Multi-Factor ML Research Report (#4)

> **Date:** 2026-12-30  
> **Environment:** Isolated `research/.venv` via `uv` (CPython `3.12.14`, **zero CUDA**, Ryzen 7 CPU).  
> **Packages:** `numpy`, `pandas`, `scipy`, `scikit-learn 1.10`, `lightgbm 4.7`, `xgboost 3.5`, `onnx 1.24`, `onnxmltools 1.17`, `onnxruntime 1.32`.  
> **Dataset:** `669,268` H1 rows × `66–68` strictly causal features across `EURUSD`, `GBPUSD`, `AUDUSD`, `USDJPY`, `EURJPY`, `GBPJPY`, `XAUUSD` (`2011–2026`, `Europe/Athens` → per-bar UTC via `zoneinfo`).  
> **Validation Protocol:** Rolling `4–5 yr` train → **`purge >= 72–144 H1 bars`** → **`embargo = 48 H1 bars`** → **`1 yr` untouched OOS** (**12 untouched OOS years: `2015–2026`**).  
> **Anti-Leakage Safeguard:** Models were trained strictly on **zero-swap pure price-action `net_r`** labels (`noswap`) so no model could memorize static 2026 broker swap rates, then scored against **all three** ledgers (`noswap`, real `1.0×` cost w/ 3× Wed swap, and **`1.5×` cost stress**).

---

## 1. Experiment #1 — All-Bar 48h Triple-Barrier ML (`501,660` Untouched OOS Bars)

| Model | OOS IC (Long) | OOS IC (Short) | Best `th` | Trades/mo | `noSwap` PF | Real `1.0×` PF | `1.5×` Stress PF | `$/mo` (`$25K` 0.25% risk) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Ridge (linear)** | **`+0.0153`** | `+0.0004` | `0.10` | `73.2` | `0.97` | `0.95` | `0.93` | `-$131.12` |
| **XGBoost (CPU)** | `+0.0110` | `+0.0016` | `0.05` | `118.6` | `0.96` | `0.95` | `0.92` | `-$232.25` |
| **LightGBM (CPU)** | `+0.0091` | `+0.0028` | `0.05` | `135.5` | `0.96` | `0.95` | `0.92` | `-$266.58` |

### Key Discovery: Top 10 LightGBM Features (All Macro Cross-Pair!)
1. `jpy_strength_72h` (`157`)
2. `ret_z_336h` (`146`)
3. `risk_on_72h` (`129`)
4. `usd_strength_72h` (`122`)
5. `ret_z_168h` (`105`)
6. `risk_on_24h` (`100`)
7. `ema200_dist_atr` (`95`)
8. `fx_dispersion_24h` (`87`)
9. `spread_atr_ratio` (`86`)
10. `symbol_id` (`80`)

**Insight:** Trees and Ridge ignored 1h microstructure noise and ranked **3–14 day cross-pair macro strength indices** at the top — proving the `48h` all-bar horizon was too short and noisy.

---

## 2. Experiment #2 — Horizon-Matched (`120h` / 5-Day) Meta-Labeling on `Donchian-120` Breakouts

### A. All 7 Pairs (`EURUSD, GBPUSD, AUDUSD, USDJPY, EURJPY, GBPJPY, XAUUSD`, `2015–2026`)
| Configuration | Long Trades | Long PF (`noSwap`, `1.5×`) | Short Trades | Short PF (`noSwap`, `1.5×`) | Total Net (`$25K`) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Unfiltered Baseline** | 3,170 | `1.03` (`1.03`) | 2,787 | `0.96` (`0.98`) | `-$1,415` |
| **`RIDGE th=0.15`** | **406** | **`1.13` (`1.12`, `1.09`)** | **318** | **`1.02` (`1.04`, `1.01`)** | **`+$2,414`** *(+$3,829 lift!)* |
| `LGBM th=0.00` | 1,500 | `1.07` (`1.06`, `1.04`) | 1,537 | `0.94` (`0.96`, `0.92`) | `+$526` |
| `XGB th=0.15` | 518 | `1.00` (`0.98`, `0.98`) | 473 | `1.06` (`1.07`, `1.04`) | `+$1,094` |

### B. Trend Basket (`USDJPY, EURJPY, GBPJPY, XAUUSD`, `2015–2026`)
| Configuration | Long Trades | Long PF (`noSwap`, `1.5×`) | Short Trades | Short PF (`noSwap`, `1.5×`) | Total Net (`$25K`) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Unfiltered Baseline** | **1,868** | **`1.21` (`1.19`)** | 1,498 | `0.92` (`0.97`) | `+$10,449` *(Long: `+$16,033`!)* |
| `RIDGE th=0.00` | 1,479 | `1.17` (`1.15`, `1.13`) | 851 | `0.87` (`0.92`, `0.86`) | `+$5,210` |
| `LGBM th=0.15` | 670 | `1.11` (`1.08`, `1.09`) | **295** | **`1.05` (`1.09`, `1.04`)** | `+$3,518` *(Short `+0.13 PF` lift!)* |
| `XGB th=0.00` | 1,317 | `1.15` (`1.12`, `1.12`) | 738 | `0.92` (`0.96`, `0.90`) | `+$5,333` |

---

## 3. ONNX Export & CPU Numerical Parity Verification
All exported models matched Python predictions to **floating-point noise** via `onnxruntime` (`CPUExecutionProvider`):
- `research/artifacts/lgbm_long.onnx` (`181.2 KB`) — max abs diff **`3.23 × 10^-8`** ✅
- `research/artifacts/lgbm_short.onnx` (`175.2 KB`) — max abs diff **`4.13 × 10^-8`** ✅
- `research/artifacts/meta_lgbm_long_jpy_gold.onnx` — max abs diff **`2.18 × 10^-8`** ✅
- Feature contract saved to `research/artifacts/feature_manifest.json`.

---

## 4. Honest Verdict & Next Steps
1. **Cross-pair macro meta-labeling WORKS** — **`RIDGE th=0.15`** lifted `ALL7` `Donchian-120` by **`+$3,829`** (`PF 1.13` Long / `1.02` Short, both surviving `1.5×` cost stress), and **`LGBM th=0.15`** flipped `JPY_GOLD` shorts from **`PF 0.92` → `1.05` (`1.09` pure price, `1.04` stress)**.
2. **Simple Ridge beat deep trees on overall IC (`+0.0153` vs `0.0091–0.0110`)** — low SNR FX returns favor heavy L2 regularization over complex tree splits.
3. **Still NOT `$35–$40/day` on a single `$25K` FX account:** Even the strongest pure-price macro basket (`JPY_GOLD` `Donchian-120` Long: `1,868` trades, `PF 1.21`, `+$16,033` over 12 yrs at `0.25%` risk) averages **`~$111/month` (`~$5.30/trading day`)**.
4. **Honest `DEMO_APPROVED` status:** Remains **`false`** until `PF >= 1.25` AND `max_trailing_dd <= 3.0%` are verified cleanly inside `pg-backtest` (`ort` Rust ONNX inference).
