# ProtoGen — Architecture & Technical Blueprint

> **Purpose:** Personal, local-first **Forex & Metals Prop-Firm Operating System** engineered for **consistent, rule-compliant payouts** (starting with Instant Funding rules like FundingPips Zero).  
> **Reference Project:** `d:\Trading\quadrium` (concepts ported cleanly; legacy single-asset/XAUUSD mistakes avoided).

---

## 1. Hardware & Environment Constraints

| Component | Spec | Design Impact |
| :--- | :--- | :--- |
| OS | Windows 11 | Native MT5 terminal compatibility; Tauri v2 + WebView2 runs cleanly. |
| CPU / RAM | AMD Ryzen 7 (6000-series) / 16GB DDR5 | Rust + React/Tauri keeps idle RAM tiny (~100–250 MB vs. heavy Python stacks). |
| GPU | RTX 3050 Laptop (4GB VRAM) | **Do NOT install CUDA on Day 1.** Rule-based, statistical, and LightGBM/XGBoost Forex models run faster on CPU with zero VRAM issues. Install CUDA only when testing neural nets/sequence models. |
| AI Dev & Ops | Antigravity + Antigravity IDE (**no Gemini API**) | Use a **local MCP server + structured JSON/Markdown Ops Snapshots** (no paid LLM API keys embedded in ProtoGen). |
| Broker / Testing | MetaTrader 5 (Demo matching real prop-firm specs) | Dedicated **MQL5 Bridge EA** over local TCP/WebSocket (no Python GIL in live execution!). |

---

## 2. Recommended Technology Stack (Pragmatic Rust-First)

| Layer | Choice | Why This Choice |
| :--- | :--- | :--- |
| **Core Engine & API** | **Rust** (`tokio`, `axum`, `serde`, `tracing`, `chrono-tz`, `sqlx`) | Zero GIL, deterministic decimal/money math (`rust_decimal`), fearless concurrency across 10–20 Forex pairs + Metals, low memory footprint, compile-time safety for risk/compliance rules. |
| **MT5 Execution Bridge** | **MQL5 Bridge EA** (`protogen-bridge.mq5`) + local TCP/JSON-RPC (or WebSocket on `127.0.0.1`) | Eliminates Python/MetaTrader5 single-threaded IPC hacks. Gives real-time Bid/Ask ticks, exact broker `symbol_info` (contract size, tick value, stops level, swaps, server TZ), `TRADE_ACTION_SLTP` trailing, and guaranteed order reconciliation. |
| **Operating Center UI** | **React 19 + TypeScript + Vite + Tailwind + shadcn/ui** (wrapped in **Tauri v2** desktop shell or localhost browser) | Reuses your UI familiarity from Quadrium; Tauri gives a fast native Windows desktop Operating Center (~15 MB binary, system tray, native alerts). |
| **OLTP State DB** | **SQLite** (WAL mode, `foreign_keys=ON`, `sqlx` migrations) | Accounts, prop rules, trades, daily SOD equity/HWM state, orders, strategy deployments, audit log, alert history. |
| **OLAP Research DB** | **DuckDB** + **Parquet** | Millions of M1/M5/M15/H1 Forex & Metals bars, tick-spread history, backtest ledgers, session/currency attribution queries. |
| **Backtester** | **Rust event-driven backtester** sharing the exact same `Strategy` + `RiskGuard` + `PropCompliance` crates as live! | **Zero train/serve skew and zero backtest/live parity drift.** 5 years of M15 multi-pair backtests finish in milliseconds. |
| **AI Bridge (No API)** | **Rust MCP Server (`protogen-mcp`) + `ops/snapshots/`** | Exposes read-only diagnostics, trade journals, attribution reports, and backtest triggers directly to Antigravity IDE/chat. |
| **Optional ML Lab** | **Isolated Python (`uv`) worker** (Phase 4+, optional) | Only add when building LightGBM/XGBoost/Optuna/PyTorch research. Reads Parquet, outputs ONNX (`ort` crate runs ONNX directly inside Rust live engine!). |

---

## 3. Workspace Layout (`d:\Trading\protogen`)

```text
protogen/
├── AGENTS.md                        # ProtoGen-specific agent rules (lean, quant-first)
├── .agents/
│   └── skills/                      # Custom ProtoGen skills (strategy-audit, prop-check, etc.)
├── Cargo.toml                       # Rust workspace root
├── crates/
│   ├── pg-core/                     # Domain types, Decimal money, symbols, DST/UTC clock, configs
│   ├── pg-compliance/               # Prop-firm rule engine (FundingPips Zero, trailing lock, consistency, news)
│   ├── pg-risk/                     # Position sizing, currency-exposure net matrix, RiskGuard gates
│   ├── pg-data/                     # Parquet/DuckDB bar store, data quality validator, spread tracker
│   ├── pg-strategy/                 # Unified Strategy trait + multi-pair Forex/Metals strategies
│   ├── pg-backtest/                 # Event-driven multi-asset simulator (exact spread/slip/comm/3x swap)
│   ├── pg-mt5-bridge/               # Local loopback TCP protocol talking to ProtoGenBridge.mq5
│   ├── pg-nt8-bridge/               # Local loopback TCP protocol talking to ProtoGenNt8Bridge.cs
│   ├── pg-engine/                   # Live orchestrator (multi-account, magic/tag isolation, crash recovery)
│   ├── pg-server/                   # Axum HTTP + WebSocket API + SQLite WAL state persistence
│   └── pg-mcp/                      # Read-only stdio MCP server (pg_* tools) + ops snapshot exporter
├── mql5/
│   └── ProtoGenBridge.mq5           # Thin, audited MT5 EA (ticks, specs, order send/modify/close, history)
├── ninjatrader/
│   └── ProtoGenNt8Bridge.cs         # Zero-DLL NinjaTrader 8 AddOn (SIM interlock, OCO brackets, 16:45 ET flat)
├── ui/                              # React + TypeScript + Vite + Tailwind Operating Center (Tauri v2 optional)
├── config/
│   ├── instruments/                 # Forex majors/minors + XAUUSD/XAGUSD templates
│   ├── prop_firms/                  # fundingpips_zero_25k.toml, maven_2step.toml, ftmo.toml, etc.
│   ├── sessions/                    # DST-aware Tokyo/London/NY/Rollover definitions
│   └── news/                        # High-impact calendar JSON (USD/EUR/GBP/JPY/AUD/CAD/CHF)
├── data/                            # Gitignored: protogen.db, analytics.duckdb, raw/, processed/
├── ops/                             # Gitignored runtime: snapshots/ for Antigravity, logs/, backups/
├── research/                        # Optional Phase 4 Python/uv workspace (LightGBM, Optuna, ONNX export)
└── docs/
    ├── ARCHITECTURE.md
    ├── PROP_OPERATIONS_SPEC.md
    ├── STRATEGY_VALIDATION_PROTOCOL.md
    └── CHANGELOG.md
```

---

## 4. Core Architectural Invariants (Non-Negotiable)

1. **One Strategy, One Risk Engine, Three Clocks:** Backtest, Paper/Demo, and Live call the **exact same `pg-strategy`, `pg-risk`, and `pg-compliance` crates** — only the clock and broker adapter change.
2. **UTC Internally, Always:** MT5 server time (often EET/EEST) is converted **per bar** to UTC via explicit `MT5_SERVER_TZ` (`chrono-tz`) inside `pg-mt5-bridge`. Sessions use `Europe/London`, `America/New_York`, and `Asia/Tokyo` DST rules — never hardcoded UTC offsets.
3. **Decimal Money & Floor Sizing:** Prices, lots, PnL, commissions, swaps, and drawdown floors use `rust_decimal`. Lot sizing **always floors** to `volume_step` and validates live `tick_value`/`tick_size`/`stops_level`.
4. **Portfolio Currency Exposure Before Every Entry:** No trade can open without checking **net currency exposure** (e.g., `EURUSD + GBPUSD + XAUUSD` all share USD legs!).
5. **Broker-Side Protection Always:** Every entry carries a mandatory broker-side Stop-Loss; trailing/breakeven ratchets send `SLTP` updates directly to MT5; restarts **reconcile live broker state first** before evaluating any bar.
6. **Persistent State Across Restarts:** `sod_equity`, `high_water_mark`, `trailing_locked`, `last_trade_date`, `daily_profit_locked`, and open position intents persist atomically in SQLite on every transition.
7. **Fail-Closed Safety:** Missing H1/HTF data, stale ticks, wide spread, unknown news calendar status, or DB errors **block new entries** (never exits).

---

## 5. ProtoGen ↔ Antigravity AI Layer (Zero Gemini API)

Since you have **Antigravity + IDE** (no Gemini API), ProtoGen treats Antigravity as an **external Quant Co-Pilot & Auditor**:

- **Push (Snapshots):** After every trading day / session close (or on anomaly), `pg-mcp` writes concise, structured JSON + Markdown files to `ops/snapshots/`:
  - `daily_brief.json` — equity, SOD, HWM, DD room, consistency %, qualifying days, open exposure, upcoming news
  - `trade_journal_30d.json` — fills, intended vs. actual slippage, spread at entry, commission, swap, R-multiples, session tags
  - `strategy_health.json` — live vs. expected OOS expectancy, rolling win rate, drawdown drift, anomaly alerts
- **Pull (Local MCP Server `protogen-mcp`):** Register `protogen-mcp` in Antigravity so you can ask *"How are my FundingPips accounts doing?"* or *"Audit why EURUSD underperformed in London last week"* with real live data:
  - Read-only tools: `list_accounts`, `get_account_compliance`, `get_currency_exposure`, `get_journal`, `get_news_blackouts`, `get_strategy_metrics`, `get_system_health`
  - Safe research tools: `run_backtest`, `run_walk_forward`, `compare_strategies`, `generate_ops_brief`
  - **NO live order placement tool exposed to AI.** AI proposes config/strategy changes; you approve and apply them in the Operating Center.

---

## 6. Phased Build Roadmap

| Phase | Deliverable | Exit Gate |
| :--- | :--- | :--- |
| **Phase 0 — Skeleton** | Cargo workspace, `pg-core`, `pg-compliance` (FundingPips Zero rules), `pg-risk` (sizing + currency exposure), SQLite migrations, `AGENTS.md` + custom skills | `cargo test` green; 100% deterministic math tests |
| **Phase 1 — MT5 Bridge & Data** | `ProtoGenBridge.mq5` + `pg-mt5-bridge` + `pg-data` (Parquet/DuckDB multi-pair UTC bar store + data validator) | Live demo ticks, exact broker specs, historical multi-pair UTC fetch verified |
| **Phase 2 — Backtester & First Forex Strategies** | `pg-backtest` (spread, slippage, comm, 3× Wed swap, gap fills, intrabar DD) + 2–3 clean Forex strategies (e.g., London Session Breakout/Pullback, NY Overlap Trend, Asian Mean-Reversion on majors) | Walk-forward OOS passes across ≥3 Forex pairs (≥150 trades, PF ≥ 1.25 after 1.5× cost stress) |
| **Phase 3 — Operating Center & Demo Execution** | `pg-server` + `pg-engine` + React/Tauri Operating Center (Account Command, Exposure Matrix, Consistency/Payout Tracker, Signal Desk, Live MT5 Demo, Alerts) | 4–8 weeks clean MT5 Demo parity mimicking FundingPips Zero rules |
| **Phase 4 — Antigravity MCP & Optional ML Lab** | `protogen-mcp` registered in Antigravity + automated daily brief + optional Python/ONNX LightGBM regime filter | Verified measurable OOS improvement before allocating live capital |
