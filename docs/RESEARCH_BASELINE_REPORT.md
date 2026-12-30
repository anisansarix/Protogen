> [!WARNING]
> **SUPERSEDED (T8, 2026-12-30):** Generated before T4 (completed H4 buckets), T7 (intrabar FX drawdown, `news_unfiltered` labeling, next-bar-open fill comparison), T8 (rolling-slice indicator warm-up & honest `fixed_param_rolling_slices` labeling), and T13 (FundingPips Zero weekend-only Friday exit). Do NOT treat metrics below as valid out-of-sample evidence. See `research/TRIAL_LOG.md` and `research/data_manifest.json`.

# ProtoGen Strategy Research — Report #2 (H4, JPY Crosses & Carry Finding)

> **Date:** 2026-12-30  
> **Data:** 7 real MT5 exports (`EURUSD`, `GBPUSD`, `AUDUSD`, `USDJPY`, `EURJPY`, `GBPJPY`, `XAUUSD`), `Europe/Athens` → per-bar UTC, `2011–2026` (15+ years).  
> **New capabilities added:** UTC `H1 → H4` resampling (`pg-data::resample`), `tsmom_h4`, `donchian_uncapped`, `donchian_quality`, `--tf H4`, `--start-year/--end-year`, and `by_symbol` / `by_direction` reporting.  
> **Critical honesty caveat:** `config/instruments/*.toml` currently holds **static 2026 broker swap rates** (`USDJPY` long `+$8.40` / short `-$14.20`, `XAUUSD` long `-$32.00` / short `+$12.50`, etc.). Do NOT filter entries using static 2026 swap values in historical backtests (that would introduce hindsight bias).

---

## 1. H1 Portfolio Comparison: FX Majors vs. Trend Assets (`2011–2026`, Research-Only)

| Strategy | `EURUSD,GBPUSD,AUDUSD,XAUUSD` | `USDJPY,EURJPY,GBPJPY,XAUUSD` | Delta |
| :--- | ---: | ---: | ---: |
| `donchian_trend` (H1) | `-$9,372` (`PF 0.93`, WF `0.89`) | **`+$7,794` (`PF 1.03`, WF `1.07`)** | **+$17,165 (+0.18 WF PF)** |
| `london_orb_trend` (H1) | `-$8,915` (`PF 0.94`, WF `0.90`) | **`+$264` (`PF 1.00`, WF `1.02`, WR `44.1%`)** | **+$9,179 (+0.12 WF PF)** |
| `swing_ema_pullback` (H1) | `-$18,526` (`PF 0.87`, WF `0.86`) | `-$9,394` (`PF 0.95`, WF `0.98`) | **+$9,132 (+0.12 WF PF)** |
| `mean_reversion_bb` (H1) | `-$11,220` (`PF 0.82`, WF `0.85`) | `-$9,349` (`PF 0.83`, WF `0.88`) | Flat (regime-distinct) |

---

## 2. H4 Breakthrough: `donchian_trend` (`USDJPY, EURJPY, GBPJPY, XAUUSD`)

Moving from H1 → H4 cut commission drag by **89%** (`-$4,358` → **`-$482`**) and delivered **positive expectancy on all 4 symbols independently over 15 years**:

### Per-Symbol (`2011–2026`, Research-Only, Zero Tuning)
| Symbol | Trades | Win Rate | PF | Exp (R) | Net PnL | Comm | Swap |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `EURJPY` | 394 | 32.7% | **1.08** | +0.053R | **+$1,242.34** | -$148.10 | -$368.93 |
| `GBPJPY` | 347 | 34.9% | **1.07** | +0.052R | **+$845.34** | -$94.70 | -$227.56 |
| `USDJPY` | 374 | 34.2% | **1.14** | +0.083R | **+$1,982.89** | -$191.25 | +$355.82 |
| `XAUUSD` | 410 | 35.6% | **1.19** | +0.091R | **+$1,801.15** | -$48.40 | -$777.33 |

### Strict Train vs. Untouched Holdout + Variants (`USDJPY, EURJPY, GBPJPY, XAUUSD`, H4)
| Variant | Full `2011–2026` | Train `2011–2020` | Holdout `2021–2026` | `1.5×` Stress | WF OOS (6 folds) | MC Survival |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **`donchian_trend` (`2.4R` TP)** | **PF 1.12**, +$5,872, DD 4.64% | PF 1.09, +$2,619 | **PF 1.15, +$2,676, DD 3.07%** | **PF 1.10** (`1.13` holdout) | **PF 1.13** (1,010 OOS) | **46.2%** (`60.2%` holdout) |
| `donchian_uncapped` (no TP) | PF 1.13, +$4,933, DD 5.91% | PF 1.12, +$2,800 | PF 1.14, +$1,745, DD 4.31% | PF 1.11 | PF 1.08 (758 OOS) | 5.1% (skewed tails) |
| `donchian_quality` (body+ATR) | PF 1.08, +$3,050, DD 2.49% | PF 1.10, +$2,425 | PF 1.07, +$873, DD 5.23% | PF 1.06 | PF 1.10 (768 OOS) | 35.3% |
| `tsmom_h4` | PF 1.00, -$99, DD 6.40% | PF 1.04, +$1,455 | PF 0.94, -$1,400, DD 11.56% | PF 0.96 | — | 5.3% |

### 7-Pair Generalization Honesty Check (`EURUSD, GBPUSD, AUDUSD, USDJPY, EURJPY, GBPJPY, XAUUSD`, H4)
- **Full 7-pair portfolio:** `2,039` trades, `PF 1.03`, `+$1,751.44`, WF OOS `PF 1.04` (1,338 trades).
- **All 4 JPY/Gold pairs profitable independently** (`USDJPY` 1.16, `XAUUSD` 1.11, `EURJPY` 1.10, `GBPJPY` 1.07); **all 3 USD-quoted majors negative** (`AUDUSD` 0.94, `EURUSD` 0.92, `GBPUSD` 0.91).

---

## 3. Compliance-Enforced FundingPips Zero $25K Test (`donchian_trend` H4)
| Start Period | Trades | Win Rate | PF | `1.5×` Stress PF | Net PnL | Max Trailing DD | MC Survival | Outcome |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **`2021–2026`** | **539** | 35.3% | **1.15** | **1.13** | **+$2,582.17 (+10.3%)** | **2.93%** | **61.9%** | Survived all 6 yrs with zero halts! |
| `2011–2026` | 101 | 28.7% | 0.83 | 1.02 | -$411.25 | 4.13% | 2.4% | Halted early in choppy 2011 start (sequence risk!) |

---

## 4. Honest Status & Next Steps Toward `DEMO_APPROVED`
**Gate status:** `demo_approved = false` (still missing `OOS PF >= 1.25` and lower sequence-of-returns DD across *any* start year).
1. **Export mean-reversion crosses (`EURGBP_H1.csv`, `AUDNZD_H1.csv`)** + check `USDCAD_H1.csv` / `USDCHF_H1.csv` to test uncorrelated mean-reversion legs (`mean_reversion_bb`) alongside `donchian_trend` H4.
2. **Test combined uncorrelated portfolio** (`donchian_trend` H4 on `USDJPY/XAUUSD` + `london_orb_trend` H1 on `XAUUSD` + `mean_reversion_bb` on `EURGBP/AUDNZD`) and lower risk-per-trade (`0.15%–0.20%`) on correlated JPY legs.
3. **Run rolling multi-start-year compliance tests** (e.g., starting every year `2011..2025` separately) so we measure real **% of start dates surviving to payout** instead of relying on a single start date.
