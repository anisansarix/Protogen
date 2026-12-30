> [!WARNING]
> **SUPERSEDED (T8, 2026-12-30):** Generated before T7 (shared-account multi-symbol futures portfolio) and T8 (rolling-slice indicator warm-up & honest `fixed_param_rolling_slices` labeling). Do NOT treat metrics below as valid out-of-sample evidence. See `research/TRIAL_LOG.md` and `research/data_manifest.json`.

# ProtoGen Futures Research Report #1 — Lucid 50K Funded (Real Databento CME Data)

**Updated:** 2026-12-30 (post-audit rerun with Short Ask-side spread & SL/TP, fail-closed H1 trend filter, block-bootstrap Monte Carlo, exact DLL room subtraction, and real pairwise daily-PnL correlation)  
**Profile:** `lucid_flex_50k_funded` (`$50,000`, `$2,000` EOD MLL, `$1,200` soft DLL, `$50,100` payout lock, `5` winning days `>= $150`, `$75` / `0.15%` default risk per trade, verified Lucid all-in fees: `MES`/`MNQ` `$1.00` RT, `MGC` `$1.60` RT, `swap = $0`)  
**Cost model:** `FuturesCostModel` (default spread ticks `1` `MES`/`MNQ` & `2` `MGC`, `1` tick adverse slippage per side; `1.5x` stress scales spread + slippage + fees)

> **Honest Bottom Line:** **0 of 3 starter strategies are `DEMO_APPROVED`.**  
> After fixing Short trades to pay Ask-side spread and trigger SL/TP on Ask (plus block-bootstrap Monte Carlo and fail-closed H1 trend gating), **`ny_orb_trend M15` dropped from `WF OOS PF 1.07 / MC 62.7%` to `WF OOS PF 0.99 / MC 48.7%`**, and `gold_ny_pullback M15` dropped from `PF 1.89` to `PF 0.98` (4 trades). None of the 3 starter strategies clear the promotion gate on real CME data yet.

---

## 1. Datasets Used (`data/futures/`, gitignored)

| File | Date Range (UTC) | Size | Notes |
|---|---|---:|---|
| `MES.v.0.csv` | `2024-01-01T23:00Z` → `2026-10-20T23:59Z` | 60.3 MB | ~2.8 yrs; `symbol` column contains root `MES` (not outright codes like `MESM24`), so `roll_flattens = 0`. |
| `MNQ.v.0.csv` | `2024-01-01T23:00Z` → `2026-10-20T23:59Z` | 64.0 MB | ~2.8 yrs; root `MNQ` in `symbol` column. |
| `MGC.v.0.csv` | `2025-09-19T00:00Z` → `2026-10-08T20:49Z` | 20.9 MB | ~1.05 yrs (shorter history limits statistical power on `MGC`-only tests). |

---

## 2. Post-Fix Results Summary (`lucid_flex_50k_funded`)

| Strategy | Symbols | TF | Trades | WR | PF | ExpR | Net PnL | 1.5x PF | WF OOS Trades | WF OOS PF | WF Max DD | MC Payout Survival (block=5) | Gate Verdict |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `ny_orb_trend` | `MES,MNQ,MGC` | `M5` | 117 | 29.91% | 0.71 | -0.2274R | -$1,060.60 | 0.68 | 341 | 0.88 | 1.27% | 26.8% | **REJECT** |
| **`ny_orb_trend`** | `MES,MNQ,MGC` | **`M15`** | **178** | **41.01%** | **1.03** | **+0.0094R** | **+$175.50** | **0.92** | **151** | **0.99** | **0.83%** | **48.7%** | **REJECT** *(closest)* |
| `vwap_prevday_fade` | `MES,MGC` | `M5` | 218 | 34.40% | 0.71 | -0.2171R | -$2,300.05 | 0.66 | 1,120 | 0.67 | 2.48% | 3.5% | **REJECT** |
| `vwap_prevday_fade` | `MES,MGC` | `M15` | 109 | 37.61% | 0.60 | -0.2104R | -$1,225.65 | 0.55 | 459 | 0.68 | 1.93% | 2.8% | **REJECT** |
| `gold_ny_pullback` | `MGC` | `M5` | 83 | 31.33% | 0.84 | -0.0773R | -$487.40 | 0.66 | 57 | 0.86 | 0.76% | 23.0% | **REJECT** |
| `gold_ny_pullback` | `MGC` | `M15` | 4 | 50.00% | 0.98 | -0.0069R | -$2.40 | 1.51 | 2 | 0.02 | 0.16% | 0.0% | **REJECT** *(tiny N)* |

### Methodological Caveats (Disclosed Explicitly)
- **Walk-forward fold reset:** Each walk-forward fold currently resets equity/drawdown state to `$50,000`, which explains why `vwap_prevday_fade M5` records `1,120` WF OOS trades vs `218` baseline trades (baseline halts early on DD).
- **High signal rejection rate:** `ny_orb_trend M5` rejected `1,431 / 1,548` signals (`92.4%`) and `gold_ny_pullback M15` rejected `444 / 448` (`99.1%`), largely because `$75` risk (`0.15%`) sizes out wider ATR stops on `MGC`/`MNQ`.
- **Single-symbol aggregation:** `futures_runner.rs` runs each symbol independently on `$50K` rather than one shared-account futures portfolio; shared MLL/DLL/scaling enforcement across simultaneous contracts is still pending.
- **Unadjusted continuous CSVs:** `roll_flattens = 0` because exported Databento CSVs carry root symbols rather than outright contract codes.
- **Tiny MC sample warning:** `gold_ny_pullback M15` Monte Carlo sampled 1,000 paths from only `2` OOS trades (`0.0%` survival).

---

## 3. Recommended Next Research Iterations (Before Spending on an Eval)

1. Build a chronological shared-account futures portfolio runner and continuous UTC-aligned walk-forward engine before promoting any multi-symbol strategy.
2. Test `ny_orb_trend` on `M15`/`M30` with `0.25%` (`$125` Eval-style) risk budget so `MGC`/`MNQ` aren't systematically sized to `0`.
3. Add higher-timeframe trend/breakout candidates (`M15`/`M30`/`H1`) and retire `vwap_prevday_fade` as-is.
4. Keep `Sim101` running strictly for **execution/infrastructure soak validation**, not as proof of strategy edge, until a strategy clears `OOS PF >= 1.25` and `1.5x PF > 1.05`.

JSON outputs saved in `research/{ny_orb,vwap_fade,gold_pullback}{,_m15}_report.json`.
