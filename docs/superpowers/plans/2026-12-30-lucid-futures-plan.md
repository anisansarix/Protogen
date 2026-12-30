# ProtoGen Lucid Trading (CME Futures) — Implementation Plan

**Date:** 2026-12-30  
**Branch:** `feat/lucid-futures` (branched from `main` @ `c83bbb5`)  
**Spec:** [2026-12-30-lucid-futures-design.md](../specs/2026-12-30-lucid-futures-design.md)  
**Base Status:** FundingPips Zero $25K (Spot FX/MT5) intact and green; multi-firm refactor preserves all existing TOMLs, tests, and MT5 bridge paths.

---

## 0. Non-Negotiable Engineering Invariants (`AGENTS.md` & `Cargo.toml`)

Every worker MUST enforce:
- **Workspace lints:** `unsafe_code = "forbid"`, `missing_docs = "warn"`, `unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`, `float_arithmetic = "deny"` in production library code paths (test modules use `#[allow(clippy::unwrap_used, clippy::expect_used)]`).
- **Exact money math:** `rust_decimal::Decimal` for all prices, contracts/lots, ticks, fees, PnL, balances, risk percentages, and drawdown floors. Always **floor** sizes to `volume_step`. Derive `SignalTicket::actual_risk_usd` strictly from `final_lot_size * loss_per_lot_usd` (`0.00` when zero).
- **Typed errors:** `thiserror` error enums in library crates; zero stringly-typed panics.
- **UTC internally, DST-aware sessions:** `DateTime<Utc>` internally; CME/Lucid uses `America/New_York`, FundingPips uses `Etc/GMT-3`. Refuse tz-naive timestamps.
- **TDD first:** Write failing unit and `proptest` tests FIRST for `pg-core`, `pg-compliance`, `pg-risk`, and `pg-engine` (target `>= 90%` coverage).
- **Fail-closed entries, open exits:** Missing data, stale ticks, wide spread, DB errors, kill switch, or unknown sibling account state block **NEW entries** — never exits, broker SL, soft-DLL flatten, or `16:40 ET` auto-flat.
- **MCP read-only boundary:** `pg-mcp` MUST NOT expose any order placement, modification, closing, or limit-editing tools.
- **Zero live risk:** `require_sim = true` default in `pg-nt8-bridge`; never claim strategy viability from synthetic fixtures.
- **Verification commands:**
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `ui/`: `npm run lint && npm run build`

---

## 1. Parallel Execution Waves & File Ownership Matrix

Two workers MUST NEVER edit the same file in the same wave. Wave dependencies flow strictly top-down because later crates compile against locked `pg-core` / `pg-compliance` / `pg-risk` / `pg-engine` contracts.

| Wave | Worker | Owned Files / Paths | Depends On |
|---|---|---|---|
| **1** | `core-worker` | `crates/pg-core/**`, `config/futures/{MES,MNQ,MGC}.toml`, `config/prop_firms/lucid_{flex,pro}_50k_{eval,funded}.toml` | — |
| **2A** | `compliance-worker` | `crates/pg-compliance/**` | Wave 1 |
| **2B** | `data-worker` | `crates/pg-data/**` | Wave 1 |
| **2C** | `nt8-worker` | `Cargo.toml` (workspace member + dep only), `crates/pg-nt8-bridge/**`, `ninjatrader/ProtoGenNt8Bridge.cs` | Wave 1 |
| **3A** | `risk-worker` | `crates/pg-risk/**` | Wave 2A |
| **3B** | `strategy-worker` | `crates/pg-strategy/**` | Wave 2B |
| **4A** | `engine-worker` | `crates/pg-engine/**`, `crates/pg-mt5-bridge/src/port_adapter.rs` (+ `pub mod port_adapter;` in `lib.rs` only) | Wave 3A, 2C |
| **4B** | `backtest-worker` | `crates/pg-backtest/**` | Wave 3A, 3B |
| **5A** | `server-worker` | `crates/pg-server/**` | Wave 4A, 4B |
| **5B** | `mcp-worker` | `crates/pg-mcp/**` | Wave 4A |
| **5C** | `ui-worker` | `ui/**` | Wave 4A (API contract below) |
| **6** | `verifier` | Read-only audit + full test/lint/build verification across workspace & `ui/` | Wave 5 |

---

## 2. Phase 1 — `pg-core` Multi-Firm Domain Layer, TOMLs & CME Clock

### 2.1 `crates/pg-core/src/types.rs`
- Extend `AssetClass` (preserve `Forex`, `Metal`): add `Futures`.
- Extend `ProgramType` (preserve `Instant`, `OneStep`, `TwoStep`): add `FuturesEval`, `FuturesFunded`.
- Keep `Currency` unchanged (10 FX/metal codes).
- Add:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationGroup {
    UsEquityIndex,
    Metals,
    Energy,
    Rates,
    FxG10,
    Crypto,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmeSession {
    Globex,
    Rth,
    LucidFlatWindow,
    MaintenanceBreak,
    WeekendClosed,
}
```
- `CorrelationGroup::ALL: [Self; 7]` and `pub const fn as_str(self) -> &'static str` + `Display`.
- Add `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum BrokerKind { Mt5, Nt8, Sim }`.

### 2.2 `crates/pg-core/src/instrument.rs`
Keep `InstrumentConfig` and all existing `config/instruments/*.toml` loading intact (no breaking edits to FX files or `base_currency != quote_currency` invariant). Add:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesInstrumentConfig {
    pub symbol: String,                    // Root: "MES", "MNQ", "MGC"
    pub exchange: String,                  // "CME" | "COMEX"
    pub correlation_group: CorrelationGroup,
    pub digits: u8,                        // 2 for MES/MNQ, 1 for MGC
    pub tick_size: Decimal,
    pub tick_value_usd: Decimal,
    pub point_value_usd: Decimal,          // Validated: == tick_value_usd / tick_size
    pub volume_min: Decimal,               // 1
    pub volume_max: Decimal,               // e.g. 40
    pub volume_step: Decimal,              // Validated integer >= 1 (fract().is_zero())
    pub micro_equivalent_weight: u32,      // 1 = micro, 10 = mini
    pub commission_per_side_usd: Decimal,
    pub exchange_fee_per_side_usd: Decimal,
    pub nfa_fee_per_side_usd: Decimal,
    pub intraday_margin_usd: Decimal,
    pub default_risk_factor: Decimal,      // (0, 1]
    pub max_trades_per_day: Option<u32>,
    pub default_spread_ticks: u32,         // 1 MES/MNQ, 2 MGC
    pub contract_months: Vec<String>,      // e.g. ["H","M","U","Z"]
}

impl FuturesInstrumentConfig {
    pub fn from_toml_file(path: &Path) -> Result<Self, CoreError>;
    pub fn validate(&self) -> Result<(), CoreError>;
    pub fn round_trip_fees_per_contract_usd(&self) -> Decimal; // 2 * (comm + exch + nfa)
    pub fn to_instrument_config_stub(&self) -> InstrumentConfig; // NO: do not fake FX pairs
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstrumentSpec {
    Fx(InstrumentConfig),
    Futures(FuturesInstrumentConfig),
}

impl InstrumentSpec {
    pub fn symbol(&self) -> &str;
    pub fn asset_class(&self) -> AssetClass;
    pub fn correlation_group(&self) -> CorrelationGroup;
    pub fn default_risk_factor(&self) -> Decimal;
    pub fn max_trades_per_day(&self) -> Option<u32>;
    pub fn tick_size(&self) -> Decimal;
    pub fn volume_step(&self) -> Decimal;
    pub fn micro_equivalent_weight(&self) -> Option<u32>;
}
```
Note: `InstrumentSpec::Fx` maps `XAU`/`XAG` -> `CorrelationGroup::Metals`, else `CorrelationGroup::FxG10`. No fake FX currencies are created for futures!

### 2.3 Starter Futures TOMLs (`config/futures/*.toml`)
Fee fields are configurable placeholders flagged in comments to verify against live CQG/Tradovate or Rithmic schedule before live capital.

| File | `exchange` | `correlation_group` | `digits` | `tick_size` | `tick_value_usd` | `point_value_usd` | `volume_min/step/max` | `micro_eq` | `default_risk_factor` | `max_trades_per_day` | `default_spread_ticks` | `contract_months` | Placeholder fees/side (`comm`/`exch`/`nfa`) | `intraday_margin_usd` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `config/futures/MES.toml` | `"CME"` | `"us_equity_index"` | `2` | `"0.25"` | `"1.25"` | `"5.00"` | `"1"` / `"1"` / `"40"` | `1` | `"1.00"` | `2` | `1` | `["H","M","U","Z"]` | `"0.25"` / `"0.35"` / `"0.02"` | `"50.00"` |
| `config/futures/MNQ.toml` | `"CME"` | `"us_equity_index"` | `2` | `"0.25"` | `"0.50"` | `"2.00"` | `"1"` / `"1"` / `"40"` | `1` | `"0.75"` | `2` | `1` | `["H","M","U","Z"]` | `"0.25"` / `"0.35"` / `"0.02"` | `"100.00"` |
| `config/futures/MGC.toml` | `"COMEX"` | `"metals"` | `1` | `"0.10"` | `"1.00"` | `"10.00"` | `"1"` / `"1"` / `"40"` | `1` | `"1.00"` | `2` | `2` | `["G","J","M","Q","Z"]` | `"0.25"` / `"0.50"` / `"0.02"` | `"100.00"` |

### 2.4 `crates/pg-core/src/prop_firm.rs`
All new fields MUST carry `#[serde(default = ...)]` so `config/prop_firms/fundingpips_zero_25k.toml` parses identically without edits:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DrawdownMode { #[default] IntradayTrailing, EodTrailing }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DailyLossKind { #[default] HardBreach, SoftPause }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TrailingLockMode {
    #[default]
    None,
    AtInitialWhenProfitReachesLoss,
    AtAmountOnFirstPayout { lock_usd: Decimal },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ConsistencyRule {
    MaxDayShare {
        max_day_share_pct: Decimal,
        target_profit_usd: Decimal,
    },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LucidScaleDllConfig {
    pub base_dll_usd: Decimal,        // 1200.00
    pub trigger_balance_usd: Decimal, // 52100.00
    pub peak_above_pct: Decimal,      // 0.60
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutRuleConfig {
    pub min_winning_days: u32,                // Flex Funded: 5, Pro Funded: 0
    pub min_winning_day_usd: Decimal,         // Flex Funded: 150.00, Pro Funded: 0.00
    pub cycle_days: Option<u32>,              // Pro Funded: Some(3)
    pub cycle_profit_target_usd: Option<Decimal>, // Pro Funded: Some(500.00)
    pub payout_buffer_usd: Decimal,           // Flex Funded: 0.00, Pro Funded: 2100.00
    pub payout_share_pct: Decimal,            // Flex Funded: 0.50, Pro Funded: 1.00
    pub max_payout_first_usd: Decimal,        // 2000.00
    pub max_payout_subsequent_usd: Decimal,   // Flex: 2000.00, Pro: 2500.00
    pub max_payouts_to_live: Option<u32>,     // Flex Funded: Some(5)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScalingTier {
    pub min_profit_usd: Decimal,
    pub max_mini_contracts: u32,
    pub max_micro_contracts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFlatWindow {
    pub timezone: String,          // "America/New_York"
    pub entry_halt_local: String,  // "16:30"
    pub force_flat_local: String,  // "16:40"
    pub firm_cutoff_local: String, // "16:45"
    pub reopen_local: String,      // "18:00"
    pub reopen_weekday_start: String, // "Sun"
    pub cutoff_weekday_end: String,   // "Fri"
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicroscalpGuardConfig {
    pub max_hold_seconds: u64,          // 5
    pub warn_profit_share_pct: Decimal, // 0.25
    pub halt_profit_share_pct: Decimal, // 0.40
    pub min_exit_hold_seconds: u64,     // 10
}
```
New `#[serde(default)]` fields on `PropFirmProfile`:
- `pub broker_kind: BrokerKind` (default `Mt5`)
- `pub drawdown_mode: DrawdownMode` (default `IntradayTrailing`)
- `pub daily_loss_kind: DailyLossKind` (default `HardBreach`)
- `pub daily_loss_limit_usd: Option<Decimal>` (default `None`)
- `pub max_overall_loss_usd: Option<Decimal>` (default `None`)
- `pub trailing_lock_mode: Option<TrailingLockMode>` (default `None`; effective helper returns `AtInitialWhenProfitReachesLoss` when `None && trailing_lock_at_initial`)
- `pub consistency_rule: Option<ConsistencyRule>` (default `None`; effective helper constructs `MaxDayShare` from legacy `max_day_share_pct` & `initial_balance * target_payout_profit_pct` when `None`)
- `pub lucid_scale_dll: Option<LucidScaleDllConfig>`
- `pub profit_target_usd: Option<Decimal>`
- `pub payout_rule: Option<PayoutRuleConfig>`
- `pub scaling_tiers: Vec<ScalingTier>` (empty = uncapped)
- `pub session_flat_window: Option<SessionFlatWindow>`
- `pub microscalp_guard: Option<MicroscalpGuardConfig>`
- `pub news_blackout_enabled: bool` (default `true` via `fn default_true() -> bool { true }`)
- `pub inactivity_max_days: Option<u32>` (default `None`)
- `pub inactivity_min_net_pnl_usd: Decimal` (default `Decimal::ONE`)
- `pub max_group_risk_pct: Option<Decimal>` (default `None`; falls back to `max_currency_exposure_pct`)

Helper methods on `PropFirmProfile`:
- `pub fn effective_daily_loss_limit_usd(&self, sod_equity: Decimal) -> Decimal`
- `pub fn effective_max_overall_loss_usd(&self) -> Decimal`
- `pub fn effective_trailing_lock_mode(&self) -> TrailingLockMode`
- `pub fn effective_consistency_rule(&self) -> ConsistencyRule`
- `pub fn effective_max_group_risk_pct(&self) -> Decimal`

Validation rules in `PropFirmProfile::validate()`:
- Validate `session_flat_window` parses `HH:MM`, timezone parses via `parse_tz`, and `entry_halt_local < force_flat_local < firm_cutoff_local < reopen_local`.
- Validate `scaling_tiers` strictly sorted ascending by `min_profit_usd` and `max_micro_contracts >= max_mini_contracts`.
- Validate `microscalp_guard`: `0 < warn_profit_share_pct < halt_profit_share_pct <= 1`, `max_hold_seconds >= 1`, `min_exit_hold_seconds >= max_hold_seconds`.
- Validate `lucid_scale_dll`: `base_dll_usd > 0`, `trigger_balance_usd >= initial_balance`, `0 < peak_above_pct <= 1`.
- Allow `ConsistencyRule::None` without requiring legacy `max_day_share_pct` > 0 (keep legacy field defaulted to `1.00` in Lucid TOMLs where consistency is `None`).
- Keep `0 < default_risk <= max_trade <= max_currency (or max_group) <= max_total`.

### 2.5 Four Lucid Profile TOMLs (`config/prop_firms/*.toml`)
Shared `$50K` Lucid settings: `firm = "Lucid Trading"`, `account_currency = "USD"`, `initial_balance = "50000.00"`, `reset_timezone = "America/New_York"`, `broker_kind = "nt8"`, `drawdown_mode = "eod_trailing"`, `daily_loss_kind = "soft_pause"`, `daily_loss_limit_usd = "1200.00"`, `daily_loss_limit_pct = "0.0240"`, `daily_loss_half_risk_pct = "0.0060"`, `daily_loss_entry_halt_pct = "0.0120"`, `daily_loss_flatten_pct = "0.0180"`, `max_overall_loss_usd = "2000.00"`, `max_overall_loss_pct = "0.0400"`, `overall_dd_half_risk_pct = "0.0200"`, `overall_dd_entry_halt_pct = "0.0300"`, `trailing_lock_at_initial = false`, `daily_profit_lock_enabled = false`, `news_blackout_enabled = false`, `news_buffer_minutes = 0`, `inactivity_max_days = 30`, `inactivity_min_net_pnl_usd = "1.00"`, `max_open_positions = 2`, `session_flat_window` (`America/New_York`, `16:30`/`16:40`/`16:45`/`18:00`, `Sun`/`Fri`), `microscalp_guard` (`5`s, `0.25`, `0.40`, `10`s).

Per-profile deltas:
| Profile ID | `program_type` | Risk Budgets (`default`/`max_trade`/`max_group`/`max_total`) | `profit_target_usd` | `trailing_lock_mode` | `consistency_rule` | `lucid_scale_dll` | `scaling_tiers` | `payout_rule` |
|---|---|---|---|---|---|---|---|---|
| `lucid_flex_50k_eval` | `futures_eval` | `0.0025`/`0.0040`/`0.0060`/`0.0080` | `3000.00` | `none` | `max_day_share` (`0.40`, `3000.00`) | `None` | `$0: 2/20`, `$1000: 3/30`, `$2000: 4/40` | `None` |
| `lucid_flex_50k_funded` | `futures_funded` | `0.0015`/`0.0025`/`0.0040`/`0.0060` | `None` | `at_amount_on_first_payout { lock_usd = "50100.00" }` | `none` | `None` | `$0: 2/20`, `$1000: 3/30`, `$2000: 4/40` | `5` days `>= $150`, buffer `$0`, `50%`, caps `$2000/$2000`, `5` to live |
| `lucid_pro_50k_eval` | `futures_eval` | `0.0025`/`0.0040`/`0.0060`/`0.0080` | `3000.00` | `none` | `none` | `None` | `[]` (full 4/40) | `None` |
| `lucid_pro_50k_funded` | `futures_funded` | `0.0015`/`0.0025`/`0.0040`/`0.0060` | `None` | `none` | `max_day_share` (`0.40`, `2100.00`) | `$1200` / `$52100` / `0.60` | `[]` (full 4/40) | `0` days, `3`-day cycle `$500`, buffer `$2100`, `100%`, caps `$2000/$2500` |

*(For `daily_profit_lock_enabled`: set `true` on `lucid_flex_50k_eval` and `lucid_pro_50k_funded` where `40%` consistency applies; `false` on `lucid_flex_50k_funded` and `lucid_pro_50k_eval`.)*

### 2.6 `crates/pg-core/src/clock.rs`
```rust
#[must_use]
pub fn cme_session_at(utc_now: DateTime<Utc>) -> CmeSession;
// Fri 17:00..Sun 18:00 ET => WeekendClosed
// Mon-Thu 17:00..18:00 ET => MaintenanceBreak
// Mon-Fri 16:40..17:00 ET => LucidFlatWindow
// Mon-Fri 09:30..16:00 ET => Rth
// Remaining open hours    => Globex

#[must_use]
pub fn cme_trading_date(utc_now: DateTime<Utc>) -> NaiveDate;
// Converts to America/New_York; if time >= 18:00:00, returns next calendar date.

#[must_use]
pub fn parse_hhmm(raw: &str) -> Option<(u32, u32)>;

#[must_use]
pub fn is_in_flat_window(utc_now: DateTime<Utc>, win: &SessionFlatWindow) -> (bool /*entry_halt*/, bool /*force_flat*/);

#[must_use]
pub fn seconds_until_cutoff(utc_now: DateTime<Utc>, win: &SessionFlatWindow) -> Option<i64>;
```
Mandatory tests: US spring-forward (`2026-03-08`) and fall-back (`2026-11-01`) DST transitions, Sunday `17:59 ET` closed vs `18:00 ET` open belonging to Monday trading date, Fri `16:30` entry halt, `16:40` force-flat, `16:45` cutoff, `17:00` maintenance/weekend close.

### 2.7 `crates/pg-core/src/ticket.rs`
Preserve all existing fields and `SignalTicket::build(...)` signature (backward compatible). Add with `#[serde(default)]`:
- On `SignalTicket`: `pub correlation_group: Option<CorrelationGroup>`, `pub estimated_rt_fees_usd: Decimal`, plus `pub fn contracts_u32(&self) -> Option<u32>`.
- On `OpenPosition`: `pub correlation_group: Option<CorrelationGroup>`, `pub micro_equivalent_count: u32` (default `0`; populated for futures).

---

## 3. Phase 2 — `pg-compliance` (Single Source of Truth)

### 3.1 `crates/pg-compliance/src/state.rs`
Extend `AccountComplianceState` with `#[serde(default)]` fields (defaults initialized properly in `new()`):
- `pub eod_balance_hwm: Decimal` (updated **strictly** on session EOD close/rollover — never intraday)
- `pub mll_locked_at_usd: Option<Decimal>` (`initial_balance` for FundingPips lock; `50100.00` on LucidFlex `record_payout_request`)
- `pub soft_dll_tripped: bool` (cleared on session reopen `18:00 ET`)
- `pub eval_passed: bool`
- `pub payout_count: u32`
- `pub cycle_start_date: NaiveDate`
- `pub cycle_profit_usd: Decimal`
- `pub cycle_daily_pnl: BTreeMap<NaiveDate, Decimal>` (for per-cycle consistency tracking)
- `pub last_nonzero_trade_date: Option<NaiveDate>`
- `pub microscalp_profit_usd: Decimal` (net PnL of winning trades with `hold_secs <= max_hold_seconds`)
- `pub total_positive_trade_profit_usd: Decimal` (sum of positive net PnL across all closed trades)
- `pub microscalp_halt_latched: bool` (sticky; requires explicit human reset)

New methods on `AccountComplianceState`:
```rust
pub fn sync_eod_close(&mut self, profile: &PropFirmProfile, closed_balance: Decimal, session_date: NaiveDate) -> Result<(), ComplianceError>;
pub fn active_daily_loss_limit_usd(&self, profile: &PropFirmProfile) -> Result<Decimal, ComplianceError>; // handles LucidScale DLL
pub fn record_closed_trade(&mut self, profile: &PropFirmProfile, hold_secs: u64, net_pnl_usd: Decimal, closed_at_utc: DateTime<Utc>) -> Result<(), ComplianceError>;
pub fn record_payout_request(&mut self, profile: &PropFirmProfile, requested_usd: Decimal, now_utc: DateTime<Utc>) -> Result<(), ComplianceError>;
pub fn clear_microscalp_latch(&mut self); // explicit human reset only
pub fn days_until_inactivity_deletion(&self, profile: &PropFirmProfile, today: NaiveDate) -> Option<i64>;
pub fn microscalp_profit_share_pct(&self) -> Decimal;
```
Rules:
- For `DrawdownMode::EodTrailing`: `sync_equity(...)` MUST NOT advance `eod_balance_hwm` intraday; `eod_balance_hwm` updates ONLY in `sync_eod_close(...)` or when rolling from `last_trade_date` to a new CME session date using `current_balance` (closed balance, never floating equity!).
- When `mll_locked_at_usd` is `Some(lock)`: `trailing_floor = raw_floor.min(lock)` (or `lock` if permanently locked). For `LucidPro` Funded (no lock), floor stays `eod_balance_hwm - max_overall_loss_usd` across payouts (never moves down).
- `sync_equity` checks `profile.profit_target_usd`: when Eval closed balance >= `initial_balance + target`, sets `eval_passed = true`.
- `record_closed_trade`: if `net_pnl_usd.abs() >= profile.inactivity_min_net_pnl_usd`, updates `last_nonzero_trade_date`; if `net_pnl_usd > 0`, adds to `total_positive_trade_profit_usd`, and if `hold_secs <= cfg.max_hold_seconds`, adds to `microscalp_profit_usd` and latches `microscalp_halt_latched = true` when share `>= halt_profit_share_pct`.

### 3.2 `crates/pg-compliance/src/consistency.rs`
Extend `ConsistencySnapshot` (keeping all existing fields) with `#[serde(default)]`:
- `pub consistency_enabled: bool`
- `pub lifetime_best_day_share_pct: Decimal` (always reported alongside cycle share on `LucidPro` Funded)
- `pub payout_buffer_met: bool`
- `pub cycle_days_elapsed: u32`
- `pub cycle_profit_usd: Decimal`
- `pub withdrawable_payout_usd: Decimal`
- `pub payout_count: u32`
- `pub eval_passed: bool`
- `pub days_until_inactivity_deletion: Option<i64>`

Type alias `pub type PayoutSnapshot = ConsistencySnapshot;` for clarity without breaking callers.
When `ConsistencyRule::None`, `best_day_share_pct = 0`, `daily_profit_locked = false`, no divide-by-zero ever.

### 3.3 `crates/pg-compliance/src/evaluator.rs`
Exact precedence order in `evaluate_compliance(...)` (keep signature unchanged!):
1. **`Breached`:** `current_equity <= trailing_floor_usd`, OR (`daily_loss_kind == HardBreach && daily_loss_used_usd >= active_dll_usd`).
2. **`EmergencyFlatten`:** (`daily_loss_kind == SoftPause && daily_loss_used_usd >= active_dll_usd` — sets `state.soft_dll_tripped = true`, **never** sets `Breached` as long as `current_equity > trailing_floor_usd`!), OR `daily_loss_used_pct >= profile.daily_loss_flatten_pct`, OR inside `force_flat_local..firm_cutoff_local`.
3. **`EntryHalted` / `DailyProfitLocked`:** `state.soft_dll_tripped`, `state.eval_passed`, `state.microscalp_halt_latched`, inside `entry_halt_local..reopen_local` (or `WeekendClosed`/`MaintenanceBreak`), `ConsistencyRule::MaxDayShare` daily profit lock, `overall_dd_used_pct >= overall_dd_entry_halt_pct`, `daily_loss_used_pct >= daily_loss_entry_halt_pct`, OR (`profile.news_blackout_enabled && news_blocked`).
4. **`CautionHalfRisk`:** `daily_loss_used_pct > half_risk` OR `overall_dd_used_pct > half_risk` (`risk_multiplier = 0.5`).
5. **`Safe`:** `risk_multiplier = 1.0`.

When `profile.news_blackout_enabled == false`, `news_gate = NewsGate::Clear` even if `news_status` is `Stale` or `Unavailable`.

Add new fields (with `#[serde(default)]`) to `ComplianceDecision`:
- `pub active_daily_loss_limit_usd: Decimal`
- `pub soft_dll_tripped: bool`
- `pub in_entry_halt_window: bool`
- `pub in_force_flat_window: bool`
- `pub seconds_until_flat_cutoff: Option<i64>`
- `pub microscalp_profit_share_pct: Decimal`
- `pub microscalp_halt_latched: bool`
- `pub mll_locked_at_usd: Option<Decimal>`
- `pub eval_passed: bool`
- `pub days_until_inactivity_deletion: Option<i64>`

---

## 4. Phase 3 — `pg-risk` (Integer Sizing, Scaling Tiers, Correlation & Anti-Hedging)

### 4.1 `crates/pg-risk/src/sizing.rs`
Keep `SizingInput` and `compute_lot_size` working unchanged for FX, and add optional fields (or a companion `FuturesSizingInput` calling shared logic):
```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesSizingInput<'a> {
    pub effective_equity: Decimal,
    pub base_risk_pct: Decimal,
    pub max_risk_pct: Decimal,
    pub compliance_risk_multiplier: Decimal,
    pub instrument_risk_factor: Decimal,
    pub max_contracts_cap: u32,
    pub remaining_dll_room_usd: Option<Decimal>,
    pub remaining_mll_room_usd: Option<Decimal>,
    pub direction: Direction,
    pub entry_price: Decimal,
    pub stop_loss: Decimal,
    pub instrument: &'a FuturesInstrumentConfig,
    pub stops_level_ticks: u32,
}

pub fn compute_futures_contracts(input: &FuturesSizingInput<'_>) -> Result<SizingResult, RiskError>;
```
Formula:
- `loss_per_contract_usd = ticks_at_risk * tick_value_usd + instrument.round_trip_fees_per_contract_usd()`.
- `effective_budget = min(equity * effective_risk_pct, remaining_dll_room_usd, remaining_mll_room_usd)` (clamped `>= 0`).
- Floor `effective_budget / loss_per_contract_usd` to `volume_step` (`1`), capped by `min(volume_max, max_contracts_cap)`.
- If `< volume_min` (`1`), return `final_lot_size = 0`, `actual_risk_usd = 0.00`, explicit `skip_reason`.

### 4.2 `crates/pg-risk/src/exposure.rs`
Keep `CurrencyExposureMatrix` intact. Add:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GroupExposureEntry {
    pub long_risk_pct: Decimal,
    pub short_risk_pct: Decimal,
    pub total_risk_pct: Decimal,
    pub micro_equivalents: u32,
    pub position_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrelationExposureMatrix {
    pub by_group: BTreeMap<CorrelationGroup, GroupExposureEntry>,
    pub total_open_risk_pct: Decimal,
    pub total_micro_equivalents: u32,
    pub position_count: usize,
}

impl CorrelationExposureMatrix {
    pub fn empty() -> Self;
    pub fn from_positions(positions: &[OpenPosition]) -> Self;
    pub fn group(&self, g: CorrelationGroup) -> GroupExposureEntry;
    pub fn has_opposing_direction(&self, g: CorrelationGroup, candidate: Direction) -> bool;
    pub fn with_candidate(&self, g: CorrelationGroup, direction: Direction, risk_pct: Decimal, micro_eq: u32) -> Self;
}
```
Anti-hedging snapshot type for cross-account coordination:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiblingAccountExposure {
    pub account_id: String,
    pub healthy: bool, // false when bridge disconnected or stale
    pub open_groups: BTreeMap<CorrelationGroup, Vec<Direction>>,
    pub unknown_exposure_groups: Vec<CorrelationGroup>, // fail-closed when disconnected/stale
}

pub fn check_anti_hedging(
    group: CorrelationGroup,
    candidate_direction: Direction,
    intra_positions: &[OpenPosition],
    sibling_accounts: &[SiblingAccountExposure],
) -> Vec<String>; // non-empty => reject entry (fail-closed)
```

### 4.3 `crates/pg-risk/src/guard.rs`
Add scaling tier resolver:
```rust
#[must_use]
pub fn resolve_scaling_cap_micros(closed_profit_usd: Decimal, tiers: &[ScalingTier]) -> Option<u32>;
// Returns Some(tier.max_micro_contracts) for highest tier where closed_profit_usd >= tier.min_profit_usd.
// Returns None when tiers is empty (uncapped).
```
Add `FuturesRiskGuardContext<'a>` and `FuturesRiskGuardOutcome` + `RiskGuard::evaluate_futures_entry(ctx: &FuturesRiskGuardContext<'_>) -> Result<FuturesRiskGuardOutcome, RiskError>`:
1. Compliance gate (`can_open_new_entry`, flat window, soft DLL, microscalp latch, eval_passed).
2. Stale tick & spread check (in price units).
3. `max_open_positions` & `max_trades_per_day`.
4. Anti-hedging check (`check_anti_hedging`) across **both** intra-account positions (including manual) AND `sibling_accounts` (fail-closed if sibling disconnected/stale).
5. Scaling tier resolver (`open_micro_eq + candidate_micro_eq <= cap`).
6. Fee-inclusive integer contract sizing capped by `remaining_dll_room_usd` and `remaining_mll_room_usd`.
7. Group risk cap (`effective_max_group_risk_pct()`) and total open risk cap (`max_total_open_risk_pct`).
8. Returns `SignalTicket` with `correlation_group = Some(...)`, `estimated_rt_fees_usd = final_contracts * rt_fees`, and exact `actual_risk_usd`.

---

## 5. Phase 4 — `pg-engine::port`, Wall-Clock Auto-Flat, Coordinator & `pg-nt8-bridge`

### 5.1 `crates/pg-engine/src/port.rs`
Broker-agnostic execution contract (shared by `SimExecutionPort`, `Mt5ExecutionAdapter`, and `Nt8ExecutionPort`):
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBrokerPosition {
    pub ticket_or_id: String,
    pub symbol: String,
    pub direction: Direction,
    pub quantity: Decimal,
    pub open_price: Decimal,
    pub stop_loss: Decimal,
    pub take_profit: Option<Decimal>,
    pub opened_at_utc: DateTime<Utc>,
    pub tag: String, // magic number or NT8 signal tag
    pub correlation_group: Option<CorrelationGroup>,
    pub micro_equivalent_count: u32,
    pub manual: bool,
    pub unrealized_pnl_usd: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBrokerFill {
    pub fill_id: String,
    pub symbol: String,
    pub tag: String,
    pub direction: Direction,
    pub quantity: Decimal,
    pub price: Decimal,
    pub closed_at_utc: DateTime<Utc>,
    pub hold_duration_secs: u64,
    pub gross_pnl_usd: Decimal,
    pub commission_usd: Decimal,
    pub fees_usd: Decimal,
}

impl PortBrokerFill {
    pub fn net_pnl_usd(&self) -> Decimal { self.gross_pnl_usd + self.commission_usd + self.fees_usd }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortReconciliationReport {
    pub managed_positions: Vec<PortBrokerPosition>,
    pub manual_positions: Vec<PortBrokerPosition>,
    pub unprotected_ids: Vec<String>,
    pub anti_hedge_violations: Vec<String>,
    pub net_realized_pnl_usd: Decimal,
    pub total_commission_usd: Decimal,
    pub total_fees_usd: Decimal,
    pub safe_to_resume_entries: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandshakeInfo {
    pub broker_kind: BrokerKind,
    pub account_name: String,
    pub is_sim_or_demo: bool,
    pub server_tz: String,
    pub protocol_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionEvent {
    Heartbeat { at_utc: DateTime<Utc> },
    Tick { symbol: String, bid: Decimal, ask: Decimal, at_utc: DateTime<Utc> },
    BarClosed(UtcBar),
    Fill(PortBrokerFill),
    Disconnected { reason: String },
}

pub trait ExecutionPort: Send {
    fn broker_kind(&self) -> BrokerKind;
    fn handshake(&mut self) -> Result<HandshakeInfo, String>;
    fn reconcile(&mut self) -> Result<PortReconciliationReport, String>;
    fn fetch_symbol_spec(&mut self, symbol: &str) -> Result<LiveSymbolSpec, String>;
    fn fetch_closed_bars(&mut self, symbol: &str, tf: Timeframe, limit: usize) -> Result<Vec<UtcBar>, String>;
    fn submit_bracket_entry(&mut self, ticket: &SignalTicket) -> Result<String, String>;
    fn modify_stop_loss(&mut self, symbol: &str, tag: &str, new_sl: Decimal) -> Result<(), String>;
    fn close_position(&mut self, symbol: &str, tag: &str, reason: &str) -> Result<(), String>;
    fn flatten_all(&mut self, reason: &str) -> Result<(), String>;
    fn drain_events(&mut self) -> Result<Vec<ExecutionEvent>, String>;
}
```
- `crates/pg-engine/src/sim_port.rs`: `pub struct SimExecutionPort` implementing `ExecutionPort` deterministically for bar/tick replay with tick fills, fees, bracket SL/TP triggers, and `16:40 ET` auto-flat.
- `crates/pg-mt5-bridge/src/port_adapter.rs`: Thin adapter wrapping existing `pg-mt5-bridge` types (`ReconciliationReport` <-> `PortReconciliationReport`, `validate_favorable_sltp_ratchet`). Keep existing `pg-mt5-bridge` public API intact!

### 5.2 `crates/pg-engine/src/orchestrator.rs` & `coordinator.rs`
- Add `DeferredExit { symbol: String, tag: String, reason: String, execute_after_utc: DateTime<Utc> }` queue inside `AccountOrchestrator`.
- Add `pub fn on_timer_tick<S: StateStore>(&mut self, now_utc: DateTime<Utc>, current_balance: Decimal, current_equity: Decimal, open_positions: &[PortBrokerPosition], store: &mut S) -> Result<Vec<EngineOrderAction>, EngineError>`:
  1. Runs `evaluate_compliance` (catches `16:40 ET` force-flat and soft-DLL breaches even during zero-bar/illiquid gaps).
  2. Executes immediate `EmergencyFlattenAll` on `should_emergency_flatten`.
  3. Fires any `DeferredExit` whose `now_utc >= execute_after_utc` (drops if position already closed by SL/TP).
  4. Persists compliance state on change.
- Non-emergency `StrategyDecision::Exit`: if `microscalp_guard` is set AND `now_utc - opened_at_utc < min_exit_hold_seconds`, enqueue `DeferredExit` instead of closing immediately. Emergency flatten, soft-DLL flatten, broker SL, and `16:40 ET` flat NEVER wait.
- Record every `PortBrokerFill` via `AccountOrchestrator::on_fill(&mut self, fill: &PortBrokerFill, store: &mut S)` -> calls `compliance_state.record_closed_trade(...)` and persists atomically.
- Enforce one strategy owner per `(account_id, contract)` for netting futures.
- New `crates/pg-engine/src/coordinator.rs`: `pub struct CrossAccountCoordinator` tracking live `SiblingAccountExposure` across all managed accounts (with stale heartbeat detection -> marks sibling `healthy = false` so anti-hedging fails closed on unknown groups).

### 5.3 New Crate `crates/pg-nt8-bridge` & `ninjatrader/ProtoGenNt8Bridge.cs`
Add `"crates/pg-nt8-bridge"` to `Cargo.toml` workspace members and `pg-nt8-bridge = { path = "crates/pg-nt8-bridge" }` to workspace dependencies.
Modules (matching `pg-mt5-bridge` framing, size caps, timeouts, `schema_version = 1`):
- `src/error.rs`: `Nt8BridgeError` (`thiserror`).
- `src/protocol.rs`: Newline-delimited JSON request/response envelopes for commands: `handshake`, `reconcile_state`, `get_symbol_spec`, `fetch_bars`, `submit_entry_bracket`, `modify_sl`, `close_position`, `flatten_all`, plus unsolicited events: `heartbeat`, `tick`, `bar_closed`, `execution_fill`.
- `src/guard.rs`: `Nt8HandshakePolicy { expected_account: String, require_sim: bool /* default true */ }`, loopback-only `127.0.0.1` check, mandatory bracket SL validation on entry, favorable-only SL ratchet check, explicit contract symbol validation (e.g., `MESM26`).
- `src/server.rs` / `src/client.rs`: Loopback TCP listener/client with immediate `reconciled = false` on disconnect or unprotected position.
- `src/lib.rs`: Public exports + `Nt8ExecutionPort` adapter implementing `pg_engine::ExecutionPort` (or put adapter in `pg-engine` if avoiding circular deps — **lock:** `pg-engine` depends on `pg-nt8-bridge`, or `pg-nt8-bridge` exposes `Nt8BridgeClient` and `pg-engine/src/nt8_adapter.rs` implements `ExecutionPort` to keep DAG acyclic!).
- `ninjatrader/ProtoGenNt8Bridge.cs`: NinjaTrader 8 AddOn/Strategy C# file using `System.Net.Sockets.TcpListener` on `127.0.0.1` (zero DLLs), `SIM` account prefix interlock by default, native OCO bracket Stop-Loss order submission, reconnect hygiene.
- Mock TCP peer integration tests in `crates/pg-nt8-bridge/tests/mock_nt8_peer.rs`: handshake, `SIM` interlock rejection, unprotected position halt, disconnect fail-closed, bracket SL validation, favorable-only SL ratchet.

---

## 6. Phase 5 — `pg-data`, `pg-backtest` & `pg-strategy`

### 6.1 `crates/pg-data/src/databento.rs`
- Add `pub symbol_contract: Option<String>` (with `#[serde(default)]`)? No, keep `UtcBar` minimal/unchanged and return roll metadata alongside bars:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesBarSeries {
    pub root_symbol: String,              // "MES", "MNQ", "MGC"
    pub bars: Vec<UtcBar>,                // M1 UTC bars
    pub roll_indices: Vec<usize>,         // Indices where underlying contract changed
    pub contract_symbols: Vec<String>,    // Parallel contract symbol per bar
}

pub fn load_databento_ohlcv_1m(path: &Path, root_symbol: &str) -> Result<FuturesBarSeries, DataError>;
pub fn load_databento_ohlcv_1m_from_reader<R: Read>(reader: R, root_symbol: &str) -> Result<FuturesBarSeries, DataError>;
```
- Strict UTC RFC3339 / ISO-8601 `Z` / `+00:00` timestamp parsing (refuse tz-naive inputs).
- Supports Databento `GLBX.MDP3` `ohlcv-1m` continuous (`*.v.0`) CSV columns (`ts_event`, `open`, `high`, `low`, `close`, `volume`, `symbol`).
- Detects contract transitions across `symbol` column into `roll_indices`.
- Resample helper reuses existing `pg-data::resample` (`M1 -> M5 / M15 / H1`) preserving `is_closed_at` zero-lookahead check.
- Synthetic CSV fixtures in `crates/pg-data/tests/fixtures/` for CI/E2E testing (no live data claim!).

### 6.2 `crates/pg-backtest`
- `src/futures_cost.rs`:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuturesCostModel {
    pub slippage_ticks_per_side: Decimal, // default 1
    pub cost_stress_mult: Decimal,        // 1.0 baseline, 1.5 stress
}
impl FuturesCostModel {
    pub fn stressed_15x(&self) -> Self;
    pub fn spread_price(&self, inst: &FuturesInstrumentConfig, observed_spread_ticks: Option<u32>) -> Decimal;
    pub fn slippage_price(&self, inst: &FuturesInstrumentConfig) -> Decimal;
    pub fn round_trip_fees_usd(&self, inst: &FuturesInstrumentConfig, contracts: u32) -> Decimal;
    // swap is always 0
}
```
- `src/futures_runner.rs`: Drives closed bars + `16:40 ET` auto-flat + `17:00 ET` EOD close (`sync_eod_close`) + roll-boundary force-flat through exact `pg-compliance` & `pg-risk` (EOD MLL, soft DLL, scaling tiers, `<=5s` microscalp profit share).
- `src/monte_carlo.rs`: Add `pub fn simulate_lucid_survival(trade_r_multiples: &[Decimal], profile: &PropFirmProfile, cfg: &MonteCarloConfig) -> MonteCarloResult` supporting EOD trailing MLL, soft DLL pause, LucidFlex `$50,100` payout lock, `5` winning days `>= $150`, and `3`-day `$500` cycle / `$2,100` buffer rules. Keep `simulate_prop_survival` intact for FX.
- `src/gate.rs`: Extend `PromotionGateInput` (preserving backwards-compatible helper or default fields):
  - `pub swap_required: bool` (`true` for FX, `false` for futures)
  - `pub max_dd_cap_pct: Decimal` (`0.0300` FX, `0.0240` futures = `60%` of Lucid's `4%` MLL)
  - `pub min_instruments_required: usize` (`3` multi-instrument default; `1` explicit single-instrument opt-in)
  - `pub single_instrument_only: bool` (when `true`, output labels verdict `"SINGLE_INSTRUMENT"` explicitly)
  - `pub microscalp_profit_share_pct: Decimal` (must be `== 0` or strictly `< halt` threshold for futures)
  - `pub simulated_breaches: usize` (must be `0`)

### 6.3 `crates/pg-strategy`
All 3 futures candidates operate on closed `M5`/`M15` bars via a `FuturesStrategy` trait (mirroring `Strategy` but taking `&FuturesInstrumentConfig` so no fake FX currency pairs are constructed), mandatory ATR Stop-Loss, target holds of minutes to hours, flat by `16:15 ET` (engine hard-flat at `16:40 ET`):
- `crates/pg-strategy/src/futures_traits.rs`: `FuturesStrategy`, `FuturesStrategyContext<'a>`
- `crates/pg-strategy/src/futures/ny_orb_trend.rs`: `NyOrbTrendStrategy` (`MES`, `MNQ`; ORB `09:30–10:00 ET`, entries `10:00–13:30 ET`, max 2/day, flat `16:15 ET`)
- `crates/pg-strategy/src/futures/vwap_prevday_fade.rs`: `VwapPrevDayFadeStrategy` (`MES`, `MGC`; entries `09:45–14:30 ET`, ATR exhaustion filter, flat `16:15 ET`)
- `crates/pg-strategy/src/futures/gold_ny_pullback.rs`: `GoldNyPullbackStrategy` (`MGC`; entries `08:20–13:00 ET`, ATR pullback + favorable trail, flat `16:15 ET`)
- Include an end-to-end synthetic fixture pipeline test in `crates/pg-backtest/tests/futures_e2e_synthetic.rs` verifying: synthetic Databento CSV -> resample -> strategy -> compliance -> risk -> futures cost model -> gate (explicitly annotated as pipeline test, NOT strategy viability!).

---

## 7. Phase 6 — `pg-server`, `pg-mcp` & `ui/`

### 7.1 `crates/pg-server`
- **Remove hardcoded `"fundingpips_zero_25k"` defaults:**
  - `src/routes/quant.rs`: make `firm_profile_id: String` required (no `default_profile()`); return `400 Bad Request` if missing/empty.
  - `src/state.rs`: stop silently seeding `"fundingpips_zero_25k"` unless explicitly enabled via env flag `PG_SEED_DEMO_ACCOUNT=1` (keep unit tests explicitly creating their account).
  - `src/sqlite_store.rs`: remove hardcoded fallback profile ID on deserialization/migration defaults; return error if missing.
- **Additive SQLite migration `crates/pg-server/migrations/0003_lucid_futures.sql`:**
  - Columns added safely (`ALTER TABLE ... ADD COLUMN`) on `accounts` (`broker_kind`, `account_phase`), `bridge_snapshots` (`fees_usd`, `correlation_group`), and compliance/trade tables (`eod_balance_hwm`, `mll_locked_at_usd`, `soft_dll_tripped`, `eval_passed`, `payout_count`, `cycle_start_date`, `cycle_profit_usd`, `last_nonzero_trade_date`, `microscalp_profit_usd`, `total_positive_trade_profit_usd`, `microscalp_halt_latched`, `hold_duration_secs`).
  - New table `shared_open_positions` (`account_id`, `position_id`, `symbol`, `correlation_group`, `direction`, `micro_equivalent_count`, `manual`, `healthy`, `updated_at_utc`) backing `CrossAccountCoordinator`.
- **API response extensions (`compliance_view.rs` & `routes/accounts.rs`):** expose all new Lucid `ComplianceDecision` + `ConsistencySnapshot` + scaling tier + correlation/anti-hedging + bridge kind fields.

### 7.2 `crates/pg-mcp`
- Strictly **read-only** (zero write/order/close/limit-edit tools!).
- `src/handlers.rs` lines 424 & 475: remove hardcoded `prop_firms/fundingpips_zero_25k.toml`; require explicit `account_id` or `firm_profile_id` and return typed MCP error when omitted.
- Extend `src/brief.rs` snapshots with read-only Lucid fields: `drawdown_mode`, `eod_balance_hwm`, `mll_locked_at_usd`, `soft_dll_tripped`, `active_daily_loss_limit_usd`, `scaling_tier_cap_micros`, `seconds_until_flat_cutoff`, `winning_days` / `cycle_progress`, `microscalp_profit_share_pct`, `microscalp_halt_latched`, `days_until_inactivity_deletion`, `broker_kind`.

### 7.3 `ui/` (React + TypeScript + Vite + Tailwind)
- Update `ui/src/types/domain.ts` to match new multi-firm API fields (strict TypeScript, zero `any`).
- Account / firm profile switcher in header (`App.tsx`).
- Bridge badge showing `NT8 SIM` / `MT5 DEMO` / `SIM REPLAY` (`StatusBadge.tsx`, `OpsBridgeView.tsx`).
- Lucid compliance cards in `CommandCenterView.tsx` & `AccountsPayoutView.tsx`:
  - EOD trailing MLL floor + `$50,100` payout-lock indicator
  - Soft DLL room bar + tripped badge
  - Active scaling tier gauge (`X / Y` micro equivalents, `1 mini = 10 micro`)
  - Live `16:45 ET` auto-flat countdown timer (DST-aware from server UTC)
  - `5` winning days `>= $150` / `3`-day `$500` cycle tracker + `$2,100` buffer indicator
  - `<= 5s` microscalp profit-share meter + sticky latch warning
  - 30-day inactivity countdown
- Correlation-group exposure & anti-hedging panel in `ExposureMatrix.tsx` (displays intra- and cross-account directions per `CorrelationGroup` and stale/disconnected sibling alerts).

---

## 8. Pre-Live Gate Checklist (Human Sign-Off Required)
1. Confirm Lucid's `4:45 PM EST` cutoff DST behavior on portal (`America/New_York` vs fixed `UTC-5`).
2. Confirm `LucidPro` Funded LucidScale DLL floor below `$52,100` and whether `40%` consistency resets per cycle or lifetime.
3. Replace placeholder fees in `config/futures/{MES,MNQ,MGC}.toml` with live CQG/Tradovate or Rithmic schedule.
4. Obtain real Databento `GLBX.MDP3` `ohlcv-1m` (`*.v.0`) CSVs and pass untouched walk-forward OOS gate before any demo/funded strategy promotion.
5. Verify NT8 installation & `ProtoGenNt8Bridge.cs` compilation inside NinjaScript Editor on Windows 11 with `require_sim = true`.
