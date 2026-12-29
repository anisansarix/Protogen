# ProtoGen v1.0 Platform Release Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Complete ProtoGen as a release-ready, local-first Forex & Metals prop-firm operating platform (`v1.0.0`) — wiring live MT5 bridge IPC, multi-account runtime orchestration, persistent SQLite v2 state, FX/cross portfolio backtesting + walk-forward + Monte Carlo survival, production `axum` HTTP/WebSocket API, live React Operating Center UI, and real read-only `pg-mcp` AI integration — before starting strategy research and live demo evaluation.

**Architecture:** All execution modes (backtest, demo, live) call the exact same `pg-strategy`, `pg-risk`, and `pg-compliance` crates with `rust_decimal` math and DST-aware UTC timestamps. `pg-mt5-bridge` manages newline-delimited JSON loopback TCP (`127.0.0.1:19090`) to `mql5/ProtoGenBridge.mq5` with a single-owner framed actor that separates unsolicited ticks/heartbeats from correlated responses; `pg-engine` orchestrates reconciliation, compliance, kill-switch, and order intents across accounts/symbols; `pg-server` (`axum` + `tokio` on `127.0.0.1:8787`) serves REST + WebSocket backed by SQLite WAL; `ui/` hydrates all six views directly from `pg-server`; and `pg-mcp` exposes real read-only/sandboxed research tools over stdio with zero live-order capability.

**Tech Stack:** Rust stable MSVC (`rust_decimal`, `chrono`, `chrono-tz`, `serde`, `thiserror`, `rusqlite` WAL, `tokio`, `axum`, `proptest`), MQL5 (`MetaEditor64.exe`, native sockets, zero DLLs), React 19 + TypeScript 5.7 + Vite 6 + Tailwind v4, PowerShell 5.1 ops scripts.

**Spec:**
- `docs/PROTOGEN_ARCHITECTURE.md`
- `docs/PROTOGEN_PROP_OPERATIONS_SPEC.md`
- `docs/PROTOGEN_AGENTIC_WORKFLOW.md`
- `docs/MT5_BRIDGE_PROTOCOL.md`
- `AGENTS.md`

## Global Constraints

- **Hardware / OS:** Windows 11, Ryzen 7 (6000-series), 16GB DDR5 RAM, RTX 3050 (4GB VRAM). Do NOT install CUDA.
- **UI scope:** Localhost browser UI first (`ui/`); Tauri v2 desktop wrapper stays deferred until post-v1.0.
- **MT5 Bridge IPC:** Newline-delimited UTF-8 JSON over raw TCP on `127.0.0.1:19090`, max frame `1,048,576` bytes, native MQL5 sockets, zero DLLs, `InpRequireDemo = true` hard interlock.
- **Exact money & floor sizing:** `rust_decimal::Decimal` for all prices, lots, PnL, commissions, swaps, balances, risk %, and DD floors; floor lots to `volume_step`; derive `SignalTicket::risk_usd` strictly from `final_lot_size * loss_per_lot` (`0.00` when zero).
- **Zero-panic lint policy:** `unsafe_code = "forbid"`, `unwrap_used`/`expect_used`/`panic`/`float_arithmetic = "deny"` in all production library/binary code. Use `thiserror` typed errors.
- **UTC internally, DST-aware sessions:** Convert MT5 broker timestamps per bar via explicit `MT5_SERVER_TZ` (`chrono-tz`). Refuse tz-naive timestamps.
- **Single source of truth:** Never duplicate DD, trailing-lock, qualifying-day, consistency, or exposure math outside `pg-compliance` / `pg-risk`.
- **Fail-closed safety:** Missing HTF data, stale ticks, wide spread, unknown/stale news calendar, unreconciled broker state, kill switch, or DB errors block **new entries** (never exits or favorable SL ratchets).
- **MCP boundary:** `pg-mcp` exposes strictly allowlisted read-only/research tools; zero live order placement, modification, closing, flattening, guard-disabling, or limit-editing tools.
- **Pure-Rust data layer for v1.0:** Keep `pg-data` free of heavy native C++ DuckDB bindings on Windows MSVC; use a fast, deterministic pure-Rust indexed binary/SQLite-friendly bar catalog that honors the `parquet_partition_path` convention (DuckDB/Parquet OLAP deferred to Phase 4 ML lab).
- **Verification gate per milestone:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and for `ui/` changes: `npm run lint && npm run build`.
- **Reference project:** `d:\Trading\quadrium` is strictly read-only reference only.

## Review Focus

1. **Qualifying-day miscalculation:** A `+$1.00` winning day on a `$25K` FundingPips Zero account must persist `qualifying = 0`, while `+$62.50` (`0.25%`) persists `qualifying = 1`, matching `pg-compliance` exactly (fixes current bug in `crates/pg-server/src/sqlite_store.rs:191`).
2. **Bridge frame interleaving:** Unsolicited `tick` or `heartbeat` frames arriving between sending a `BridgeRequest` and receiving its `BridgeResponse` must be routed cleanly to the event channel without failing or corrupting response correlation.
3. **Kill-switch persistence across restarts:** Engaging the kill switch, restarting `pg-server`/`pg-engine`, and evaluating a closed bar must keep new entries **blocked** while still permitting exits and favorable SL ratchets.
4. **Cross/JPY quote-to-USD conversion accuracy:** Backtesting non-USD-quoted pairs (`USDJPY`, `EURGBP`, `EURJPY`, `GBPJPY`, `AUDNZD`, `USDCAD`, `USDCHF`) must apply quote→USD conversion consistently in risk sizing, realized PnL, commission, and swap — and fail closed with a typed error when a required rate is missing.
5. **MCP read-only & forbidden-verb enforcement:** Any `pg-mcp` `tools/call` containing mutation verbs (`order`, `place`, `modify`, `close`, `cancel`, `flatten`, `execute`, `disable_guard`, `edit_limit`) or unknown tool names must fail closed over real stdio JSON-RPC, and read-only tools must open SQLite in read-only mode.

## File Structure Overview

- `config/news/calendar.json` — Local economic calendar seed with `updated_at_utc` metadata and explicit empty/sample-free schema.
- `config/sessions/sessions.toml` — DST-aware Tokyo/London/NY/Overlap/Rollover session definitions using IANA timezones.
- `crates/pg-data/src/news_loader.rs` — JSON news calendar loader, staleness evaluator (`Fresh` / `Stale` / `Unavailable`), and writer.
- `crates/pg-data/src/catalog.rs` — Persistent multi-pair bar catalog (fast local cache over MT5 CSVs in `data/processed/`).
- `crates/pg-backtest/src/fx_rate.rs` — Exact `Decimal` quote→USD conversion trait and static/bar-series providers.
- `crates/pg-backtest/src/portfolio.rs` — Multi-symbol chronological portfolio backtester sharing one `AccountComplianceState` and currency-exposure caps.
- `crates/pg-backtest/src/monte_carlo.rs` — Deterministic seeded Monte Carlo Instant-Funding survival simulator.
- `crates/pg-backtest/src/runner.rs` — Shared high-level backtest / walk-forward / MC / promotion-gate runner reused by CLI, `pg-server`, and `pg-mcp`.
- `crates/pg-mt5-bridge/src/client.rs` — Threaded single-owner `BridgeClient` actor separating `BridgeResponse` vs. unsolicited `BridgeEvent`.
- `crates/pg-engine/src/runtime.rs` — Multi-account, multi-pair live runtime loop (connect → handshake → reconcile → specs → bars → bar-step → fill/deal sync), embedded inside `pg-server` when `--bridge-port` is enabled.
- `crates/pg-server/migrations/0002_platform_v1.sql` — Schema v2 (kill switch, news, deployments, backtest runs, bridge snapshots, open positions).
- `crates/pg-server/src/store_v2.rs` — Extended `SqliteStateStore` operations (focused module to keep `sqlite_store.rs` <400 lines).
- `crates/pg-server/src/routes/*.rs` — Modular `axum` handlers (health/accounts/compliance, tickets/trades/attribution, news/ops/bridge, quant/ws).
- `crates/pg-mcp/src/handlers.rs` — Real read-only SQLite + `pg-compliance`/`pg-risk` + `pg-backtest` + snapshot exporters replacing `draft_stub`.
- `mql5/ProtoGenBridge.mq5` — Dynamic `SYMBOL_FILLING_MODE` helper + clean `MetaEditor64.exe` build.
- `ui/src/lib/ws.ts` + updated `ui/src/lib/api.ts` + hydrated views & operator dialogs.
- `scripts/{start_protogen,stop_protogen,backup_db,verify_all}.ps1` + `docs/{MCP_SETUP,RELEASE_CHECKLIST}.md` + `CHANGELOG.md`.

---

### Task 1: News Calendar Loader, Session Config & Persistent Bar Catalog

**Files:**
- Create: `config/news/calendar.json`
- Create: `config/sessions/sessions.toml`
- Create: `crates/pg-data/src/news_loader.rs`
- Create: `crates/pg-data/src/catalog.rs`
- Modify: `crates/pg-data/src/lib.rs`
- Modify: `crates/pg-data/Cargo.toml` (add `serde_json`, `toml` from workspace)

**Interfaces:**
- Produces:
  - `pub fn load_news_calendar(path: &Path, now_utc: DateTime<Utc>, max_age_hours: i64) -> NewsCalendarStatus` (wait: check crate deps — `pg-compliance` depends on `pg-core`, does `pg-data` depend on `pg-compliance`? No cycle! Add `pg-compliance`? Better: keep `pg-data` free of `pg-compliance` and put the DTO `CalendarFile { updated_at_utc: DateTime<Utc>, events: Vec<RawNewsEvent> }` in `pg-data::news_loader`, or map it inside `pg-compliance::news` with a clean `NewsCalendarFile` loader in `pg-compliance::news` so `pg-data` stays focused on market bars. **Decision:** Put `NewsCalendarFile` load/save/freshness in `crates/pg-compliance/src/news.rs` (or `crates/pg-compliance/src/news_file.rs`) where `NewsCalendarStatus` already lives; keep `config/sessions/sessions.toml` + `catalog.rs` in `pg-data`!)
  - `crates/pg-compliance/src/news_file.rs`: `pub fn load_news_status(path: &Path, now_utc: DateTime<Utc>, max_age_hours: i64) -> NewsCalendarStatus` and `pub fn save_news_calendar(path: &Path, events: &[NewsEvent], updated_at_utc: DateTime<Utc>) -> Result<(), ComplianceError>`.
  - `crates/pg-data/src/catalog.rs`: `pub struct LocalBarCatalog { root: PathBuf }` with `ingest_mt5_csv(symbol, timeframe, csv_path, server_tz) -> Result<CatalogEntry, DataError>`, `load_bars(symbol, timeframe) -> Result<Vec<UtcBar>, DataError>`, `list_entries() -> Result<Vec<CatalogEntry>, DataError>`.

- [ ] **Step 1: Write failing unit tests for news freshness/corruption fail-closed, session TOML parse, and bar catalog round-trip**
  - Test `load_news_status` returns `Fresh` when `age <= max_age_hours`, `Stale` when `age > max_age_hours`, and `Unavailable` when file is missing or malformed JSON.
  - Test `LocalBarCatalog` ingests a small temp MT5 CSV, writes normalized UTC cache + `manifest.json`, reloads identical `Vec<UtcBar>` sorted ascending, and skips duplicate timestamps on re-ingest.
- [ ] **Step 2: Run targeted tests to verify failure**
  - Run: `cargo test -p pg-compliance -p pg-data`
  - Expected: compile error / missing modules.
- [ ] **Step 3: Create `config/news/calendar.json`, `config/sessions/sessions.toml`, `crates/pg-compliance/src/news_file.rs`, and `crates/pg-data/src/catalog.rs`**
  - Keep `config/news/calendar.json` honest (empty `events: []` with current UTC timestamp only after user populates or `null` `updated_at_utc` so fresh installs show `"unavailable"` fail-closed until calendar is imported — **never** fabricate fake news events!).
  - Format `catalog.rs` normalized CSV/JSONL files deterministically using `<root>/<SYMBOL>/<TIMEFRAME>/bars.csv` (UTC ISO-8601) + `catalog_manifest.json` so inspection is trivial and fast in `--release`.
- [ ] **Step 4: Run tests & clippy**
  - Run: `cargo test -p pg-compliance -p pg-data; cargo clippy -p pg-compliance -p pg-data --all-targets -- -D warnings`
  - Expected: PASS with 0 warnings.
- [ ] **Step 5: Commit**
  - `git add config/news config/sessions crates/pg-compliance crates/pg-data; git commit -m "feat: add news calendar loader, session config, and bar catalog"`

---

### Task 2: FX Quote-to-USD Conversion & Multi-Symbol Portfolio Backtester

**Files:**
- Create: `crates/pg-backtest/src/fx_rate.rs`
- Create: `crates/pg-backtest/src/portfolio.rs`
- Modify: `crates/pg-backtest/src/engine.rs`
- Modify: `crates/pg-backtest/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub trait QuoteToUsdProvider`: `fn quote_to_usd(&self, quote: Currency, at_utc: DateTime<Utc>) -> Result<Decimal, BacktestError>;`
  - `pub struct StaticQuoteRates(BTreeMap<Currency, Decimal>)` and `pub struct BarSeriesQuoteRates` (auto-derives `USD=1`, `X_USD` → `close`, `USD_X` → `1/close`, fails closed with `BacktestError::MissingFxRate` if missing).
  - `pub struct BacktestOptions { pub enforce_compliance_halt: bool, pub max_lot_cap: Decimal, pub max_allowed_spread_pips: Decimal }` (default `enforce_compliance_halt: true`; setting `false` sets a `research_only: true` flag on `BacktestResult`!).
  - `pub fn run_portfolio_backtest(account_id: &str, profile: &PropFirmProfile, legs: Vec<PortfolioLeg<'_>>, cost_model: &CostModel, fx_rates: &dyn QuoteToUsdProvider, options: &BacktestOptions) -> Result<BacktestResult, BacktestError>`
  - Keeps existing `run_single_symbol_backtest` wrapper delegating cleanly to `BacktestOptions::default()` + `StaticQuoteRates` (USD=1) so existing tests stay green.

- [ ] **Step 1: Write failing tests (including Review Focus #4)**
  - `jpy_pair_applies_quote_to_usd_in_sizing_pnl_and_swap`: verify `USDJPY` with `quote_to_usd(JPY) = 1/150` produces exact `tick_value = 1000 / 150` (not `$1000`!) and matching PnL/commission.
  - `missing_fx_rate_fails_closed`: verify `EURGBP` without a `GBP` rate returns `Err(BacktestError::MissingFxRate { currency: Currency::GBP, .. })`.
  - `portfolio_backtest_enforces_shared_usd_exposure_cap`: verify simultaneous `EURUSD` long + `GBPUSD` long + `XAUUSD` long entries are blocked by `profile.max_currency_exposure_pct` when combined USD risk exceeds cap.
  - `research_only_no_halt_mode_evaluates_past_4pct_dd`: verify `enforce_compliance_halt: false` runs to dataset end while flagging `research_only == true` in output.
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-backtest`
  - Expected: compile error.
- [ ] **Step 3: Implement `fx_rate.rs`, `portfolio.rs`, and wire `BacktestOptions` into `engine.rs`**
  - Keep `portfolio.rs` chronologically deterministic: merge-sort `(open_time_utc, symbol)` events with a min-heap or sorted index cursor so zero lookahead occurs across symbols.
  - Reuse `pg_compliance::evaluate_compliance` and `pg_risk::RiskGuard::evaluate_entry` directly (single source of truth!).
- [ ] **Step 4: Run tests & clippy**
  - Run: `cargo test -p pg-backtest; cargo clippy -p pg-backtest --all-targets -- -D warnings`
  - Expected: PASS with 0 warnings.
- [ ] **Step 5: Commit**
  - `git add crates/pg-backtest; git commit -m "feat(backtest): add FX quote-to-USD conversion and multi-pair portfolio engine"`

---

### Task 3: Walk-Forward Runner, Monte Carlo Survival & Structured CLI/Runner

**Files:**
- Create: `crates/pg-backtest/src/monte_carlo.rs`
- Create: `crates/pg-backtest/src/runner.rs`
- Modify: `crates/pg-backtest/src/walk_forward.rs`
- Modify: `crates/pg-backtest/src/main.rs`
- Modify: `crates/pg-backtest/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub struct MonteCarloConfig { pub simulations: usize, pub seed: u64, pub max_days_per_sim: usize, pub risk_per_trade_pct: Decimal }`
  - `pub struct MonteCarloResult { pub payout_survival_pct: Decimal, pub breach_pct: Decimal, pub timeout_pct: Decimal, pub median_days_to_payout: Option<usize>, pub p95_max_dd_pct: Decimal, pub worst_losing_streak: usize }`
  - `pub fn simulate_prop_survival(trade_r_multiples: &[Decimal], profile: &PropFirmProfile, cfg: &MonteCarloConfig) -> MonteCarloResult` (deterministic pure-Rust SplitMix64/xorshift PRNG — zero extra crates, zero floats!)
  - `pub fn run_walk_forward_report(...) -> Result<WalkForwardReport, BacktestError>` (executes `build_walk_forward_folds`, aggregates untouched OOS trades, runs `1.5x` cost stress, evaluates `evaluate_promotion_gate`, and runs `simulate_prop_survival`).
  - CLI upgrades in `pg-backtest`: supports `--symbols EURUSD,GBPUSD,...`, `--strategy <id>`, `--tz Europe/Athens`, `--walk-forward`, `--mc-sims 1000`, `--research-no-halt`, `--json`, `--out <path>`.

- [ ] **Step 1: Write failing tests**
  - `monte_carlo_is_deterministic_for_fixed_seed`: two calls with same seed return identical `MonteCarloResult`.
  - `monte_carlo_strong_edge_survives_and_losing_edge_breaches`: `+[2.0, 2.0, -1.0]` yields high `payout_survival_pct` (>80%), `[-1.0, -1.0, 0.5]` yields high `breach_pct` (>80%); probabilities sum to `1.0000`.
  - `walk_forward_report_aggregates_non_overlapping_oos_and_gate`: verifies `promotion_gate.demo_approved == false` when `oos_trades < 150` or `oos_pf < 1.25`.
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-backtest`
  - Expected: compile error.
- [ ] **Step 3: Implement `monte_carlo.rs`, `runner.rs`, and upgrade `pg-backtest/src/main.rs`**
  - Use exact integer/Decimal arithmetic in PRNG resampling and `Decimal` payout/DD tracking matching `profile.max_overall_loss_pct`, `trailing_lock_at_initial`, `target_payout_profit_pct`, `max_day_share_pct`, and `min_qualifying_days`.
  - Preserve legacy positional CLI syntax alongside new flags so existing commands keep working.
- [ ] **Step 4: Run tests, clippy, and build release binary**
  - Run: `cargo test -p pg-backtest; cargo clippy -p pg-backtest --all-targets -- -D warnings; cargo build --release --bin pg-backtest`
  - Expected: PASS with 0 warnings.
- [ ] **Step 5: Commit**
  - `git add crates/pg-backtest; git commit -m "feat(backtest): add walk-forward runner, Monte Carlo survival, and JSON CLI"`

---

### Task 4: SQLite Schema v2, Qualifying-Day Bug Fix & SSOT Store Methods

**Files:**
- Create: `crates/pg-server/migrations/0002_platform_v1.sql`
- Create: `crates/pg-server/src/store_v2.rs`
- Create: `crates/pg-server/src/compliance_view.rs`
- Modify: `crates/pg-server/src/sqlite_store.rs`
- Modify: `crates/pg-server/src/api.rs`
- Modify: `crates/pg-server/src/lib.rs`

**Interfaces:**
- Schema v2 adds:
  - `account_runtime_flags(account_id PK, kill_switch_active, kill_switch_reason, updated_at_utc)`
  - `news_events(id PK, title, currency, impact, event_time_utc)` + `news_calendar_meta(id PK CHECK(id=1), updated_at_utc, source)`
  - `strategy_deployments(account_id, strategy_id, symbol, status, risk_multiplier, updated_at_utc, PK(account_id, strategy_id, symbol))`
  - `backtest_runs(id PK, strategy_id, symbols_json, mode, demo_approved, result_json, created_at_utc)`
  - `bridge_snapshots(account_id PK, connected, last_heartbeat_utc, mt5_login, mt5_server, trade_mode, balance, equity, server_tz, open_positions_json, symbol_specs_json)`
- Produces:
  - `SqliteStateStore::set_kill_switch / get_kill_switch`
  - `SqliteStateStore::upsert_ticket / list_tickets / update_ticket_status`
  - `SqliteStateStore::insert_trade / list_trades / compute_attribution(days, group_by)`
  - `SqliteStateStore::save_news_events / load_news_status(now_utc, max_age_hours)`
  - `SqliteStateStore::upsert_deployment / list_deployments`
  - `SqliteStateStore::save_backtest_run / list_backtest_runs`
  - `SqliteStateStore::save_bridge_snapshot / load_bridge_snapshot`
  - `SqliteStateStore::list_audit_events(account_id, limit)`
  - `SqliteStateStore::open_read_only(path)` (for `pg-mcp` safety boundary!)
  - `build_compliance_summary(account, state, profile, news_status, now_utc) -> Result<AccountComplianceSummaryDto, String>` calling `pg_compliance::evaluate_compliance` + `pg_risk::compute_net_exposure` directly (no hardcoded `0.05` / `0.03`!).

- [ ] **Step 1: Write failing tests (including Review Focus #1 & #3)**
  - `qualifying_day_requires_min_day_profit_pct`: on `$25K` FundingPips Zero (`0.25%` = `$62.50`), `+$1.00` saves `qualifying = 0`, `+$62.49` saves `0`, `+$62.50` saves `1`.
  - `kill_switch_survives_sqlite_reopen`: set kill switch `true` with reason, drop store, reopen file, verify `engaged == true` and reason preserved.
  - `open_read_only_refuses_writes`: verify `open_read_only` can read accounts/compliance but fails on `append_audit` or `set_kill_switch`.
  - `compliance_summary_matches_pg_compliance_evaluator`: verify trailing floor, DD room, daily profit lock, qualifying days, and net currency exposure match `pg_compliance` + `pg_risk`.
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-server`
  - Expected: FAIL (`qualifying` bug and missing v2 tables/methods).
- [ ] **Step 3: Add `0002_platform_v1.sql`, `store_v2.rs`, `compliance_view.rs`, and fix `sqlite_store.rs` qualifying logic**
  - Make migration `0002` idempotent (`CREATE TABLE IF NOT EXISTS ...`) so existing `data/protogen.db` upgrades seamlessly without data loss.
  - Keep `sqlite_store.rs` `save_compliance_state` accurate by resolving `min_day_profit_usd = profile.min_day_profit_pct * initial_balance` via a registered profile map on `SqliteStateStore` (and expose `save_compliance_state_with_threshold(&mut self, state, min_day_profit_usd)`). Failing to find a threshold fails closed (`qualifying = 0` + error) instead of falling back to `*pnl > 0`.
- [ ] **Step 4: Run tests & clippy**
  - Run: `cargo test -p pg-server; cargo clippy -p pg-server --all-targets -- -D warnings`
  - Expected: PASS with 0 warnings.
- [ ] **Step 5: Commit**
  - `git add crates/pg-server; git commit -m "feat(server): add SQLite v2 schema, SSOT compliance view, and qualifying-day fix"`

---

### Task 5: MQL5 Dynamic Filling Mode, MetaEditor64 Compile & Framed `BridgeClient` Actor

**Files:**
- Modify: `mql5/ProtoGenBridge.mq5:540-550,680-690` (replace hardcoded `ORDER_FILLING_IOC` with `ResolveFillingMode(sym)`)
- Modify: `crates/pg-mt5-bridge/src/protocol.rs` (add `BridgeFrame` enum parsing `kind == "response"` vs `kind == "event"`)
- Create: `crates/pg-mt5-bridge/src/client.rs`
- Modify: `crates/pg-mt5-bridge/src/lib.rs`

**Interfaces:**
- Produces:
  - MQL5 helper `ENUM_ORDER_TYPE_FILLING ResolveFillingMode(const string symbol)` inspecting `SymbolInfoInteger(symbol, SYMBOL_FILLING_MODE)` (`FOK` → `IOC` → `RETURN` fallback).
  - `pub enum BridgeFrame { Response(BridgeResponse), Event(BridgeEvent) }` + `pub fn decode_incoming_frame(bytes: &[u8]) -> Result<BridgeFrame, BridgeError>`.
  - `pub struct BridgeClient` wrapping a single-owner background I/O thread accepting `TcpBridgeServer` connections, correlating `request_id` with bounded timeouts (`Duration`), and forwarding unsolicited `tick`/`heartbeat` events into an `mpsc::Receiver<BridgeEvent>`.

- [ ] **Step 1: Write failing tests (including Review Focus #2)**
  - `decodes_response_and_unsolicited_event_frames`: decode both envelopes cleanly and reject unknown `kind` or oversized frames (`> 1 MiB`).
  - `client_routes_interleaved_ticks_without_breaking_response_correlation`: mock TCP peer sends 3 `tick` events and 1 `heartbeat` before sending the `BridgeResponse` for `reconcile_state`; assert client returns the exact correlated response AND all 4 events arrive on the event receiver.
  - `client_reports_disconnect_fail_closed`: mock peer closes mid-request → returns typed `BridgeError` without panic.
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-mt5-bridge`
  - Expected: compile error.
- [ ] **Step 3: Implement `BridgeFrame`, `client.rs`, and `ResolveFillingMode` in `mql5/ProtoGenBridge.mq5`**
  - Verify MQL5 compiles cleanly with MetaEditor64.
- [ ] **Step 4: Run Rust tests + clippy + MetaEditor64 compile**
  - Run: `cargo test -p pg-mt5-bridge; cargo clippy -p pg-mt5-bridge --all-targets -- -D warnings`
  - Run: `& "C:\Program Files\MetaTrader 5\MetaEditor64.exe" /compile:"d:\Trading\Protogen\mql5\ProtoGenBridge.mq5" /log:"d:\Trading\Protogen\ops\logs\mql5_compile.log"; Get-Content "d:\Trading\Protogen\ops\logs\mql5_compile.log"`
  - Expected: `Result: 0 errors, 0 warnings` (note: `.ex5` is gitignored).
- [ ] **Step 5: Commit**
  - `git add mql5/ProtoGenBridge.mq5 crates/pg-mt5-bridge; git commit -m "feat(bridge): dynamic MQL5 filling mode and framed BridgeClient actor"`

---

### Task 6: Live Multi-Account Runtime Engine (`pg-engine` Daemon)

**Files:**
- Create: `crates/pg-engine/src/runtime.rs`
- Modify: `crates/pg-engine/src/lib.rs`
- **Dependency-direction decision (no circular deps):** `pg-server` already depends on `pg-engine`, so `runtime.rs` implements `LiveRuntime<S: StateStore>` cleanly inside `pg-engine` (unit-tested in-memory with a mock loopback EA). `pg-server` embeds it as a managed background task when `--bridge-port 19090` is passed (single backend binary `pg-server.exe`, zero cross-process SQLite lock contention; default off for pure research/offline mode).

**Interfaces:**
- Produces:
  - `pub struct RuntimeConfig { pub account_id: String, pub server_tz: String, pub symbols: Vec<String>, pub strategies: Vec<String>, pub require_demo: bool, pub max_tick_age_seconds: i64, pub max_allowed_spread_pips: Decimal, pub max_lot_cap: Decimal, pub bar_poll_seconds: u64 }`
  - `pub struct LiveRuntime<S: StateStore>` methods:
    - `connect_and_reconcile(client: &mut BridgeClient, store: &mut S, now_utc: DateTime<Utc>) -> Result<ReconciliationReport, EngineError>` (runs `handshake` → `reconcile_state` → `get_symbol_spec` for all symbols → `fetch_bars` M15/H1 converted per-bar to UTC via `server_tz`).
    - `poll_once(...)` (drains `BridgeEvent` queue, updates live quotes/heartbeat, evaluates newly closed M15 bars across enabled `(symbol, strategy)` deployments, honors persisted kill switch, routes `EngineOrderAction` via `BridgeClient`, logs deals/tickets/audit events).
    - `on_disconnect()` (clears `reconciled = false`, marks bridge disconnected, blocks new entries fail-closed).

- [ ] **Step 1: Write failing mock-EA end-to-end tests**
  - `full_mock_ea_handshake_reconcile_and_bar_step`: mock loopback EA handles `handshake`, `reconcile_state`, `get_symbol_spec`, `fetch_bars` (EET/EEST DST transition timestamps!), emits ticks; verify `LiveRuntime` populates UTC bars, live specs, and clean reconciliation.
  - `disconnect_and_kill_switch_block_new_entries_allow_exits`: disconnect marks `reconciled = false`; kill switch blocks `SubmitEntry` while forwarding `ClosePosition`.
  - `unprotected_live_position_halts_entries`: mock EA returns a managed position with `stop_loss = 0`; verify `reconciled == false` and audit log records unprotected ticket.
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-engine`
  - Expected: compile error.
- [ ] **Step 3: Implement `crates/pg-engine/src/runtime.rs`**
  - Keep `runtime.rs` under 400 lines; reuse `AccountOrchestrator::on_closed_bar` and `pg_mt5_bridge::reconcile_snapshot`.
- [ ] **Step 4: Run tests & clippy**
  - Run: `cargo test -p pg-engine; cargo clippy -p pg-engine --all-targets -- -D warnings`
  - Expected: PASS with 0 warnings.
- [ ] **Step 5: Commit**
  - `git add crates/pg-engine; git commit -m "feat(engine): add live multi-pair BridgeRuntime with mock-EA reconciliation tests"`

---

### Task 7: Production `pg-server` (`axum` + `tokio`) HTTP & WebSocket API

**Files:**
- Modify: `Cargo.toml` (add `tokio`, `axum` with `ws`, `tower-http` with `cors` + `fs`, `uuid` or simple deterministic ID generator)
- Modify: `crates/pg-server/Cargo.toml`
- Create: `crates/pg-server/src/state.rs` (shared `AppState` with `Arc<Mutex<SqliteStateStore>>`, `broadcast::Sender<ServerEvent>`, bridge runtime handle)
- Create: `crates/pg-server/src/routes/mod.rs`
- Create: `crates/pg-server/src/routes/accounts.rs`
- Create: `crates/pg-server/src/routes/desk.rs` (tickets, manual-log, skip, trades, attribution)
- Create: `crates/pg-server/src/routes/quant.rs` (strategies, run backtest/WF/MC, runs history)
- Create: `crates/pg-server/src/routes/ops.rs` (health, news GET/PUT, bridge status/specs, audit log, export-brief, WS `/api/v1/ws/events`)
- Modify: `crates/pg-server/src/main.rs`

**Endpoints wired to real SQLite + shared crates:**
- `GET /api/v1/health` (real SQLite mode, bridge status, news freshness, active accounts count)
- `GET /api/v1/accounts`, `POST /api/v1/accounts`, `PATCH /api/v1/accounts/:id`
- `GET /api/v1/accounts/:id/compliance` (real `build_compliance_summary` using `pg-compliance`)
- `GET /api/v1/accounts/:id/exposure` (real `pg_risk::compute_net_exposure`)
- `POST /api/v1/accounts/:id/kill-switch` (persists in `account_runtime_flags`, updates live runtime if active, logs audit event, broadcasts WS event)
- `GET /api/v1/tickets`, `POST /api/v1/tickets/:id/manual-log`, `POST /api/v1/tickets/:id/skip`
- `GET /api/v1/trades`, `GET /api/v1/attribution?days=30&group_by=pair`
- `GET /api/v1/news`, `PUT /api/v1/news` (updates both SQLite and `config/news/calendar.json` with timestamp)
- `GET /api/v1/quant/strategies`, `GET /api/v1/quant/runs`, `POST /api/v1/quant/run` (runs real `pg-backtest` runner on `spawn_blocking` using `data/raw/*.csv` or `LocalBarCatalog`, saves to `backtest_runs`, returns structured result)
- `GET /api/v1/ops/bridge`, `GET /api/v1/ops/audit`, `POST /api/v1/ops/export-brief` (real `daily_brief.{json,md}` + `trade_journal_30d.json` + `strategy_health.json` using SSOT math)
- `GET /api/v1/ws/events` (real WebSocket pushing health, compliance, kill-switch, ticket, bridge, and quant-run completion events)
- Optional static file serving of `ui/dist` when present (`--serve-ui` flag) while preserving Vite dev proxy.

- [ ] **Step 1: Write failing `axum` API integration tests (in-memory router tests, no port races)**
  - Test loopback bind guard rejects `0.0.0.0`.
  - Test account create → compliance summary matches `pg-compliance` → kill switch engage → restart state → kill switch clear.
  - Test ticket `manual-log` and `skip` persist status + reason + audit entry.
  - Test `PUT /api/v1/news` transitions health `news_status` from `"unavailable"` to `"fresh"`.
  - Test `POST /api/v1/ops/export-brief` writes valid JSON/MD files with real compliance fields (no hardcoded `0.05`/`0.03`).
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-server`
  - Expected: compile error / missing routes.
- [ ] **Step 3: Implement `AppState`, `routes/*.rs`, and async `pg-server/src/main.rs`**
  - Restrict CORS strictly to `http://127.0.0.1:5173`, `http://localhost:5173`, `http://127.0.0.1:4173`, and `http://127.0.0.1:8787`.
  - Support CLI flags: `--db data/protogen.db`, `--host 127.0.0.1`, `--port 8787`, `--bridge-port 19090` (optional), `--serve-ui`.
- [ ] **Step 4: Run tests, clippy, and build release binary**
  - Run: `cargo test -p pg-server; cargo clippy -p pg-server --all-targets -- -D warnings; cargo build --release --bin pg-server`
  - Expected: PASS with 0 warnings.
- [ ] **Step 5: Commit**
  - `git add Cargo.toml Cargo.lock crates/pg-server; git commit -m "feat(server): migrate pg-server to axum/tokio with full REST and WebSocket API"`

---

### Task 8: Real Read-Only `pg-mcp` Stdio Server & Snapshot Suite

**Files:**
- Modify: `crates/pg-mcp/Cargo.toml` (add `pg-server` or keep `rusqlite` read-only? **Cleanest zero-cycle option:** `pg-server` currently depends on `pg-mcp` for brief DTOs! Do NOT create a cycle! Split or give `pg-mcp` direct read-only `rusqlite` + `pg-compliance` + `pg-risk` + `pg-backtest` + `pg-data` dependencies — reading the exact SQLite schema v2 tables directly with `OpenFlags::SQLITE_OPEN_READ_ONLY`!)
- Create: `crates/pg-mcp/src/handlers.rs`
- Modify: `crates/pg-mcp/src/brief.rs` (add `TradeJournalSnapshot` + `StrategyHealthSnapshot` exporters alongside `DailyBrief`)
- Modify: `crates/pg-mcp/src/protocol.rs` (dispatch `tools/call` to real `handlers.rs`, remove `draft_stub`)
- Modify: `crates/pg-mcp/src/main.rs` (accept `--db`, `--config`, `--data`, `--snapshots` flags with safe repo-relative defaults)
- Create: `docs/MCP_SETUP.md` (exact Antigravity stdio registration snippet pointing at `target/release/pg-mcp.exe`)

- [ ] **Step 1: Write failing tests (including Review Focus #5)**
  - `mcp_reads_real_sqlite_compliance_and_exposure`: seeds temp SQLite DB with FundingPips Zero account + daily PnL + trade, invokes `pg_list_accounts`, `pg_account_compliance`, `pg_currency_exposure`, `pg_trade_journal`, `pg_strategy_attribution` via `dispatch_mcp_request_with_ctx`, verifies real exact decimal values returned (not `draft_stub`!).
  - `mcp_rejects_all_forbidden_mutation_verbs`: calls `pg_place_order`, `pg_modify_sl`, `pg_close_position`, `pg_flatten_all`, `pg_disable_guard`, `pg_edit_limit`, `pg_execute_trade` → all return JSON-RPC error `-32601` and never touch SQLite.
  - `mcp_read_only_sqlite_connection_cannot_mutate`: verifies DB handle opened with `SQLITE_OPEN_READ_ONLY` rejects `INSERT`/`UPDATE`.
  - `mcp_export_daily_brief_writes_all_three_snapshots`: verifies `daily_brief.json`, `daily_brief.md`, `trade_journal_30d.json`, and `strategy_health.json` exist and parse cleanly.
- [ ] **Step 2: Run tests to verify failure**
  - Run: `cargo test -p pg-mcp`
  - Expected: FAIL (`draft_stub` still returned).
  - Dependency note: `pg-mcp` depends directly on `pg-core`, `pg-compliance`, `pg-risk`, `pg-data`, `pg-backtest`, and `rusqlite` (read-only) — zero cycle with `pg-server`.
- [ ] **Step 3: Implement `handlers.rs`, snapshot exporters, real `tools/call` dispatch, and `docs/MCP_SETUP.md`**
  - Wire `pg_run_backtest`, `pg_run_walk_forward`, and `pg_simulate_prop_survival` directly to `pg-backtest::runner` (sandboxed, read-only against market CSVs in `data/raw/`, never touches live orders or DB).
- [ ] **Step 4: Run tests, clippy, and build release binary**
  - Run: `cargo test -p pg-mcp; cargo clippy -p pg-mcp --all-targets -- -D warnings; cargo build --release --bin pg-mcp`
  - Smoke-test stdio pipe: send `initialize` + `tools/list` + `pg_system_health` + `pg_place_order` through `target\release\pg-mcp.exe` and verify responses.
- [ ] **Step 5: Commit**
  - `git add crates/pg-mcp docs/MCP_SETUP.md; git commit -m "feat(mcp): wire all 11 read-only/research tools to live SQLite and backtest runner"`

---

### Task 9: Operating Center UI Live Hydration & Operator Workflows

**Files:**
- Modify: `ui/src/types/domain.ts` (align DTOs cleanly with `pg-server` v1 API, strict TS, zero `any`)
- Modify: `ui/src/lib/api.ts` (typed functions for all REST routes)
- Create: `ui/src/lib/ws.ts` (auto-reconnecting WebSocket client to `/api/v1/ws/events`)
- Create: `ui/src/components/AccountModal.tsx` (native `<dialog>` add/edit account form)
- Create: `ui/src/components/NewsEditorModal.tsx` (native `<dialog>` calendar JSON/form editor)
- Modify: `ui/src/App.tsx` (replace `SAMPLE_*` live defaults with live API hydration + WebSocket updates + honest offline/empty states; keep optional `?preview=sample` toggle if desired for demos)
- Modify: `ui/src/views/{CommandCenterView,SignalDeskView,AccountsPayoutView,AttributionView,QuantLabView,OpsBridgeView}.tsx`

- [ ] **Step 1: Verify existing UI lint/build baseline & plan exact DTO contract**
  - Run: `npm --prefix ui run lint; npm --prefix ui run build`
  - Expected: PASS baseline.
- [ ] **Step 2: Implement typed `api.ts`, `ws.ts`, and `AccountModal` / `NewsEditorModal`**
  - Keep strict decimal string formatting (5 decimals FX, 3 JPY, 2 metals, 2 USD).
  - Add Kill-Switch engage **and** clear actions with confirmation dialog (`ConfirmDialog.tsx`) and mandatory operator reason.
- [ ] **Step 3: Hydrate all 6 views with real `pg-server` data & honest empty states**
  - **Command Center:** real compliance traffic lights, real `ExposureMatrix`, real upcoming news + staleness badge, real pending tickets queue (zero fake numbers when empty).
  - **Signal Desk:** real ticket list, persisted `manual-log` / `skip` with reason input.
  - **Accounts & Payout Plan:** real multi-account switcher, add/edit account modal, exact payout eligibility calculator driven by server compliance DTO.
  - **Attribution:** real `group_by` (`pair | currency | session | dow | strategy`) + days selector backed by `/api/v1/attribution`.
  - **Quant Lab:** real strategy list, runnable Backtest / Walk-Forward / Monte Carlo form (`symbols`, `strategy`, `tz`, `researchNoHalt` warning badge), saved runs table showing exact `DEMO_APPROVED` gate verdict & failure list.
  - **Ops & Brief:** live MT5 bridge heartbeat + specs diff, news calendar editor + staleness banner, persisted audit log viewer, 1-click Export Brief exporting all snapshot files.
- [ ] **Step 4: Run UI checks & visual check**
  - Run: `npm --prefix ui run lint; npm --prefix ui run build`
  - Expected: 0 ESLint errors/warnings, clean `tsc --noEmit` + `vite build`.
- [ ] **Step 5: Commit**
  - `git add ui; git commit -m "feat(ui): hydrate all six Operating Center views from live pg-server API and WebSocket"`

---

### Task 10: Release Packaging, Operations Scripts & v1.0.0 Verification Gate

**Files:**
- Create: `scripts/start_protogen.ps1` (builds if missing, starts `pg-server.exe` + `ui/` preview or `--serve-ui`, prints local URLs & PIDs)
- Create: `scripts/stop_protogen.ps1` (cleanly stops ProtoGen background processes)
- Create: `scripts/backup_db.ps1` (safe SQLite WAL snapshot backup to `ops/backups/`)
- Create: `scripts/verify_all.ps1` (runs `fmt`, `clippy -D warnings`, `cargo test --workspace`, `ui` lint+build, MQL5 compile check if MetaEditor64 exists, MCP stdio smoke test)
- Create: `docs/RELEASE_CHECKLIST.md`
- Create: `CHANGELOG.md`

- [ ] **Step 1: Author PowerShell ops scripts (`scripts/*.ps1`), `docs/RELEASE_CHECKLIST.md`, and `CHANGELOG.md`**
  - Keep scripts compatible with Windows PowerShell 5.1 (no `&&`/`||`, proper `$LASTEXITCODE` checks, `$env:Path` includes `%USERPROFILE%\.cargo\bin`).
- [ ] **Step 2: Build all `--release` binaries**
  - Run: `cargo build --release --workspace --bins`
  - Expected: `target\release\pg-server.exe`, `target\release\pg-backtest.exe`, `target\release\pg-mcp.exe` built cleanly.
- [ ] **Step 3: Execute full verification gate (`scripts/verify_all.ps1`)**
  - Expected:
    - `cargo fmt --check` → exit 0
    - `cargo clippy --workspace --all-targets -- -D warnings` → exit 0
    - `cargo test --workspace` → all pass
    - `ui/` `npm run lint && npm run build` → exit 0
    - `ProtoGenBridge.mq5` compile → `0 errors, 0 warnings`
    - `pg-mcp.exe` stdio smoke test → `initialize`, `tools/list` (11 tools), `pg_system_health` OK, `pg_place_order` rejected
- [ ] **Step 4: Commit & tag release candidate**
  - `git add scripts docs/RELEASE_CHECKLIST.md CHANGELOG.md; git commit -m "chore(release): add v1.0.0 ops scripts, checklist, and changelog"`
  - (Optional tag after user confirmation: `git tag -a v1.0.0 -m "ProtoGen v1.0.0 platform release"`)

---

## Key Decisions Locked (Review Before Starting)

1. **Pure-Rust data catalog for v1.0** (no heavy DuckDB C++ native compile on Windows MSVC yet; keeps release builds fast and clean; DuckDB/Parquet OLAP stays optional Phase 4).
2. **Single backend binary (`pg-server.exe`)** embeds the optional `pg-engine` MT5 bridge runtime (`--bridge-port 19090`) to avoid multi-process SQLite WAL contention while keeping `pg-engine` cleanly unit-tested standalone.
3. **`pg-server` migrated to `axum` + `tokio`** for rock-solid concurrent HTTP/1.1 + WebSocket push (`/api/v1/ws/events`) + optional `--serve-ui` static serving of `ui/dist`.
4. **No fake data in live mode:** empty news calendar, zero trades, and disconnected bridge render honest fail-closed states (`unavailable` / `disconnected` / empty lists), never invented figures.
5. **Tauri v2 & Python ML/CUDA remain deferred** until post-v1.0 strategy research proves repeatable walk-forward edge.
