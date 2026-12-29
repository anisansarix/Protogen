---
name: forex-strategy-research
description: Use when designing, implementing, backtesting, or evaluating any Forex or Metals trading strategy in `pg-strategy`, `pg-backtest`, or `research/`.
---

# Forex & Metals Strategy Research

## When to Trigger
- Proposing or coding a new strategy or indicator
- Running backtests, walk-forward analyses, or parameter sweeps
- Promoting or reviewing a strategy for `DEMO_APPROVED`

## Mandatory Validation Checklist
1. **Explicit Thesis & Regime Fit:**
   - Define target instruments (Tier 1 FX majors, Tier 2 crosses, Tier 3 metals), active IANA session window, entry/exit mechanics, and why it fits Instant Funding math (target 45%-60% win rate, 1.3R-2.0R payoff, low losing-streak clustering).
2. **Realistic Cost Model (Never Optional):**
   - Session-aware dynamic Bid/Ask spread (including rollover widening).
   - Adverse slippage model on entries, stops, and gap fills.
   - Round-trip commission in account currency.
   - Overnight swap long/short including **3x Wednesday swap**.
   - Force-close any open positions into the ledger at backtest end (never drop open trades).
3. **Strict Out-of-Sample Protocol:**
   - Chronological train/test walk-forward splits with explicit purge/embargo bars between windows.
   - Zero lookahead bias; HTF bars only visible once fully closed in UTC.
   - Same `pg-strategy`, `pg-risk`, and `pg-compliance` crates invoked as live execution.
4. **Cost Stress & Prop-Firm Survival:**
   - Re-run OOS at `1.5x` spread/slippage/commission cost stress.
   - Run Monte Carlo **Instant-Funding Survival Simulation** estimating probability of reaching payout vs. breaching the 5% trailing DD or 3% daily loss limit.
   - Measure worst losing streak relative to the 5% trailing DD budget at `0.25%` risk per trade.
5. **Hard Promotion Gate (`DEMO_APPROVED`):**
   - Minimum `>= 150` untouched OOS trades across `>= 3` FX pairs (unless explicitly pair-specific with justified sample).
   - In-sample PF `> 1.0`, OOS PF `>= 1.25`, `1.5x` cost-stress PF `> 1.05`.
   - Max trailing DD at live risk pct `<= 3.0%` (buffer inside 5.0% limit).
   - Correlation check against existing portfolio strategies.
