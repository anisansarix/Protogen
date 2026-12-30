# ProtoGen Futures Research Report #1 — Lucid 50K Funded (Real Databento CME Data)

**Date:** 2026-12-30
**Branch:** `feat/lucid-futures` @ `46ee9a2`
**Profile:** `lucid_flex_50k_funded` (`$50,000`, `$2,000` EOD MLL, `$1,200` soft DLL, `$50,100` payout lock, `5` winning days `>= $150`, `$75` / `0.15%` default risk per trade, verified Lucid all-in fees: `MES`/`MNQ` `$1.00` RT, `MGC` `$1.60` RT, `swap = $0`)
**Cost model:** `FuturesCostModel` (default spread ticks `1` `MES`/`MNQ` & `2` `MGC`, `1` tick adverse slippage per side; `1.5x` stress scales spread + slippage + fees)

> **Honest Bottom Line:** **0 of 3 starter strategies are `DEMO_APPROVED` yet.**
> ProtoGen's promotion gate correctly rejected all 6 runs (`M5` + `M15`) on real CME data after fees and slippage. One candidate (`ny_orb_trend` on `M15`) is near-breakeven with positive walk-forward OOS (`PF 1.07`) and warrants focused iteration; `vwap_prevday_fade` should be retired as-is.

---

## 1. Datasets Used (`data/futures/`, gitignored)

| File | Date Range (UTC) | Size | Notes |
|---|---|---:|---|
| `MES.v.0.csv` | `2024-01-01T23:00Z` → `2026-10-20T23:59Z` | 60.3 MB | ~2.8 yrs; `symbol` column contains root `MES` (not outright codes like `MESM24`), so roll-boundary flattening recorded `0` transitions. |
| `MNQ.v.0.csv` | `2024-01-01T23:00Z` → `2026-10-20T23:59Z` | 64.0 MB | ~2.8 yrs; root `MNQ` in `symbol` column. |
| `MGC.v.0.csv` | `2025-09-19T00:00Z` → `2026-10-08T20:49Z` | 20.9 MB | ~1.05 yrs (shorter than MES/MNQ — limits statistical power on `MGC`-only tests). |

*(No `tbbo` data present; spreads use configured defaults `1` tick `MES`/`MNQ`, `2` ticks `MGC`.)*

---

## 2. Full Results Summary (`lucid_flex_50k_funded`)

| Strategy | Symbols | TF | Trades | WR | PF | ExpR | Net PnL | Fees | 1.5x PF | WF OOS Trades | WF OOS PF | WF Max DD | MC Payout Survival | Gate Verdict |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `ny_orb_trend` | `MES,MNQ,MGC` | `M5` | 120 | 30.83% | 0.76 | -0.2003R | -$865.05 | -$158.80 | 0.74 | 341 | 0.88 | 1.27% | 29.4% | **REJECT** |
| **`ny_orb_trend`** | `MES,MNQ,MGC` | **`M15`** | **179** | **40.78%** | **1.02** | **+0.0038R** | **+$127.00** | -$194.00 | 0.91 | **152** | **1.07** | **0.83%** | **62.7%** | **REJECT** *(closest)* |
| `vwap_prevday_fade` | `MES,MGC` | `M5` | 243 | 35.39% | 0.73 | -0.1987R | -$2,296.30 | -$438.80 | 0.67 | 1,125 | 0.69 | 2.48% | 3.7% | **REJECT** |
| `vwap_prevday_fade` | `MES,MGC` | `M15` | 108 | 38.89% | 0.63 | -0.1788R | -$1,111.40 | -$128.40 | 0.59 | 458 | 0.70 | 1.53% | 6.7% | **REJECT** |
| `gold_ny_pullback` | `MGC` | `M5` | 85 | 30.59% | 0.80 | -0.0962R | -$649.00 | -$136.00 | 0.83 | 57 | 0.86 | 0.76% | 27.9% | **REJECT** |
| `gold_ny_pullback` | `MGC` | `M15` | 5 | 60.00% | 1.89 | +0.3122R | +$105.00 | -$8.00 | 1.73 | 2 | 0.02 | 0.16% | 0.0% | **REJECT** *(tiny N)* |

### Safety & Lucid Compliance Checks (All 6 Runs)
- `simulated_breaches`: **0** across all 6 runs (even on losing strategies).
- `soft_dll_pauses`: **0** across all 6 runs.
- `microscalp_profit_share_pct`: **0%** across all 6 runs (`halt_latched = false`).
- `peak_micro_contracts`: `1`–`6` micros (well inside `20/30/40` scaling limits).
- `eod_flat_count`: `0`–`14` forced closes cleanly executed ahead of `16:45 ET`.

---

## 3. Per-Symbol Breakdown (Baseline)

- **`ny_orb_trend` (`M5`):** `MES` 93t (`PF 0.58`, `-$1,237.75`), `MNQ` 14t (`PF 0.58`, `-$173.50`), `MGC` 13t (`PF 2.83`, `+$546.20` — sample too small to trust).
- **`ny_orb_trend` (`M15`):** `MES` 176t (`PF 1.02`, `+$86.50`), `MNQ` 3t (`PF 2.53`, `+$40.50`), `MGC` **0t** (sized out — see diagnostic below).
- **`vwap_prevday_fade` (`M5`):** `MES` 179t (`PF 0.78`, `-$1,322.50`), `MGC` 64t (`PF 0.64`, `-$973.80`).
- **`vwap_prevday_fade` (`M15`):** `MES` 104t (`PF 0.64`, `-$1,052.00`), `MGC` 4t (`PF 0.26`, `-$59.40`).
- **`gold_ny_pullback` (`M5`):** `MGC` 85t (`PF 0.80`, `-$649.00`).
- **`gold_ny_pullback` (`M15`):** `MGC` 5t (`PF 1.89`, `+$105.00`).

---

## 4. Key Diagnostics & Why These Failed

1. **Higher timeframe cut noise & fee drag sharply on ORB:** Moving `ny_orb_trend` from `M5` → `M15` improved baseline PF `0.76 → 1.02`, WF OOS PF `0.88 → 1.07`, WF max DD `1.27% → 0.83%`, and MC payout survival `29.4% → 62.7%`.
2. **Contract granularity vs `$75` risk budget:** On `MGC` (`$10/pt`), `$75` risk (`0.15%`) allows `1` micro **only** if stop `<= 7.3 pts` (`$73.40 + $1.60` fee). On `M15`, ATR stops are frequently wider than `7.3 pts`, sizing `MGC` down to **0 contracts**. Same effect partially reduced `MNQ` entries on `M15` (only `3` trades).
3. **Fade mean-reversion (`vwap_prevday_fade`) bled consistently** on both `M5` and `M15` (`OOS PF 0.69–0.70`), losing far more than fees alone (`-$1,322` net vs `-$330` fees on `MES M5`) — indicating the fading edge itself is negative in the 2024–2026 trending regime.
4. **Data hygiene notes:** Export outright contract symbols on future Databento pulls so roll-boundary flattening activates on actual front-month switches, and grab 2024–2025 `MGC` history to match `MES`/`MNQ`.

---

## 5. Recommended Next Research Iterations (Before Spending on an Eval)

1. **Test `ny_orb_trend` on `M15` and `M30` with `MNQ` & `MES` separately** and compare `0.25%` (`$125` Eval-style) risk budget (so `MGC`/`MNQ` aren't systematically skipped on wider volatility bars).
2. **Add trend-continuation / breakout candidates designed for `M15`/`M30`/`H1`** (e.g., RTH-only Donchian/opening-drive breakout, prior-day high/low breakout with ATR target, skipping counter-trend fades).
3. **Keep `Sim101` running for infrastructure validation** (`ProtoGenNt8Bridge.cs` + `pg-server --broker nt8`), **not** as proof of strategy edge, until a strategy clears `OOS PF >= 1.25` and `1.5x PF > 1.05` on untouched walk-forward folds.

JSON outputs saved in `research/{ny_orb,vwap_fade,gold_pullback}{,_m15}_report.json`.
