# ProtoGen Strategy Research — Baseline Report #1 (2011–2026)

> **Date:** 2026-12-30  
> **Data:** Real MT5 broker exports (`Europe/Athens` → per-bar UTC via `chrono-tz`)  
> - **M15:** ~100,000 bars (`2022-12-19 .. 2026-12-29`, `XAUUSD` from `2022-09-22`)  
> - **H1:** 15+ years (`2011-01-03 .. 2026-12-29`)  
> **Costs modeled:** Real bar spread (floor fallback when `spread=0`), `0.3` pip adverse slippage, round-trip commission, **3× Wednesday overnight swap**, forced EOD close, **zero parameter tuning**.  
> **Mode:** `--research-no-halt` diagnostic baseline (NEVER bypasses `DEMO_APPROVED` gate).

---

## 1. Complete 6 × 4 Un-Tuned Baseline Matrix

### Legacy M15 Baselines (`2022–2026`, 4 years)
| Strategy | `EURUSD` | `GBPUSD` | `AUDUSD` | `XAUUSD` | Failure Mode |
| :--- | ---: | ---: | ---: | ---: | :--- |
| `asian_sweep` | PF 0.71 (`-$3,601` comm, 1,255 tr) | PF 0.74 (`-$2,967` comm, 1,337 tr) | PF 0.63 (`-$3,140` comm, 918 tr) | PF 0.88 (`-$446` comm, 703 tr) | Tiny SL + over-trading + fades breakouts blindly |
| `london_pullback` | PF 0.74 (`-$5,448` comm, 3,216 tr) | PF 0.76 (`-$4,306` comm, 3,167 tr) | PF 0.64 (`-$5,019` comm, 3,023 tr) | PF 0.80 (`-$526` comm, 1,130 tr) | Extreme over-trading (~800/yr/pair) + premature BE stop-outs |

### New H1 Research Families (`2011–2026`, 15+ years, ZERO tuning)
| Strategy | `EURUSD` | `GBPUSD` | `AUDUSD` | `XAUUSD` | Key Insight |
| :--- | ---: | ---: | ---: | ---: | :--- |
| `mean_reversion_bb` | PF 0.84 (WR 45.8%, 874 tr) | PF 0.77 (WR 43.4%, 937 tr) | **PF 0.92 (WR 49.1%, WF 0.93, 696 tr)** | PF 0.75 (WR 43.8%, 733 tr) | Regime-sensitive: strongest on choppy `AUDUSD`, weakest on trending `XAUUSD` |
| `swing_ema_pullback` | PF 0.87 (1,918 tr) | PF 0.85 (1,938 tr) | PF 0.89 (1,889 tr) | **PF 1.00** (1,688 tr, `-$537` comm, `-$878` swap) | Positive gross edge on `XAUUSD` before commission & swap |
| `donchian_trend` | PF 0.92 (1,693 tr) | PF 0.90 (1,705 tr) | PF 0.83 (1,713 tr) | **PF 1.08** (`+$2,880`, **WF 1.10**, **1.5× PF 1.06**, `-$1,176` swap) | **First un-tuned 15-yr positive edge!** Swap eats ~40% of net profit |
| **`london_orb_trend`** | PF 0.90 (1,675 tr) | PF 0.94 (1,785 tr) | PF 0.83 (1,302 tr) | **PF 1.10** (`+$3,162`, **WF 1.08**, **1.5× PF 1.05**, **3.93% DD**, **58.6% MC**) | **Strongest un-tuned candidate!** EOD flat keeps swap tiny (`-$182` in 15 yrs) |

---

## 2. Key Quantitative Conclusions
1. **Why M15 baselines failed:** Cost drag (`commission + spread + slippage`) consumed ~10–15% of R per trade on tiny M15 stops. Moving to H1 with `2.0–2.5 × ATR` stops raised PF by **+0.20 to +0.30** immediately with zero tuning.
2. **Instrument-Regime Specialization is real:**
   - **Momentum/Trend (`london_orb_trend`, `donchian_trend`)** thrives on `XAUUSD` (high ATR relative to commission, sustained macro trends). Next high-priority exports from MT5: **`USDJPY`, `GBPJPY`, `EURJPY`**.
   - **Mean-Reversion (`mean_reversion_bb`)** shows the *inverse* pattern (best on `AUDUSD`, worst on `XAUUSD`). Next high-priority exports from MT5: **`EURGBP`, `AUDNZD`**.
3. **Why NO strategy is `DEMO_APPROVED` yet (Honest Gate):**
   - Best single-pair PF is `1.10` (gate requires `>= 1.25` OOS across `>= 3` pairs, `1.5×` stress `> 1.05`, and max trailing DD `<= 3.0%`).

---

## 3. Recommended Next Research Steps
1. **Export 5 missing high-value MT5 H1 CSVs** (fast — only H1 needed, takes ~2 min in MT5!):
   - Trend candidates: `USDJPY_H1.csv`, `GBPJPY_H1.csv`, `EURJPY_H1.csv`
   - Mean-reversion candidates: `EURGBP_H1.csv`, `AUDNZD_H1.csv`
2. **Test hypothesis-driven structural improvements** (separate train 2011–2020 vs untouched holdout 2021–2026 — zero peeking!):
   - **`XAUUSD` / JPY `donchian_trend`:** long-only vs symmetric / avoid Wednesday 3× swap rollover.
   - **`XAUUSD` / JPY `london_orb_trend`:** require breakout close strength (body/range ratio), tight session window (first 4–5 London hours only, not late afternoon!), and optional ATR expansion filter.
   - **`AUDUSD` / `EURGBP` / `AUDNZD` `mean_reversion_bb`:** test stricter session filter (Asian/late-NY low volatility only) so London news impulses don't steamroll mean-reversion fades.
