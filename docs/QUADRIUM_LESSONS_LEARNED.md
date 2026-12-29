# Lessons Learned from Quadrium (Port vs. Never Repeat)

> Distilled directly from the independent audits of `d:\Trading\quadrium` (up through commit `06d6455` + post-audit fixes). Keep this doc open while building ProtoGen so you never pay twice for the same bugs.

---

## 1. What Is Worth Porting Conceptually from Quadrium

| Concept | Quadrium Reference | How to Upgrade in ProtoGen |
| :--- | :--- | :--- |
| Multi-account prop-firm profiles (TOML) | `config/prop_firms/fundingpips_zero_25k.toml`, `maven_2step_25k.toml`, `ftmo.toml` | Extend with `max_daily_profit_lock_pct`, `news_buffer_minutes`, `max_currency_exposure_pct`, `min_day_profit_pct`, and payout-cycle tracking. |
| Magic-number isolation per session | `session_magic()` in `live_trading_engine.py` | Keep deterministic magic numbers scoped to `(account_id, strategy_id, symbol)` so multiple strategies never fight over positions. |
| Broker-side mandatory SL + floor lot sizing | `position_sizing.py` | Move to `rust_decimal` + live MT5 `tick_value`/`tick_size` in account currency + currency-exposure check. |
| Signal-Only / Demo / Live explicit modes | `ChallengeAccount.execution_mode` | Add explicit `mt5_login`/`mt5_server` binding AND `trade_mode == DEMO` hard interlock inside the bridge EA itself. |
| News blackout filter w/ recurring NFP | `news_filter.py` | Upgrade from USD-only to **all major currencies** (`USD, EUR, GBP, JPY, AUD, CAD, CHF`), filtering only affected pairs. |
| Consistency & qualifying-day tracking | `consistency_tracker.py` | Add **Daily Profit Lock** + payout planner UI directly tied to `max_day_share_pct`. |

---

## 2. Mistakes in Quadrium — NEVER Repeat in ProtoGen

| Quadrium Failure Mode | Root Cause | ProtoGen Prevention by Construction |
| :--- | :--- | :--- |
| **Benchmark vs. live timezone mismatch** (`AUD-C1`, `AUD-C4`) | Benchmark used raw broker server time (UTC+2/+3); live used single live tick offset (broke DST + weekends) | Explicit `MT5_SERVER_TZ` converted **per bar** to UTC inside `pg-mt5-bridge`. Refuse to run sessions/backtests on tz-naive timestamps. |
| **Train/serve & backtest/live skew** (`AUD-C3`, `AUD-H9`) | Separate code paths for Trainer (`PropFirmTradingEnv`), Backtest (`QuadriumTradingEnv`), and Live (`FeatureService`) | Single Rust `Strategy` + `RiskGuard` + `PropCompliance` codebase executed identically across Backtest, Demo, and Live. |
| **Drawdown tracker amnesia on restart** (`AUD-C2`) | `sod_equity`/`high_water_mark`/`last_trade_date` lived in memory, never written back to SQLite | Atomic SQLite persistence on every update + broker-deal reconciliation on startup before any trading tick executes. |
| **Inconsistent metric math across modules** (`AUD-H2`, `AUD-H3`) | `accounts.py`, `risk_engine.py`, `consistency_tracker.py`, and `risk_guard.py` each implemented their own DD/consistency formulas | **One** `pg-compliance` crate. UI, API, backtester, and live engine all call the exact same functions. |
| **Misleading `risk_usd` on Signal Tickets** (`AUD-C5`) | Reported `equity * risk_pct` instead of actual risk of floored/capped/zero `lot_size` | `SignalTicket::risk_usd` is ALWAYS derived from `final_lot_size * loss_per_lot` (`0.00` when `lot_size == 0`). |
| **Restart closing winning trades / memory-only trailing SL** (`AUD-C6`) | `MomentumAgent` had no `sync_from_position()`; SL ratchets never sent `TRADE_ACTION_SLTP` | Bridge EA reports open broker positions with SL/TP/comment/magic; engine hydrates strategy state AND pushes favorable SL modifications straight to MT5. |
| **Overly loose strategy promotion badges** (`AUD-H7`) | Granted `validated_demo` on `oos_pf >= 1.2` or in-sample `pf >= 1.15` without sample size, swap, or DD gates | Hard programmatic promotion gate: ≥150 OOS trades, IS PF > 1.0, OOS PF ≥ 1.25, 1.5× cost stress PF > 1.05, swap modeled, DD within prop buffer. |
| **Missing swap/commission/cost realism** | `momentum_xauusd_h1` omitted overnight swap; `BacktestEngine` dropped final open trade; `get_history` ignored comm/swap | Mandatory cost struct (dynamic/session spread, slippage, commission RT, swap long/short w/ 3× Wed) + force-close ledger at end of every backtest. |
| **Single-asset tunnel vision** | XAUUSD-only assumptions (`$0.25` hardcoded buffer, `deviation=20`, no currency-exposure matrix) | All distances in **ATR / pips / ticks**, all sizing from live broker specs, and mandatory multi-pair currency-exposure netting. |
| **Premature RL complexity** | Built PPO/SAC + 166 MB MLflow DB before validating simple rule-based baselines OOS | **Rule/statistical baselines first.** Only invest in LightGBM/ONNX/ML once a clean Forex portfolio already produces verified OOS returns. |
| **API/MT5 thread-safety & semaphore bugs** (`AUD-H4`, `AUD-H6`) | Unsynchronized `mt5.*` calls across threads; semaphore released before job ran; 1 Hz unconditional SQLite writes | Dedicated single-owner MT5 bridge actor/channel, bounded job workers, change-only DB writes + heartbeat throttling. |
| **Repo & CI rot** | 26 loose patch scripts, 421 ruff errors, 25 ESLint errors, 5 `@ts-nocheck` pages, auth off breaking UI | Enforce `cargo clippy -D warnings`, `cargo test`, `npm run lint`, and `npm run build` in CI from commit #1. |
