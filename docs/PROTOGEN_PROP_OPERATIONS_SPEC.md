# ProtoGen — Prop-Firm Operations & Trading Spec

> **Core Mission:** Generate consistent, repeatable payouts from prop-firm accounts — **focused primarily on Forex majors/crosses (plus selective Metals diversification)** — without ever violating a firm rule.  
> **Phase 1 Target Profile:** Instant Funding (baseline: **FundingPips Zero $25K** — *always verify live firm FAQ/terms before trading real capital*).

---

## 1. FundingPips Zero ($25K) Rule Engine Baseline

| Rule | Baseline Value | ProtoGen Automated Guard |
| :--- | :--- | :--- |
| Daily Loss Limit | **3.0%** ($750), floating + closed, resets `00:00 UTC+3` (`Etc/GMT-3`) | **Hard stop new entries at 2.0%** (67% buffer); optional **emergency flatten at 2.6%** to absorb slippage. |
| Max Overall Loss | **5.0%** ($1,250) **trailing**, **locks at initial balance ($25,000)** once profit ≥ $1,250 | Track true high-water mark (floating + closed) across restarts; scale risk down automatically (half risk) at 2.5% DD used; hard halt at 4.0% DD used. |
| Consistency Rule | **15% max best-day share** of total profit | **Daily Profit Lock:** dynamically compute `max_allowed_day_pnl` so no single lucky day blows the consistency denominator and forces extra grinding! |
| Profitable Days | **7 qualifying days** (≥ **0.25%** / $62.50 profit each) per payout window | Operating Center tracks qualifying day counter and highlights days near +0.25%. |
| News Restriction | Restricted window around high-impact events (e.g., ±5 min NFP/CPI/FOMC/ECB/BOE/BOJ) | **Currency-aware blackout:** block only affected pairs (e.g., `GBP` news blocks `GBPUSD`/`EURGBP`/`GBPJPY`, not `AUDUSD`!), configurable buffer (default ±10 min). |
| Lot / Leverage | High FX leverage (e.g., 1:30–1:100 on FX vs lower on metals) | Leverage used **only** for margin efficiency — never to over-risk. Risk per trade is strictly DD-budgeted (**0.20%–0.35%**). |

> **Why Daily Profit Lock + Consistency Matters:**  
> Suppose you want a clean $1,500 payout (6% gain on $25K) under a 15% consistency cap. Your single best day must stay **≤ $225 (0.90%)**. Without a daily profit lock, one +2.0% ($500) day forces you to earn **$3,333 total profit** just to become payout-eligible! **Capping upside on Instant accounts saves time and lowers blowout risk.**

---

## 2. Forex & Metals Risk Model (Portfolio-First)

### 2.1 Position Sizing (Exact Broker Spec)
```text
risk_usd      = effective_equity * risk_pct   # e.g., 0.0025 (0.25% = $62.50 on $25K)
# Scale down dynamically: 0.5x risk when daily_loss_used > 1.2% OR overall_dd_used > 2.5%
loss_per_lot  = (sl_distance / tick_size) * tick_value  # exact live MT5 symbol_info in account currency!
lot_size      = floor_to_step(min(risk_usd / loss_per_lot, max_lot_cap), volume_step)
if lot_size < volume_min: SKIP_TRADE
```

### 2.2 Currency-Exposure Correlation Guard (Critical for Forex!)
A single `LONG EURUSD` + `LONG GBPUSD` + `LONG XAUUSD` trade looks like "3 diversified trades" — in reality it is **3× SHORT USD**!
- Decompose every open + pending position into signed base/quote currency risk units (`R` at stop-loss):
  - `LONG EURUSD (0.25% risk)` → `+0.25% EUR`, `-0.25% USD`
  - `LONG GBPUSD (0.25% risk)` → `+0.25% GBP`, `-0.25% USD`
  - Total USD exposure = **`-0.50% USD`**!
- **Default Portfolio Caps (configurable per account):**
  - Max single-trade risk: **0.25%–0.35%**
  - Max net risk per single currency (`USD`, `EUR`, `GBP`, `JPY`, `AUD`, `CAD`, `CHF`, `XAU`, `XAG`): **0.50%–0.75%**
  - Max total open risk across all pairs: **1.00%**
  - Max open positions per account: **2–3** (never hedge-spamming correlated pairs)

### 2.3 Initial Instrument Universe (Phase 1–2)
Start **focused** on tight-spread, high-liquidity instruments where prop-firm spreads & swaps behave cleanly:
1. **Tier 1 (Core FX Majors — tightest spreads):** `EURUSD`, `GBPUSD`, `USDJPY`, `USDCAD`, `AUDUSD`, `USDCHF`
2. **Tier 2 (High-Value Crosses — diversify away from USD):** `EURGBP`, `EURJPY`, `GBPJPY`, `AUDNZD`
3. **Tier 3 (Metals — capped allocation, wider SL/news sensitivity):** `XAUUSD` (max 1 trade/day, reduced risk factor `0.75×` if high ATR)

---

## 3. Strategy Selection Principles for Consistent Instant-Funding Returns

Avoid moonshot / low-win-rate strategies (30% win rate, 10-loss streaks kill a 5% trailing DD fast!). Target strategies that fit Instant Funding math:
- **Target Metrics (Out-of-Sample, after real spread + slippage + commission + 3× Wed swap):**
  - Win rate: **45%–60%** with **1.3R–2.0R** average payoff (low losing-streak clustering)
  - Profit Factor: **≥ 1.25** (and **> 1.05** at 1.5× cost stress)
  - Max Trailing DD at 0.25% risk: **≤ 3.0%** (safe margin below 5% limit)
  - Trade frequency: **4–10 quality trades/week across the FX basket** (smooths qualifying days and beats the 15% consistency cap naturally!)
  - EOD flat preferred (avoids negative carry & triple Wednesday swap drag)
- **Recommended Phase 2 Strategy Families to Test (via Walk-Forward):**
  1. **London Session Structure / Pullback Continuation** (FX majors, H1 bias + M15 entry)
  2. **Asian-Range Liquidity Sweep & Reclaim** (`EURUSD`, `GBPUSD`, `USDCHF`, `EURGBP`)
  3. **Volatility-Adjusted Trend Breakout (Intraday EOD flat)** (`USDJPY`, `GBPJPY`, `XAUUSD`)
  4. **Mean-Reversion Range Fade (Low-ADX Asian/Late-NY)** (`EURGBP`, `AUDNZD`) — low correlation to breakout strategies!

---

## 4. Operating Center UI (Not Just a Dashboard!)

Your UI is where you **operate your prop-firm business every day**. Six focused views:

| View | What You Do Here |
| :--- | :--- |
| **1. Command Center (Home)** | All active prop accounts at a glance: Traffic-light compliance (Daily DD, Trailing DD + lock status, Consistency %, Qualifying Days `/7`, Profit Lock status), Live Currency Exposure Heatmap (`USD/EUR/GBP/JPY/XAU`), Today's High-Impact News Strip, and Action Queue (pending signals / alerts). |
| **2. Signal & Execution Desk** | Actionable multi-pair tickets (`pair`, `direction`, `entry`, `SL`, `TP`, `R:R`, `exact lots`, `actual $ risk`, `currency exposure delta`, `consistency impact preview`, `news status`). Supports **1-click Manual Log**, **MT5 Demo Auto**, or **Skip w/ Reason**. |
| **3. Accounts & Payout Planner** | Manage multiple firms/accounts (Instant, 1-Step, 2-Step). Payout eligibility calculator (*"You need +$X more profit across Y qualifying days to keep best day ≤ 15%"*). Daily profit lock toggle. Account reset/phase upgrade history. |
| **4. Portfolio & Attribution** | Breakdown by **pair**, **currency**, **session** (Tokyo/London/NY), **day of week**, **strategy**, and **execution mode**. Live **slippage & spread audit** (intended vs. broker fill). |
| **5. Quant Lab (Backtest & Walk-Forward)** | Run multi-pair Rust backtests, inspect IS vs. OOS vs. Cost-Stress metrics, check Monte Carlo **Instant-Funding Survival Probability** (chance of hitting payout vs. trailing breach), and promote/demote strategies using strict automated gates. |
| **6. Ops, Bridge & AI Briefs** | MT5 Bridge EA heartbeat, terminal specs diff, live news calendar editor (w/ staleness warning), alert channels (Discord/Telegram), kill switch (per-account or global), and **1-click Export Brief for Antigravity**. |

### Daily Operator Workflow (15 Minutes/Day)
- **Pre-London (5 min):** Open Command Center → verify MT5 Bridge green → review SOD equity reset, DD room, currency news blackouts, and daily profit target cap.
- **During Session (Hands-off / Ticket Review):** Alerts push to Discord/Telegram/UI; auto-demo executes or you approve manual tickets directly from Signal Desk. Daily Profit Lock automatically pauses entries if cap is reached.
- **End-of-Day (5 min):** Review fills vs. intended slippage, check Qualifying Day status, click **Export Daily Brief** → paste/ask Antigravity via MCP for anomalies or weekly attribution insights.
