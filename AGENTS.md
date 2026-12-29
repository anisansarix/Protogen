# ProtoGen — Project Agent Rules

## Identity
ProtoGen is a local-first, Rust-powered Forex & Metals Prop-Firm Operating System built for consistent, rule-compliant payouts (Phase 1 baseline: FundingPips Zero Instant Funding $25K).

## Environment & Architecture Decisions
- **OS / Hardware:** Windows 11, AMD Ryzen 7 (6000-series), 16GB DDR5 RAM, RTX 3050 Laptop (4GB VRAM). Do NOT install CUDA unless explicitly needed in Phase 4.
- **Reference Project:** `d:\Trading\quadrium` is strictly read-only reference only. Never copy its legacy bugs or single-asset XAUUSD assumptions.
- **Operating Center UI:** Localhost browser UI first (`ui/` React + TypeScript + Vite + Tailwind); Tauri v2 desktop wrapper is deferred as an optional Phase 3 step.
- **MT5 Bridge IPC:** Length/newline-framed JSON over raw local TCP on `127.0.0.1` between `mql5/ProtoGenBridge.mq5` and `crates/pg-mt5-bridge` (native MQL5 sockets, zero DLLs).
- **AI Layer (Zero Gemini API):** Antigravity + Antigravity IDE communicating through local stdio MCP server `pg-mcp` + structured JSON/Markdown snapshots in `ops/snapshots/`.

## Non-Negotiable Safety & Quant Invariants
1. **Exact Money & Floor Sizing:** Use `rust_decimal::Decimal` for prices, lots, PnL, commissions, swaps, balances, risk percentages, and drawdown floors. Always **FLOOR** lot sizes to broker `volume_step`. Derive `SignalTicket::risk_usd` strictly from `final_lot_size * loss_per_lot` (`0.00` when zero).
2. **UTC Internally, DST-Aware Sessions:** Convert MT5 broker timestamps per bar to UTC using explicit `MT5_SERVER_TZ`. Session and reset logic uses IANA zones (`Europe/London`, `America/New_York`, `Asia/Tokyo`, `Etc/GMT-3`). Refuse tz-naive timestamps.
3. **Single Source of Truth:** Backtest, Paper/Demo, and Live MUST execute the exact same `pg-strategy`, `pg-risk`, and `pg-compliance` logic. Never duplicate DD or consistency math outside `pg-compliance`.
4. **Portfolio Currency Exposure:** Every entry check must decompose open + pending positions into signed base/quote currency risk units across `USD`, `EUR`, `GBP`, `JPY`, `AUD`, `CAD`, `CHF`, `NZD`, `XAU`, `XAG` and enforce per-currency and total open-risk caps before approving.
5. **Mandatory Broker SL & Persistence:** Every order carries a broker-side Stop-Loss. Persist `sod_equity`, `high_water_mark`, `trailing_locked`, `daily_profit_locked`, and `last_trade_date` atomically in SQLite on every transition. Reconcile live broker state before evaluating any bar on restart.
6. **Fail-Closed Safety:** Missing HTF data, stale ticks, wide spread, unknown news calendar status, or DB errors block **NEW entries** (never exits).
7. **Out-of-Sample Honesty & MCP Boundary:** Never claim a strategy is viable without untouched walk-forward OOS metrics AFTER real spread, slippage, commission, and 3x Wednesday swap. Never expose live order placement, modification, closing, or limit-editing tools in `pg-mcp`.

## Engineering Standards
- Workspace checks must pass before claiming done (once Rust/MSVC toolchain is installed):
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - UI (when present): `npm run lint && npm run build`
- Write failing unit and property (`proptest`) tests FIRST for risk, compliance, sizing, timezone, and money math (target >= 90% coverage on `pg-compliance`, `pg-risk`, `pg-engine`).
- Zero `unwrap()`, `expect()`, or `panic!()` in production library code paths; use `thiserror` typed errors.
- Never hardcode secrets; never touch live/real prop accounts without explicit human confirmation.
- Keep modules focused (<400 lines typical) and avoid speculative abstractions.
