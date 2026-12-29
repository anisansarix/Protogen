---
name: protogen-ops-review
description: Use when performing daily or weekly AI trading operations reviews against `ops/snapshots/` or `pg-mcp` read-only tools in Antigravity.
---

# ProtoGen Ops Review

## When to Trigger
- Daily EOD or weekly portfolio review
- Investigating slippage drift, unexpected drawdown, consistency pressure, or underperforming pairs/sessions

## Review Workflow (Strictly Read-Only)
1. **Load Facts First:**
   - Read latest `ops/snapshots/daily_brief.json`, `trade_journal_30d.json`, and `strategy_health.json` (or query `pg-mcp` read-only tools once available).
   - Verify snapshot timestamp freshness and MT5 Bridge health before drawing conclusions.
2. **Compliance & Survival Audit:**
   - Daily DD buffer used vs. 2.0% entry halt / 3.0% firm limit.
   - Overall trailing DD used, `high_water_mark`, and `trailing_locked` status.
   - Consistency % (`best_day / total_profit`) and qualifying days progress (`/7 >= 0.25%`).
   - Daily Profit Lock status and remaining room for the current `Etc/GMT-3` day.
3. **Execution Quality & Slippage Audit:**
   - Compare `intended_entry` vs. `actual_fill` slippage and spread at entry by pair and session.
   - Flag abnormal commission/swap drag (especially Wednesday 3x swap holds).
4. **Portfolio Attribution & Concentration:**
   - Group performance by `pair`, `currency`, `session` (Tokyo/London/NY), `dow`, and `strategy`.
   - Inspect live and historical net currency exposure concentration (watch correlated USD legs across `EURUSD`, `GBPUSD`, `XAUUSD`).
5. **Actionable Output (Never Auto-Execute):**
   - Produce concise bulleted findings backed by exact numbers.
   - Separate **Immediate Safety Risks**, **Execution/Cost Anomalies**, and **Research Hypotheses**.
   - Never modify live limits, place orders, or bypass `RiskGuard` — human operator approves all config/strategy changes.
