# Changelog

## v1.0.0 — Platform Release Ready (2026-12-30)

### Added
- **Data & Config (`pg-compliance`, `pg-data`, `config/`):**
  - `config/news/calendar.json` (honest fail-closed default) & `config/sessions/sessions.toml` (DST-aware IANA zones).
  - `NewsCalendarFile` loader, staleness evaluator (`Fresh`/`Stale`/`Unavailable`), and atomic writer.
  - Pure-Rust `LocalBarCatalog` normalizing MT5 CSVs into deduplicated UTC bar series + manifest.
- **Backtest & Research (`pg-backtest`):**
  - Exact `Decimal` `QuoteToUsdProvider` (`StaticQuoteRates`, `BarSeriesQuoteRates`) for JPY & cross pairs.
  - Chronological multi-symbol `run_portfolio_backtest` enforcing shared compliance, Daily Profit Lock, and 10-currency exposure caps.
  - Deterministic seeded SplitMix64 `simulate_prop_survival` Monte Carlo Instant-Funding simulator.
  - Reusable `run_strategy_evaluation` runner wiring walk-forward OOS aggregation, `1.5x` cost stress, MC survival, and `DEMO_APPROVED` gate.
  - Structured JSON CLI (`--symbols`, `--strategy`, `--tz`, `--walk-forward`, `--mc-sims`, `--research-no-halt`, `--json`, `--out`).
- **SQLite v2 & Server (`pg-server`):**
  - Idempotent migration `0002_platform_v1.sql` (`account_runtime_flags`, `news_events`, `news_calendar_meta`, `strategy_deployments`, `backtest_runs`, `bridge_snapshots`).
  - Migrated to production `axum` + `tokio` loopback server with REST API, `/api/v1/ws/events` WebSocket push, strict CORS, and optional `--serve-ui` static hosting of `ui/dist`.
  - Added `open_read_only()` for `pg-mcp` safety isolation and `build_compliance_summary()` calling `pg-compliance`/`pg-risk` directly (no duplicated DD math).
- **MT5 Bridge & Runtime (`mql5/`, `pg-mt5-bridge`, `pg-engine`):**
  - Dynamic `ResolveFillingMode(sym)` inspecting `SYMBOL_FILLING_MODE` in `ProtoGenBridge.mq5` (compiled with MetaEditor64: `0 errors, 0 warnings`).
  - Unified `BridgeFrame` decoder + `BridgeClient` routing interleaved `tick`/`heartbeat` events cleanly without breaking response correlation.
  - `LiveRuntime` enforcing `handshake` → `reconcile_state` → `get_symbol_spec` → `fetch_bars` (per-bar UTC) and fail-closed disconnect/unprotected-position handling.
- **AI Layer (`pg-mcp`):**
  - Wired all 11 allowlisted read-only/research tools to read-only SQLite and sandboxed `pg-backtest` runner (removed `draft_stub`), plus `docs/MCP_SETUP.md`.
- **Operating Center UI (`ui/`):**
  - Live API + WebSocket hydration, persisted kill-switch engage/clear, SQLite audit log viewer, and runnable Quant Lab evaluation form + saved runs table.
- **Ops Scripts (`scripts/`):**
  - `start_protogen.ps1`, `stop_protogen.ps1`, `backup_db.ps1`, `verify_all.ps1`.

### Fixed
- **Qualifying-day bug** in `crates/pg-server/src/sqlite_store.rs`: `daily_pnl.qualifying` now compares strictly against `profile.min_day_profit_pct * initial_balance` (`$62.50` on `$25K`) instead of `*pnl > 0`.
- **Hardcoded DD math** in `pg-server` `export-brief`: replaced with SSOT `build_compliance_summary`.
- **Hardcoded `ORDER_FILLING_IOC`** in `mql5/ProtoGenBridge.mq5`.
