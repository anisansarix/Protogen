# ProtoGen Adaptation Design: Lucid Trading (CME Futures)

**Date:** 2026-12-30
**Status:** Complete — builder-checked, awaiting final approval before planning
**Base commit:** `main` @ `c83bbb5` (tag `v1.0.0` @ `2504649`)
**Target feature branch:** `feat/lucid-futures` (created after design approval)

---

## 1. Intent & Why

Adapt ProtoGen (`d:\Trading\Protogen`) from **FundingPips Zero $25K** (Spot FX & Metals CFDs on MT5) to **Lucid Trading** (CME Futures via CQG/Tradovate or Rithmic — no MT5), while preserving every core safety and quant invariant in `AGENTS.md`.

Long-term goal: consistent, rule-compliant **$35–$40 / trading day** (`~$735–$840 / month`) on a **$50K LucidFlex** account (with **$50K LucidPro** as the secondary validated profile), backed by honest out-of-sample walk-forward results after realistic commissions, exchange/NFA fees, spread, and slippage.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **Multi-firm architecture:** Refactor `pg-core`, `pg-compliance`, `pg-risk`, and `pg-engine` so both FundingPips (FX/MT5) and Lucid Trading (CME Futures/NT8) run on one shared single-source-of-truth engine, keeping existing FundingPips TOMLs and tests green as regression coverage.
- **Exact Lucid rule compliance:** Support `50K LucidFlex` (Eval + Funded) and `50K LucidPro` (Eval + Funded), including EOD trailing MLL, LucidFlex payout lock (`initial + $100`), soft DLL (pause without failing), optional consistency, LucidScale DLL, scaling plan (`1 mini = 10 micro` equivalents), `4:45 PM ET` auto-flat / `6:00 PM ET` reopen, anti-microscalping (`<= 5s` profit share), optional news gate (news allowed on Flex/Pro), and 30-day inactivity tracking.
- **Exact futures risk & sizing:** Reuse `rust_decimal` floor sizing with integer `volume_step = 1`, fee-inclusive risk per contract, dollar-room caps, correlation-group exposure limits, and intra-/cross-account anti-hedging enforcement.
- **Futures execution path:** Paper/sim replay adapter first, plus a loopback TCP (`127.0.0.1` newline-JSON, zero-DLL) **NinjaTrader 8** NinjaScript bridge behind a broker-agnostic execution port in `pg-engine`.
- **Starter instruments:** `MES` (Micro E-mini S&P 500), `MGC` (Micro Gold), and `MNQ` (Micro E-mini Nasdaq-100, sharing the `US_EQUITY_INDEX` correlation group and anti-hedging guard with `MES`).
- **Honest futures research pipeline:** Databento (`GLBX.MDP3` `ohlcv-1m` / `tbbo`) importer in `pg-data`, zero-swap tick-based cost model in `pg-backtest`, and 3 RTH-bounded M5/M15 intraday strategy candidates.
- **Read-only AI boundary & multi-firm UI:** Remove hardcoded `"fundingpips_zero_25k"` defaults in `pg-server`, `pg-mcp`, and `ui/`; keep `pg-mcp` strictly read-only.

### Non-Goals (Deferred from v1)
- `25K`, `100K`, and `150K` Lucid plan TOMLs (schema must support them, files deferred until 50K is live-validated).
- `LucidDaily` and `LucidDirect` plans.
- Direct Tradovate REST/WebSocket API or Rithmic Protocol API bridges.
- CUDA / GPU ML workloads (CPU-only hardware; no CUDA installs).
- Tauri v2 desktop wrapper.
- Automated multi-account trade copier execution (anti-hedging checks still span all managed accounts).
- Deploying to real/funded accounts without explicit human confirmation.

### Anti-Goals
- Claiming any strategy is viable without untouched walk-forward out-of-sample metrics after real fees, spread, and slippage.
- Sub-minute scalping or microscalping strategies that risk violating Lucid's `>50% <= 5s` profit rule or get eaten by micro-contract commission drag.
- Duplicating compliance, sizing, or anti-hedging math outside `pg-compliance` / `pg-risk`.
- Adding order placement, modification, closing, or limit-editing tools to `pg-mcp`.
- Introducing `unwrap()`, `expect()`, `panic!()`, `unsafe`, or floating-point arithmetic in production Rust crates.

---

## 3. Constraints

- **Hardware / OS:** Windows 11, AMD Ryzen 7 (6000-series), 16GB DDR5 RAM, RTX 3050 Laptop (4GB VRAM, no CUDA).
- **Reference repo:** `d:\Trading\quadrium` is strictly read-only.
- **Workspace lints (`Cargo.toml`):** `unsafe_code = "forbid"`, `missing_docs = "warn"`, `unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`, `float_arithmetic = "deny"`.
- **Money & time invariants:** `rust_decimal::Decimal` for all prices, lots/contracts, ticks, fees, PnL, balances, risk percentages, and drawdown floors. UTC internally with DST-aware IANA timezones (`America/New_York` for CME/Lucid, `Etc/GMT-3` for FundingPips). Refuse tz-naive timestamps.
- **Engineering discipline:** TDD first for `pg-compliance`, `pg-risk`, and `pg-engine` (target `>= 90%` coverage), with `proptest` invariants. Verification before completion: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `npm run lint && npm run build` in `ui/`.

---

## 4. Approaches Considered

### 4.1 Repository Strategy
| Approach | Tradeoff | Decision |
|---|---|---|
| **Multi-firm refactor on `feat/lucid-futures`** | Small extra abstraction (execution port trait + tagged/phased rule fields), keeps FundingPips TOML, MT5 bridge, and existing tests intact as regression proof. | **Selected** |
| Hard Lucid-only pivot | Slightly smaller codebase initially, but deletes working tested code and destroys FX/MT5 optionality. | Rejected |

### 4.2 Futures Execution Bridge
| Approach | Tradeoff | Decision |
|---|---|---|
| **Sim replay first + NinjaTrader 8 NinjaScript loopback TCP (`127.0.0.1` newline-JSON)** | Zero DLLs, matches existing ProtoGen loopback IPC/reconnect safety design, supports both CQG/Tradovate and Rithmic feeds through NT8. Requires NT8 running on Windows. | **Selected** |
| Tradovate REST/WebSocket API | Headless (no NT8 GUI), but requires paid API add-on and locks into Tradovate only. | Deferred |
| Rithmic Protocol API | Low latency, direct, but high conformance/licensing overhead. | Deferred |
| TradingView webhooks | Weak reconciliation, no authoritative bracket/position state query; violates ProtoGen fail-closed design. | Rejected |

### 4.3 Historical Futures Data Source
| Approach | Tradeoff | Decision |
|---|---|---|
| **Databento (`GLBX.MDP3` `ohlcv-1m` pre-rolled continuous `*.v.0` CSV; optional `tbbo` spread calibration)** | Clean UTC timestamps, exact contract metadata, pay-as-you-go cost, single-series loader, institutional quality for CPU backtesting. | **Selected** |
| NinjaTrader 8 historical export | Free once connected to a sim/funded feed, but slower, manual cleaning, higher rollover-error risk. | Fallback only |
| Sierra Chart / Rithmic export | Good quality, requires active subscription. | Not selected |

---

## 5. Verified Lucid Trading Rules Matrix

Global terms across both target plans:
- One-time fee (no monthly rebilling), `$0` activation, **90/10 profit split**, `$500` minimum payout.
- Max **5 active funded / 10 total** accounts per household.
- Mandatory **flat by 4:45 PM EST** Mon–Fri (auto-close without failing; no overnight/weekend holds; **6:00 PM EST** reopen Sun–Thu). *(See Section 10 for DST `EST` vs `America/New_York` verification.)*
- **30-day inactivity** account deletion (`$1` net P&L minimum resets clock).
- **Allowed:** automated bots, EAs, trade copiers, DCA, genuine scalping, news trading (on Flex & Pro).
- **Banned:** HFT, microscalping (`>50%` of profit from trades held `<= 5 seconds`), hedging (opposing positions across accounts/users/firms or correlated assets like long `ES` / short `NQ`).

| Rule | `50K LucidFlex` Eval | `50K LucidFlex` Funded | `50K LucidPro` Eval | `50K LucidPro` Funded |
|---|---|---|---|---|
| Initial balance | `$50,000` | `$50,000` | `$50,000` | `$50,000` |
| Profit target | `$3,000` | — | `$3,000` (1-day pass ok) | `$500` / 3-day cycle |
| Max Loss Limit (MLL) | `$2,000` EOD trailing | `$2,000` EOD trailing; **locks at `$50,100` on payout request** | `$2,000` EOD trailing | `$2,000` EOD trailing |
| Daily Loss Limit (DLL) | `$1,200` soft pause | `$1,200` soft pause | `$1,200` soft pause | **LucidScale DLL:** `max($1,200, 60% * (peak_eod - $52,100))` *(my call: `$1,200` floor below `$52,100`; verify in Section 10)* |
| Consistency rule | `40%` (`50%` add-on optional) | **None** | **None** | `40%` |
| Payout buffer | — | **None** | — | `$2,100` (`$52,100` balance) |
| Qualifying days / cycle | — | `5` winning days `>= $150` | — | `3`-day cycle (`$500` cycle profit, no min daily `$`) |
| Payout formula / cap | — | `50%` of profit up to `$2,000` (5 payouts to Live) | — | `$2,000` (1st) / `$2,500` (2nd+) |
| Scaling (Mini / Micro) | `$0–999`: 2/20, `$1K–1,999`: 3/30, `$2K+`: 4/40 | `$0–999`: 2/20, `$1K–1,999`: 3/30, `$2K+`: 4/40 | Full 4/40 immediately | Full 4/40 immediately |
| News trading | Allowed | Allowed | Allowed | Allowed |

*(Note: Target `$35–$40 / trading day` on 50K LucidFlex is ~1.8–2.0% of the `$2,000` MLL per day. In Eval, `$3,000` at `$37.50/day` takes ~80 trading days unless Eval uses a higher bounded risk budget; in Funded, with NO consistency rule, `$35–$40/day` average can be achieved naturally via fewer `>= $150` winning days plus flat/small days.)*

---

## 6. Architecture & Crate-by-Crate Design

### 6.1 `pg-core` (Multi-Firm Domain Layer)
1. **Asset classes & correlation groups (`types.rs`):**
   - Extend `AssetClass` with `Futures`.
   - Add `CorrelationGroup` enum: `UsEquityIndex`, `Metals`, `Energy`, `Rates`, `FxG10`, `Crypto`, `Other`.
   - Extend `ProgramType` with `FuturesEval` and `FuturesFunded`.
   - Keep `Currency` enum unchanged for FX pairs and news events.
   - Add `TradingSession` / `CmeSession` classification (`Globex`, `Rth`, `MaintenanceBreak`, `LucidFlatWindow`, `WeekendClosed`).
2. **Futures instrument definitions (`instrument.rs` + `config/futures/*.toml`):**
   - Keep existing `config/instruments/*.toml` loading identically without breaking edits.
   - Add optional `FuturesSpec` metadata (or tagged `InstrumentSpec` enum with `Fx(InstrumentConfig)` and `Futures(FuturesInstrumentConfig)` — **builder choice: keep `InstrumentConfig` intact with `#[serde(default)]` optional `futures: Option<FuturesMeta>` vs clean enum; prefer a `FuturesMeta` struct or `InstrumentSpec` enum so FX-only invariants like `base_currency != quote_currency` and `pip_size` are not faked for futures**).
   - Required futures fields: `symbol` (root, e.g., `"MES"`), `exchange` (`"CME"` / `"COMEX"`), `correlation_group`, `tick_size`, `tick_value_usd`, `point_value_usd` (validated `== tick_value_usd / tick_size`), `volume_min = 1`, `volume_max`, `volume_step = 1` (integer validated), `micro_equivalent_weight` (`1` for micro, `10` for mini), `commission_per_side_usd`, `exchange_fee_per_side_usd`, `nfa_fee_per_side_usd`, `intraday_margin_usd`, `default_risk_factor`, `max_trades_per_day`, `contract_months` (rollover calendar).
   - Starter files (fees are configurable defaults to verify against user's live broker schedule):
     - `config/futures/MES.toml`: `tick_size = "0.25"`, `tick_value_usd = "1.25"`, `correlation_group = "us_equity_index"`, `micro_equivalent_weight = 1`, `volume_step = 1`, `default_risk_factor = "1.00"`, `max_trades_per_day = 2`, `default_spread_ticks = 1`.
     - `config/futures/MNQ.toml`: `tick_size = "0.25"`, `tick_value_usd = "0.50"`, `correlation_group = "us_equity_index"`, `micro_equivalent_weight = 1`, `volume_step = 1`, `default_risk_factor = "0.75"`, `max_trades_per_day = 2`, `default_spread_ticks = 1`.
     - `config/futures/MGC.toml`: `tick_size = "0.10"`, `tick_value_usd = "1.00"`, `correlation_group = "metals"`, `micro_equivalent_weight = 1`, `volume_step = 1`, `default_risk_factor = "1.00"`, `max_trades_per_day = 2`, `default_spread_ticks = 2`.
3. **One profile TOML per `(firm, plan, phase)` (`prop_firm.rs`):**
   - Files:
     - `config/prop_firms/fundingpips_zero_25k.toml` *(unchanged)*
     - `config/prop_firms/lucid_flex_50k_eval.toml`
     - `config/prop_firms/lucid_flex_50k_funded.toml`
     - `config/prop_firms/lucid_pro_50k_eval.toml`
     - `config/prop_firms/lucid_pro_50k_funded.toml`
   - **Why separate phase TOMLs (my call):** Matches `account.firm_profile_id` directly with zero hidden phase-switching bugs inside `pg-compliance`. Passing an Eval sets `eval_passed = true`, halts entries, and emits an audit event; the operator then creates a **new** Funded account row bound to the Funded profile (no risky in-place account mutation).
   - **Starter internal risk budgets & safety buffers (my call — conservative `$50K` defaults):**
     - **Funded (`lucid_flex_50k_funded.toml`, `lucid_pro_50k_funded.toml`):** `default_risk_per_trade_pct = "0.0015"` (`$75`), `max_risk_per_trade_pct = "0.0025"` (`$125`), `max_group_risk_pct = "0.0040"` (`$200`), `max_total_open_risk_pct = "0.0060"` (`$300`), `max_open_positions = 2`.
     - **Eval (`lucid_flex_50k_eval.toml`, `lucid_pro_50k_eval.toml`):** `default_risk_per_trade_pct = "0.0025"` (`$125`), `max_risk_per_trade_pct = "0.0040"` (`$200`), `max_group_risk_pct = "0.0060"` (`$300`), `max_total_open_risk_pct = "0.0080"` (`$400`), `max_open_positions = 2`.
     - **Shared soft-DLL (`$1,200`) internal buffers:** half-risk at `-$300` (`0.60%`), entry halt at `-$600` (`1.20%`), force-flatten at `-$900` (`1.80%`).
     - **Shared overall MLL (`$2,000`) internal buffers:** half-risk at `-$1,000` (`2.00%`), entry halt at `-$1,500` (`3.00%`).
   - New backward-compatible rule structs/enums on `PropFirmProfile` (all defaulted for FundingPips):
     - `drawdown_mode`: `IntradayTrailing` (default) | `EodTrailing`.
     - `daily_loss_kind`: `HardBreach` (default) | `SoftPause`.
     - `daily_loss_limit_usd: Option<Decimal>` (when set, overrides `initial_balance * daily_loss_limit_pct` as exact dollar cap).
     - `max_overall_loss_usd: Option<Decimal>` (exact dollar MLL override).
     - `trailing_lock_mode`: `None` | `AtInitialWhenProfitReachesLoss` (FundingPips default when `trailing_lock_at_initial = true`) | `AtAmountOnFirstPayout { lock_usd: Decimal }` (LucidFlex Funded: `50100.00`).
     - `consistency_rule`: `MaxDayShare { max_day_share_pct, target_profit_usd }` | `None` (LucidFlex Funded, LucidPro Eval).
     - `lucid_scale_dll: Option<LucidScaleDllConfig>` (`base_dll_usd`, `trigger_balance_usd`, `peak_above_pct`).
     - `profit_target_usd: Option<Decimal>` (Eval target, e.g., `3000.00`).
     - `payout_rule: Option<PayoutRuleConfig>` (`min_winning_days`, `min_winning_day_usd`, `cycle_days`, `cycle_profit_target_usd`, `payout_buffer_usd`, `payout_share_pct`, `max_payout_first_usd`, `max_payout_subsequent_usd`, `max_payouts_to_live`).
     - `scaling_tiers: Vec<ScalingTier>` (`min_profit_usd`, `max_mini_contracts`, `max_micro_contracts`). Empty = no scaling cap.
     - `session_flat_window: Option<SessionFlatWindow>` (`timezone = "America/New_York"`, `entry_halt_local = "16:30"`, `force_flat_local = "16:40"`, `firm_cutoff_local = "16:45"`, `reopen_local = "18:00"`, `reopen_weekday_start = Sun`, `cutoff_weekday_end = Fri`).
     - `microscalp_guard: Option<MicroscalpGuardConfig>` (`max_hold_seconds = 5`, `warn_profit_share_pct = "0.25"`, `halt_profit_share_pct = "0.40"`, `min_exit_hold_seconds = 10`).
     - `news_blackout_enabled: bool` (`true` default for FundingPips; `false` for LucidFlex/Pro).
     - `inactivity_max_days: Option<u32>` (`30` for Lucid), `inactivity_min_net_pnl_usd: Decimal` (`1.00`).
   - Validation enforces invariants on whichever mode is active (e.g., `entry_halt_local < force_flat_local < firm_cutoff_local < reopen_local`; scaling tiers sorted by `min_profit_usd`; positive fees and integer `volume_step` on futures).
4. **CME clock (`clock.rs`):**
   - Add `cme_session_at(utc_now)` using `America/New_York`:
     - Weekend closed: Fri `17:00` – Sun `18:00 ET`.
     - Maintenance break: Mon–Thu `17:00` – `18:00 ET`.
     - Lucid flat window: Mon–Fri `16:40` – `17:00 ET` (entry halt from `16:30 ET`).
     - RTH: Mon–Fri `09:30` – `16:00 ET`.
     - Globex: remaining open hours.
   - Add `cme_trading_date(utc_now)` attributing timestamps `>= 18:00 ET` to the **next** calendar trading date (standard CME session-date convention so Sunday `18:00 ET` belongs to Monday's trading day).
5. **Ticket (`ticket.rs`):**
   - Keep `final_lot_size: Decimal` (integer-valued for futures) plus `contracts_u32()` helper so existing callers stay stable.
   - Add optional `correlation_group: Option<CorrelationGroup>` and `estimated_rt_fees_usd: Decimal` on `SignalTicket` and `OpenPosition`.

### 6.2 `pg-compliance` (Single Source of Truth)
1. **State additions (`state.rs`):**
   - `eod_balance_hwm: Decimal` (updated **strictly** on session EOD close/rollover — never intraday).
   - `mll_locked_at_usd: Option<Decimal>` (set to `initial_balance` for FundingPips auto-lock, or `50100.00` upon `record_payout_request` for LucidFlex Funded).
   - `soft_dll_tripped: bool` (cleared on session reopen `18:00 ET`).
   - `eval_passed: bool`.
   - `payout_count: u32`, `cycle_start_date: NaiveDate`, `cycle_profit_usd: Decimal`.
   - `last_nonzero_trade_date: Option<NaiveDate>` (for 30-day inactivity warning).
   - `microscalp_profit_usd: Decimal`, `total_positive_trade_profit_usd: Decimal`, `microscalp_halt_latched: bool` (updated on every closed trade via `record_closed_trade(hold_secs, net_pnl_usd, closed_at_utc)`; **my call:** tracked account-lifetime on **net PnL** from position open to close, also displaying per-cycle stats; hitting `>= 40%` sets a sticky latch requiring explicit human reset).
2. **Evaluator precedence (`evaluator.rs`):**
   1. `Breached`: equity `<= mll_floor`, OR FundingPips `HardBreach` daily loss hit.
   2. `EmergencyFlatten`: hard daily flatten threshold hit, OR Lucid `SoftPause` DLL hit (monitored on **floating + closed equity** vs `sod_balance`; flattens & sets `soft_dll_tripped = true`, **never** sets `Breached` even if a flatten fills with slippage past `-$1,200` while above `mll_floor`), OR `now_utc` inside `force_flat_local..firm_cutoff_local` with open positions.
   3. `EntryHalted` / `DailyProfitLocked`: `soft_dll_tripped`, OR `ConsistencyRule::MaxDayShare` daily profit cap hit, OR inside `entry_halt_local..reopen_local` (flat/closed window), OR `eval_passed` awaiting promotion, OR `news_blackout_enabled && blocked/stale`, OR `microscalp_halt_latched`.
   4. `CautionHalfRisk`: DD caution thresholds exceeded (no hard block).
   5. `Safe`.
   - When `news_blackout_enabled == false` (LucidFlex & LucidPro), missing/stale news calendars **never** block entries.
3. **EOD Trailing MLL vs Intraday Trailing MLL:**
   - `IntradayTrailing`: existing FundingPips logic unchanged.
   - `EodTrailing`: `eod_balance_hwm` updates **strictly** from **closed balance at `17:00 ET`** (CME session close, after flat cutoff) and `mll_floor` recalculates before `18:00 ET` reopen as `eod_balance_hwm - max_overall_loss_usd` (capped at `mll_locked_at_usd` when locked). Intraday floating peaks and intraday realized peaks before EOD do **not** move the floor up. On `LucidPro` Funded (no `$50,100` lock), `mll_floor` stays anchored at `peak_eod_balance - $2,000` across payout withdrawals (never moves down).
4. **LucidScale DLL (`LucidPro` Funded):**
   - `dll_usd = base_dll_usd.max((peak_eod_balance - trigger_balance_usd).max(0) * peak_above_pct)` (**my call:** `base_dll_usd = 1200.00` below `$52,100` so risk remains conservatively bounded; verify exact base rule in Section 10).
   - Applied as `SoftPause` (floating + closed equity).
5. **Payout eligibility (`consistency.rs` -> extended `PayoutSnapshot`):**
   - Handles `ConsistencyRule::None` cleanly (no divide-by-zero, never locks daily profit).
   - On `LucidFlex` Eval (`40%`), denominator = `max($3,000 target, total_profit_usd)` (`$1,200/day` cap).
   - On `LucidPro` Funded (`40%`), **my call:** evaluate against **current payout cycle profit** (`max(buffer_or_cycle_target, cycle_profit_usd)`, resetting on payout) AND also report **lifetime** best-day share in telemetry/UI so neither interpretation surprises the operator (verify in Section 10).
   - Tracks winning days (`daily_pnl >= min_winning_day_usd`), payout buffer (`balance >= initial + payout_buffer_usd`), cycle days & cycle profit target, exact withdrawable amount (`min(profit * payout_share_pct, max_payout)`), and LucidFlex `record_payout_request` transition (locks MLL at `$50,100`, increments `payout_count`, resets cycle window).
   - Tracks `days_until_inactivity_deletion` (`30 - days_since_last_nonzero_trade`).

### 6.3 `pg-risk` (Integer Sizing, Scaling & Anti-Hedging)
1. **Integer contract sizing (`sizing.rs`):**
   - Reuse `compute_lot_size` with `volume_step = 1`, `volume_min = 1`, `volume_max = active_scaling_cap_micros`.
   - Add `rt_fees_per_contract_usd: Decimal` so `loss_per_contract_usd = ticks_at_risk * tick_value_usd + rt_fees_per_contract_usd`.
   - Cap target risk budget by `min(risk_budget_usd, remaining_dll_room_usd, remaining_mll_room_usd)` when optional room caps are provided.
   - If floored contract count `< 1`, return `0` contracts and `actual_risk_usd = 0.00` with explicit `skip_reason`.
2. **Scaling tier resolver (`guard.rs`):**
   - Given current closed profit (`balance - initial_balance`) and `profile.scaling_tiers`, compute `max_micro_equivalents` (`20 / 30 / 40` on 50K Flex; `40` on 50K Pro).
   - Convert open positions using `micro_equivalent_weight` (`1` micro = `1`, `1` mini = `10`) and reject any entry whose total micro-equivalent exposure would exceed the active tier cap.
3. **Correlation-group exposure & anti-hedging (`exposure.rs`):**
   - Keep `CurrencyExposureMatrix` intact for FX instruments.
   - Add `CorrelationExposureMatrix` keyed by `CorrelationGroup`, tracking signed risk units and open directions per group.
   - **Anti-hedging guard (fail-closed, my call):** Reject any new entry whose direction **opposes** any open or pending position in the **same `CorrelationGroup`** (e.g., `Long MES` + `Short MNQ` both in `UsEquityIndex`), checking:
     - Intra-account positions **including manual/external positions** detected during reconciliation.
     - Cross-account positions across all managed ProtoGen accounts via an **in-process multi-account coordinator in `pg-engine` backed by a shared SQLite open-positions table in `pg-server`**.
     - **Disconnected/stale sibling account rule (fail-closed):** If a sibling account's bridge is disconnected or stale, block new entries in any `CorrelationGroup` where that sibling's state is unknown or last persisted as open (exits always remain allowed).
   - Also cap total risk per `CorrelationGroup` (`max_group_risk_pct`) and total open risk across the account (`max_total_open_risk_pct`).

### 6.4 `pg-engine` & Execution Bridge Architecture
1. **Broker-agnostic port (`pg-engine::port`):**
   - Define normalized traits/types inside `pg-engine` (avoiding extra crate sprawl):
     - `ExecutionPort` (handshake, reconcile, fetch symbol specs, fetch closed bars, submit bracket entry, modify SL favorably, close position, flatten all, drain events).
     - `BrokerPosition` (includes `opened_at_utc`, `stop_loss`, `take_profit`, `quantity`, `tag`, `correlation_group`, `manual: bool`).
     - `BrokerFill` (`closed_at_utc`, `hold_duration_secs`, `gross_pnl_usd`, `commission_usd`, `fees_usd`).
     - `ReconciliationReport` (blocks entries fail-closed if any managed position lacks a broker-side Stop-Loss or if open positions violate anti-hedging).
   - Keep `crates/pg-mt5-bridge` intact; provide a thin adapter implementing `ExecutionPort` so MT5 tests and demo runtime continue to work unchanged.
2. **Wall-clock deadline & min-hold enforcement (`orchestrator.rs`):**
   - Add wall-clock `on_timer_tick(now_utc, current_balance, current_equity, open_positions, store)` so the `16:40 ET` auto-flat, emergency/soft-DLL flatten, and any deferred non-emergency exits fire strictly on wall-clock schedule even during bar gaps or illiquid ticks.
   - **Min-hold enforcement (my call):** When a non-emergency `StrategyDecision::Exit` arrives with `now_utc - opened_at_utc < min_exit_hold_seconds` (`10s` default for Lucid), **defer** it in `AccountOrchestrator` state and execute it automatically on the next `on_timer_tick` once `10s` elapses (cleared if SL/TP fills first). Broker-side Stop-Loss, emergency flatten, soft DLL flatten, and `16:40 ET` flat **never** wait.
   - **Netting futures ownership (my call):** Enforce **one strategy owner per `(account, contract)`** in v1 (no virtual-leg fill splitting). Unprotected **manual** positions (missing broker-side SL) halt automated entries fail-closed (matching `pg-mt5-bridge`).
   - Record every closed trade's `(hold_duration_secs, net_pnl_usd)` into `AccountComplianceState` and persist atomically to SQLite on change.
   - Mandatory broker-side OCO bracket Stop-Loss on every submitted **market** entry.
3. **New crate: `crates/pg-nt8-bridge` + `ninjatrader/ProtoGenNt8Bridge.cs`:**
   - Transport: newline-delimited JSON over `127.0.0.1` loopback TCP (zero DLLs, matching `pg-mt5-bridge` framing, size caps, timeouts, and `schema_version`).
   - Subscribe to **explicit contract symbols** (e.g., `MESM26`); operator rolls explicitly when flat (my call).
   - Safety interlocks: loopback-only host check, account-name binding, `require_sim = true` default interlock (blocks live/funded routing until human explicitly flips config), mandatory OCO bracket SL validation on entry, favorable-only SL ratchet check, immediate `reconciled = false` on socket drop or unprotected position.
   - Supported commands: `handshake`, `reconcile_state`, `get_symbol_spec`, `fetch_bars`, `submit_entry_bracket`, `modify_sl`, `close_position`, `flatten_all`, plus unsolicited `heartbeat`, `tick`, `bar_closed`, and `execution_fill` events.
4. **Sim/paper replay adapter (`SimExecutionPort`):**
   - Deterministic in-process implementation of `ExecutionPort` supporting bar/tick replay with realistic tick fills, fees, bracket SL/TP triggers, and `16:40 ET` auto-flat — enabling full end-to-end validation before installing NinjaScript into NT8.

### 6.5 `pg-data` & `pg-backtest`
1. **Databento importer (`pg-data`):**
   - **My call:** Target pre-rolled continuous volume-front Databento `GLBX.MDP3` `ohlcv-1m` CSV exports (`MES.v.0`, `MNQ.v.0`, `MGC.v.0`) first (optional `tbbo` spread calibration) into `UtcBar` with strict UTC timestamp parsing (refuse tz-naive inputs).
   - Force-flat simulated positions whenever the underlying contract symbol transitions across a roll boundary (zero overnight roll-gap contamination).
   - Resample `M1 -> M5 / M15 / H1` deterministically with strict closed-bar visibility (`is_closed_at`) to preserve zero lookahead bias.
   - **Current data status:** No futures CSVs exist in `data/` yet, so Phase 5 builds and tests the complete pipeline against **deterministic synthetic fixtures** until Databento CSVs are dropped into `data/futures/`. Never claim strategy viability from synthetic fixtures.
2. **Futures cost, Monte Carlo & promotion gate (`pg-backtest`):**
   - Add `FuturesCostModel`: `swap = 0`, default assumed spread when `tbbo` is absent (`1` tick on `MES`/`MNQ`, `2` ticks on `MGC`), adverse slippage (`1 tick/side` baseline, `1.5x` stress test), per-side commission + exchange fee + NFA fee.
   - Drive every backtest bar and `17:00 ET` EOD boundary through the **exact** `pg-compliance` + `pg-risk` logic (EOD MLL, soft DLL, scaling tiers, `16:40 ET` forced flat, `<=5s` microscalp profit share).
   - Update `monte_carlo.rs` (`simulate_prop_survival`) for EOD trailing MLL, soft DLL, LucidFlex payout lock, winning days, and cycle profit/buffer rules.
   - Update `gate.rs` (`evaluate_promotion_gate`, my call):
     - Add `swap_required: bool` (`true` for FX, `false` for futures).
     - Cap futures `max_trailing_dd_pct <= 0.0240` (`60%` of Lucid's `4%` `$2,000` MLL, matching FundingPips' `60%` of `5%` DD ratio).
     - Keep `distinct_instruments_tested >= 3` (`MES`, `MNQ`, `MGC` qualify with correlation check) for multi-instrument strategies; allow an explicit `min_instruments = 1` profile **labeled clearly as single-instrument** for `MGC`-only `gold_ny_pullback` (never weaken the multi-instrument bar silently).
     - Require `microscalp_profit_share_pct == 0` (or strictly below halt threshold) and zero simulated breaches.

### 6.6 `pg-strategy` (3 Starter RTH-Bounded Candidates)
All three operate on closed `M5`/`M15` bars, carry mandatory ATR-based Stop-Loss, target holds of minutes to hours (never seconds), and exit/halt strictly before Lucid's `16:45 ET` cutoff (strategy flat by `16:15 ET`, engine hard-flat at `16:40 ET`):
1. **`ny_orb_trend` (`MES`, `MNQ`):** `09:30–10:00 ET` opening range breakout + trend confirmation filter; entries `10:00–13:30 ET`; max 1–2 trades/day; flat by `16:15 ET`.
2. **`vwap_prevday_fade` (`MES`, `MGC`):** Session VWAP / prior-day High-Low mean reversion with ATR exhaustion filter; skip opening 15m impulse (`09:45–14:30 ET`); capped daily attempts; flat by `16:15 ET`.
3. **`gold_ny_pullback` (`MGC`):** COMEX/NY momentum pullback (`08:20–13:00 ET`) building on concepts from existing `LondonPullbackStrategy`; ATR-normalized stop and favorable trailing; flat by `16:15 ET`.

*(All three are hypotheses only — none is treated as viable until untouched walk-forward OOS results pass the promotion gate.)*

### 6.7 `pg-server`, `pg-mcp`, and `ui/`
- Remove hardcoded `"fundingpips_zero_25k"` defaults in `pg-server` (`routes/quant.rs`, `sqlite_store.rs`, `state.rs`) and `pg-mcp/src/handlers.rs`. **My call:** omitting `account_id` or `firm_profile_id` on API/`pg-mcp` requests returns an explicit error instead of silently falling back to FundingPips.
- Additive SQLite schema migration for new `AccountComplianceState` fields, `fees_usd`, `hold_duration_secs`, `correlation_group`, `account_phase`, `broker_kind` (`mt5` | `nt8` | `sim`), and the shared cross-account open-positions ledger used by the anti-hedging coordinator.
- **`pg-mcp` remains strictly read-only:** expose Lucid fields (EOD MLL vs `$50,100` lock, soft DLL room/tripped, active scaling tier, `16:45 ET` countdown, `5` winning days `>= $150`, `<=5s` profit share, inactivity days) with zero write/execution tools. Defer futures Databento backtest runner integration inside `pg-mcp` handlers until Phase 5 CLI workflows are proven.
- **`ui/` (localhost browser Operating Center):** Account/firm profile switcher, Lucid compliance cards (EOD MLL + payout-lock status, soft DLL, scaling tier, `16:45 ET` flat countdown, winning days / cycle tracker, `<=5s` microscalp meter), correlation-group exposure & anti-hedging panel, and bridge status badge (`NT8 SIM` / `MT5 DEMO` / `SIM REPLAY`).

---

## 7. Phased Implementation Overview

1. **Branch & Core (`pg-core`):** Create `feat/lucid-futures`; add futures asset/group/session/profile/instrument schemas + 4 Lucid TOMLs + CME clock tests (keep FundingPips passing).
2. **Compliance (`pg-compliance`):** EOD trailing MLL, payout lock, soft DLL, optional consistency, LucidScale DLL, flat-window gate, anti-microscalping ledger, optional news gate, inactivity tracking + `proptest` suites.
3. **Risk (`pg-risk`):** Integer contract sizing + fees + scaling tiers + dollar-room cap + `CorrelationExposureMatrix` + intra-/cross-account anti-hedging guard + `proptest` suites.
4. **Engine & Bridges (`pg-engine`, `pg-nt8-bridge`):** Extract `ExecutionPort`, adapt `pg-mt5-bridge`, add `SimExecutionPort`, add wall-clock `on_timer_tick` auto-flat & min-hold exit guard, build `pg-nt8-bridge` Rust crate + `ninjatrader/ProtoGenNt8Bridge.cs` NinjaScript AddOn.
5. **Data, Backtest & Strategies (`pg-data`, `pg-backtest`, `pg-strategy`):** Databento `GLBX.MDP3` loader & roll logic, `FuturesCostModel` + Lucid rule backtest runner, 3 RTH-bounded M5/M15 strategies, walk-forward OOS report (honest verdict).
6. **Server, MCP & UI (`pg-server`, `pg-mcp`, `ui/`):** De-hardcode firm defaults, additive SQLite migration, read-only Lucid MCP fields, Operating Center Lucid views.

---

## 8. Left to the Builder
- Internal Rust module breakdown (`<400` lines typical per module) and helper naming.
- Exact `serde` serialization details for backward-compatible TOML loading (`InstrumentSpec` enum vs optional `FuturesMeta`).
- NinjaScript C# internal socket threading / order-queue locking details inside `ProtoGenNt8Bridge.cs`.
- Exact SQLite migration version numbering and `store_v2` column naming.
- Tailwind styling details matching the existing `ui/` design system.

---

## 9. Testing & Verification Strategy
- Unit + `proptest` tests written **first** for:
  - EOD trailing MLL never moves intraday and locks permanently at `$50,100` on LucidFlex payout request.
  - Soft DLL pauses entries & triggers flatten without marking `Breached`, and resets at `18:00 ET`.
  - `America/New_York` DST transitions (spring-forward / fall-back) for CME trading date, `16:30` entry halt, `16:40` force-flat, `18:00` reopen.
  - Integer contract floor sizing never exceeds risk budget, DLL room, MLL room, or scaling tier cap (including `1 mini = 10 micro`).
  - Anti-hedging blocks opposing positions in the same `CorrelationGroup` both intra-account and cross-account.
  - Anti-microscalping tracks `<=5s` profit share accurately; emergency/SL/flat exits bypass `min_exit_hold_seconds`.
  - News calendar unavailability does **not** block LucidFlex/Pro, and **does** block FundingPips.
  - Mock TCP NT8 peer tests covering handshake, `SIM` interlock, unprotected position halt, disconnect fail-closed, bracket SL validation, and favorable-only SL ratchet.
- Final verification commands before completion:
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `ui/`: `npm run lint && npm run build`

---

## 10. Pre-Live Verification Checklist (Updated 2026-12-30)
1. **[Verified — Help Center]** Lucid states **flat by `4:45 PM EST`** Mon–Fri, **reopen `6:00 PM EST`** Sun–Thu, auto-flatten without failing. ProtoGen keeps `America/New_York` `16:30` entry halt / `16:40` force-flat (safely flat ahead of both `4:45 PM EDT` and `4:45 PM EST`).
2. **[Verified — Help Center]** `50K LucidPro` Funded `LucidScale DLL` starts at a fixed **`$1,200` soft DLL** before surpassing `$52,100` (Initial Trail Balance), and never decreases on drawdown. `40%` consistency applies **per payout cycle** and resets after every approved payout. *(Double-check exact formula above `$52,100`: Help Center writes `Highest EOD Account Profit * 60%`, whereas our TOML currently stores `trigger_balance_usd = "52100.00"` -> `(peak_eod - 52100) * 0.60` floored at `$1,200` — confirm with support before real money on LucidPro!)*
3. **[Verified — Help Center, applied to TOMLs]** Lucid Trading all-in per-side commissions: **`MES` `$0.50/side` (`$1.00` RT)**, **`MNQ` `$0.50/side` (`$1.00` RT)**, **`MGC` `$0.80/side` (`$1.60` RT)** updated in `config/futures/{MES,MNQ,MGC}.toml`.
4. **[Verified — Help Center]** `50K LucidFlex` Funded payout lock = **`$50,100`** (`Initial + $100`), `5` winning days `>= $150`, `50%` profit up to `$2,000`, NO buffer, `90/10` split. Note: Help Center indicates **no scaling restrictions during Eval** (our `lucid_flex_50k_eval.toml` currently stays conservatively capped at `20/30/40`).
5. **[Pending]** Note prior Help Center discrepancies (`25K Pro` DLL card vs old doc; `Daily` consistency card vs old doc) before ever adding those profiles.
6. **[Done]** Rust/MSVC (`1.101.0`), Node/npm (`v24.22.3`/`11.19.1`), and NinjaTrader 8 (`C:\Program Files\NinjaTrader 8\bin`) verified installed on Windows 11.
