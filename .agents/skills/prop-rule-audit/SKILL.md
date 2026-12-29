---
name: prop-rule-audit
description: Use when adding, editing, or reviewing any prop-firm TOML profile (e.g., FundingPips Zero, FTMO, Maven) or code inside `pg-compliance`.
---

# Prop-Firm Rule Audit

## When to Trigger
- Editing any file under `config/prop_firms/*.toml`
- Modifying `crates/pg-compliance` or account-state persistence schemas
- Adding payout calculations, reset clocks, or news-blackout windows

## Mandatory Verification Checklist
1. **Daily Loss Limit:**
   - Verified as floating + closed equity (never closed-only unless the firm explicitly states so).
   - Reset timezone uses exact IANA zone (e.g., `Etc/GMT-3` for `00:00 UTC+3` with no DST shift; never hardcoded offsets for DST-observing zones).
   - Entry hard-stop buffer sits safely inside firm breach limit (baseline: 2.0% entry halt vs. 3.0% limit).
   - Optional emergency flatten threshold leaves slippage room (baseline: 2.6% vs. 3.0%).
2. **Overall Max Loss / Trailing Drawdown:**
   - High-water mark tracks true peak (floating + closed equity) and persists across restarts.
   - Trailing lock behavior verified: once profit reaches `max_overall_loss`, floor locks permanently at `initial_balance` and never moves down or back above initial.
   - Risk scaling threshold (half risk at 2.5% DD used) and hard halt (4.0% DD used) enforced before new entries.
3. **Consistency Cap & Daily Profit Lock:**
   - Denominator verified against firm rules (`max_day_share_pct` of total payout-window profit).
   - Dynamic Daily Profit Lock computes remaining allowed profit for the current reset day so a single outsized win cannot trap the account behind an inflated profit denominator.
   - Edge cases tested: zero profit, negative day, profit already exceeding target, best day already above cap.
4. **Qualifying Profitable Days:**
   - Threshold percentage and minimum dollar profit verified (`>= 0.25%` / `$62.50` on `$25K`).
   - Days attributed to the firm's reset timezone date, not UTC midnight.
5. **News Restriction Window:**
   - Currency-aware mapping: e.g., `GBP` news blocks `GBPUSD`, `EURGBP`, `GBPJPY`, NOT `AUDUSD`.
   - Configurable buffer around event (default `+-10` min around firm window).
   - Unknown/stale news calendar status fails closed for new entries.
6. **Single Source of Truth:**
   - All compliance calculations live exclusively in `pg-compliance` and use `rust_decimal::Decimal`.
   - Unit and `proptest` invariants pass with zero floating-point drift.
