# ProtoGen Research Trial Log

All strategy evaluations, parameter variants, and rejections MUST be recorded here — including failures.
"No strategy approved" is a valid outcome. Never loosen the promotion gate (`OOS PF >= 1.25`, `1.5x cost stress`, DD caps, simulated breaches `== 0`).

## Data Lineage & Reserved Holdout

- **File hashes & row counts:** see [`research/data_manifest.json`](data_manifest.json) (raw CSVs are gitignored under `/data/` and never committed).
- **FX/Metals source:** Local MT5 broker exports (`data/raw/*_{H1,M15}.csv`), `Europe/Athens` → per-bar UTC.
- **Futures source:** Local Databento CME continuous exports (`data/futures/{MES,MNQ,MGC}.v.0.csv`), UTC.
- **Reserved untouched holdout period:**
  - FX/Metals & ML: **`2026`** (do NOT tune parameters, symbols, or thresholds using 2026).
  - CME Futures: final 20% chronological tail / new future data (note `MGC.v.0.csv` only spans ~1 year).

## Superseded Pre-T8 Reports

The following reports were generated before T4/T7/T8/T13 fixes and are marked `SUPERSEDED`:
- `docs/RESEARCH_BASELINE_REPORT.md`
- `docs/RESEARCH_FUTURES_REPORT.md`
- `docs/RESEARCH_INTRADAY_REPORT.md`
- `docs/RESEARCH_ML_REPORT.md`

## Post-T8 Trial Register

| Date | Trial ID | Strategy | Market / TF | Profile | Mode / Fill | Trades | PF (1.0x) | PF (1.5x) | WF Slice PF | Max DD % | Breaches | Verdict | Notes |
|---|---|---|---|---|---|---:|---:|---:|---:|---:|---:|---|---|
| 2026-12-30 | AMT-1 | `amt_trend` (OHLCV proxy) | MNQ,MES / M15 | `lucid_flex_50k_eval` | Shared / close | 127 | 1.07 | 0.79 | 0.91 (118 tr) | 2.13% | 0 | **REJECT** | 2024–2025 MC survive 4.5%; 2026 holdout 46 tr PF 0.83 (-$344.75). Removed from codebase. |
| 2026-12-30 | AMT-2 | `amt_mean_reversion` (OHLCV proxy) | MNQ,MES / M15 | `lucid_flex_50k_eval` | Shared / close | 82 | 0.73 | 0.70 | 0.82 (102 tr) | 2.83% | 0 | **REJECT** | 2024–2025 MC survive 9.2%; 2026 holdout 28 tr PF 0.49 (-$871.00). Removed from codebase. |
| 2026-12-30 | AMT-3 | `amt_trend` (OHLCV proxy) | MNQ,MES / M5 | `lucid_flex_50k_eval` | Shared / close | 81 | 0.71 | 0.69 | 0.92 (226 tr) | 3.04% | 0 | **REJECT** | 2024–2025 MC survive 16.6%; 2026 holdout 49 tr PF 0.47 (-$1,334.50). Removed from codebase. |
| 2026-12-30 | AMT-4 | `amt_mean_reversion` (OHLCV proxy) | MNQ,MES / M5 | `lucid_flex_50k_eval` | Shared / close | 58 | 0.54 | 0.54 | 0.72 (178 tr) | 3.04% | 0 | **REJECT** | 2024–2025 MC survive 3.5%; 2026 holdout 59 tr PF 0.44 (-$1,488.50). Removed from codebase. |
| 2026-12-30 | S1-1 | `noise_area_momentum` (Zarattini et al. 2024) | MNQ,MES / M15 | `lucid_flex_50k_eval` | Shared / `next_bar_open` | 34 (337 WF) | 0.43 | 0.43 | 0.86 (337 tr) | 3.09% | 0 | **REJECT** | Halted at 3.09% DD after 14-loss streak; MC survive 3.2% (96.8% breach). 2026 holdout 28 tr PF 2.87 (+$3,884.25, driven by 4 shorts). `SignalBarClose` comp PF 0.44. Removed from codebase. |
