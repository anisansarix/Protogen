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
| _pending_ | T8-rerun | Fixed-engine reruns + S1–S4 | See P3 | — | — | — | — | — | — | — | — | pending | Run via `pg-backtest` after T8/T9–T12 |
