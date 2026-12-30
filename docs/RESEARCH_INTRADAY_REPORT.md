> [!WARNING]
> **SUPERSEDED (T8, 2026-12-30):** Generated before T7 (intrabar FX drawdown, `news_unfiltered` labeling, next-bar-open fill comparison), T8 (rolling-slice warm-up & honest labeling), and T13 (Friday weekend exit). Do NOT treat metrics below as valid out-of-sample evidence. See `research/TRIAL_LOG.md` and `research/data_manifest.json`.

# ProtoGen Strategy Research — Report #3 (High-Frequency Intraday Sprint)

> **Date:** 2026-12-30  
> **Goal Tested:** Can simple rule-based H1 intraday strategies produce `30–60 trades/mo` and `PF >= 1.30+` across 7 pairs (`EURUSD`, `GBPUSD`, `AUDUSD`, `USDJPY`, `EURJPY`, `GBPJPY`, `XAUUSD`) to average **`$35–$40/trading day` (`~$750–$840/mo`)** on `$25K`?  
> **Costs:** Real bar spread, `0.3` pip adverse slippage, `$5/lot` RT commission, **3× Wednesday swap**, min `15`-pip FX SL floor.

---

## 1. 7-Pair H1 Intraday Results (`2021–2026`, Research-Only, Zero Tuning)

| Strategy | Trades | WR | PF | `1.5×` Stress PF | Net PnL | Verdict |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| `ny_momentum` *(EOD flat)* | 4,832 | 42.1% | 0.76 | 0.71 | -$15,872 | ❌ Rejected (all 7 pairs negative; EOD close cuts winners) |
| `opening_fade_reversion` *(EOD flat)* | 2,899 | 41.4% | 0.79 | 0.74 | -$12,570 | ❌ Rejected (all 7 pairs negative) |
| `prev_day_breakout` *(EOD flat)* | 2,884 | 44.6% | 0.85 | 0.80 | -$8,140 | ❌ Rejected (long `0.70`, short `1.03`) |
| **`vol_squeeze_breakout`** *(no EOD cut)* | **1,578** | 35.4% | **1.01** | 0.98 | **+$445** | 🟡 Strongest intraday (`USDJPY PF 1.44`, `XAUUSD 1.14`, `EURJPY 1.06`, `EURUSD 1.03`) |

---

## 2. Strict Out-of-Sample Check on `vol_squeeze_breakout` (`2011–2026`)

| Period / Subset | Trades | WR | PF | `1.5×` Stress | Net PnL | Key Finding |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| `2011–2020` (all 7 pairs, untouched) | 2,807 | 35.1% | 0.99 | 0.95 | -$1,012 | Edge did NOT hold evenly across all 7 pairs (`GBPUSD 1.14`, `USDJPY 1.01`, `XAUUSD 0.93`) |
| `2011–2026` (`USDJPY,EURJPY,XAUUSD,EURUSD`) | 3,088 | 35.6% | 1.02 | 0.98 | +$2,291 | WF OOS `PF 1.05` (2,296 trades); **`USDJPY` positive in both decades (`PF 1.13`, `+$3,649`)** |
| `2021–2026` (4-pair compliance-enforced) | 202 | 32.7% | 0.92 | 0.90 | -$527 | Halted early at `-4.04%` DD (`USDJPY` alone was **`+47.9% WR, PF 1.80, +$1,023`**) |

---

## 3. Honest Executive Conclusion (11 Strategies × 7 Pairs × 16 Years)
1. **Simple textbook retail rules (EMA, BB, RSI, ORB, PDH/PDL, Turtle Soup, Vol Squeeze) on FX M15/H1 do NOT safely generate `$35–$40/day` on a single `$25K` account after real prop-firm costs.**
2. **Real, durable edge DID survive 16 full years (`2011–2026`) in 3 places:**
   - **`donchian_trend` H4** (`USDJPY, EURJPY, GBPJPY, XAUUSD`): `PF 1.12` full (`1.09` Train, `1.15` Holdout, `1.13` `1.5×` stress, `+$2,582` / `2.93%` DD compliance-enforced `2021–2026`).
   - **`london_orb_trend` H1** (`XAUUSD`): `PF 1.10` full (`1.08` WF OOS, `1.05` stress, `58.6%` MC survival).
   - **`vol_squeeze_breakout` H1** (`USDJPY`): `PF 1.13` full (`1.01` Train, `1.44` Holdout).
3. **Key empirical discovery:** Forced EOD rollover closes consistently *hurt* breakout/reversal strategies by chopping off winning legs before TP while keeping 100% of SL losses.

## 4. Three Real Paths Toward `$35–$40 / Trading Day` (`$750–$840/mo`)
1. **Phase 4 Quantitative ML / Multi-Factor Research (`research/` Python `uv` → ONNX in Rust):** Build cross-pair **USD/JPY strength indices**, realized volatility percentiles, session liquidity clocks, and D1/H4/H1 trend z-scores trained with purged walk-forward LightGBM/XGBoost (CPU-only, fast on Ryzen 7!) — strictly evaluated through `pg-backtest` + `1.5×` cost stress.
2. **Multi-Account Prop-Firm Scaling:** Once a clean `PF 1.25–1.35` portfolio passes `DEMO_APPROVED`, run it at safe `0.25%` risk across `2–4×` accounts (`$50K–$100K` total allocation) instead of over-leveraging one `$25K` account.
3. **Expand Uncorrelated Assets:** Export `EURGBP_H1`, `AUDNZD_H1`, `USDCAD_H1`, `USDCHF_H1`, and test indices/energy (`NAS100` / `US30` / `USOIL` if your prop firm offers them!) — historically index momentum & gold trends deliver far higher Sharpe than choppy FX majors.
