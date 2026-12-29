# ProtoGen — Agentic Workflow, Rules & Skills Blueprint

> **Goal:** Replace bloated generic plugin packs with a **lean, high-signal, ProtoGen-native agent operating system** tailored to **Rust + MQL5 + Forex/Metals Prop-Firm Trading + Antigravity IDE**.

---

## 1. Starter `AGENTS.md` (Place at `d:\Trading\protogen\AGENTS.md`)

```markdown
# ProtoGen — Project Agent Rules

## Identity
ProtoGen is a local-first, Rust-powered Forex & Metals Prop-Firm Operating System built for consistent, rule-compliant payouts (Phase 1 baseline: FundingPips Zero Instant Funding).

## Non-Negotiable Safety & Quant Invariants
1. **Exact Money & Floor Sizing:** Use `rust_decimal` for prices, lots, PnL, DD floors, and balances. Always FLOOR lot sizes to broker `volume_step`.
2. **UTC Internally, DST-Aware Sessions:** Convert MT5 broker timestamps per bar to UTC using explicit `MT5_SERVER_TZ`. Session logic uses IANA zones (`Europe/London`, `America/New_York`, `Asia/Tokyo`, `Etc/GMT-3`).
3. **Single Source of Truth:** Backtest, Paper/Demo, and Live MUST execute the same `pg-strategy`, `pg-risk`, and `pg-compliance` logic.
4. **Portfolio Currency Exposure:** Every entry check must compute net currency risk across all open positions before approving.
5. **Mandatory Broker SL & Persistence:** Every order carries a broker-side Stop-Loss. Persist `sod_equity`, `high_water_mark`, `trailing_locked`, `daily_profit_locked`, and `last_trade_date` atomically in SQLite.
6. **Fail-Closed:** Missing HTF data, stale ticks, wide spread, or DB failure blocks NEW entries (never exits).
7. **Out-of-Sample Honesty:** Never claim a strategy is viable without untouched walk-forward OOS metrics AFTER real spread, slippage, commission, and 3× Wednesday swap. Never expose live order execution tools to MCP/AI.

## Engineering Standards
- Workspace checks must pass before claiming done: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and UI `npm run lint && npm run build`.
- Write failing tests FIRST for risk, compliance, sizing, timezone, and money math (target ≥ 90% coverage on `pg-compliance`, `pg-risk`, `pg-engine`).
- Never hardcode secrets; never touch live/real prop accounts without explicit human confirmation.
- Keep modules focused (<400 lines typical) and avoid speculative abstractions.
```

---

## 2. Custom ProtoGen Skills (`.agents/skills/`)

Build only these **6 sharp, high-value skills** (lean & directly tied to making money safely):

| Skill Folder | Trigger / Purpose | Key Checklist It Enforces |
| :--- | :--- | :--- |
| `prop-rule-audit` | Adding/editing any prop-firm TOML or `pg-compliance` code | Floating vs. closed DD, trailing lock at initial, reset TZ DST, consistency denominator, daily profit lock, payout qualifying days, news window rules. |
| `forex-strategy-research` | Designing or evaluating any Forex/Metals strategy | Pair/session thesis, exact spread/slip/comm/3× Wed swap, strict walk-forward + purge/embargo, 1.5× cost stress test, **Instant-Funding Monte Carlo survival rate**, max losing streak vs. 5% DD. |
| `mt5-bridge-safety` | Editing `ProtoGenBridge.mq5` or `pg-mt5-bridge` | Non-blocking tick handling, per-bar broker→UTC conversion, magic-number isolation, `stops_level` validation, `TRADE_ACTION_SLTP` favorable-only ratchets, restart reconciliation, partial-fill/requote handling. |
| `rust-quant-tdd` | Writing Rust code in `pg-core`/`pg-risk`/`pg-backtest` | `rust_decimal` math, zero `unwrap()` in production paths, `thiserror` typed errors, property tests (`proptest`) for sizing/exposure/DD invariants, `clippy -D warnings`. |
| `protogen-ops-review` | Weekly/daily AI trading review via Antigravity + `pg-mcp` | Reads `ops/snapshots/*.json`, audits slippage drift, losing hours/pairs, currency concentration, consistency cap proximity, and outputs structured action items (never auto-executes!). |
| `operating-center-ui` | Building/updating React/Tauri Operating Center views | Strict TypeScript (zero `any`, zero `@ts-nocheck`), keyboard-friendly operator UX, traffic-light compliance escalation, exact instrument decimal formatting (2 metals, 3 JPY, 5 FX), ESLint clean. |

---

## 3. Recommended Local MCP Server (`pg-mcp`) Contract

Register `protogen-mcp` in Antigravity's MCP config (stdio transport — zero open ports, zero API keys!).

### Read-Only Operator Tools
- `pg_system_health` — bridge heartbeat, SQLite/DuckDB status, active accounts, news staleness
- `pg_list_accounts` — all prop/personal accounts + rule profile summaries
- `pg_account_compliance(account_id)` — SOD equity, HWM, trailing lock, daily/overall DD left, consistency %, qualifying days, daily profit lock
- `pg_currency_exposure(account_id)` — signed net risk % by currency (`USD`, `EUR`, `GBP`, `JPY`, `AUD`, `CAD`, `CHF`, `XAU`, `XAG`)
- `pg_trade_journal(account_id, days, symbol?, strategy?)` — fills, slippage (`intended - actual`), spread, commission, swap, R-multiple, session tag
- `pg_strategy_attribution(days, group_by)` — PnL/PF/expectancy grouped by `pair | currency | session | dow | strategy`
- `pg_news_calendar(hours_ahead)` — upcoming high-impact events mapped to affected pairs

### Research Tools (Sandboxed, No Live Orders)
- `pg_run_backtest(strategy_id, symbols, start, end, cost_mult)`
- `pg_run_walk_forward(strategy_id, symbols, train_days, test_days, purge_bars)`
- `pg_simulate_prop_survival(backtest_id, firm_profile_id, risk_pct)`
- `pg_export_daily_brief(account_id)` — refreshes `ops/snapshots/daily_brief.{json,md}`

### Hard Security Boundary
- **No tool** in `pg-mcp` may place, modify, or close broker orders, disable `RiskGuard`, or edit prop-firm limits.

---

## 4. Day-1 Development Workflow

1. **Design** (1 page in `docs/`) → **Failing Tests** (`cargo test` / `proptest`) → **Implement** → **Clippy/Lint/Build Gate** → **Paper Verify on MT5 Demo**.
2. Keep a single **strategy promotion gate** in code: a strategy can only enter `DEMO_APPROVED` after passing walk-forward OOS, 1.5× cost stress, Instant-Funding survival simulation, and correlation check against existing portfolio strategies.
3. Run `/protogen-ops-review` weekly in Antigravity against `ops/snapshots/` to evolve the portfolio using evidence, not gut feel.
