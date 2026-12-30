# ProtoGen Lucid Trading Completion-to-Merge Plan

**Starting point:** `feat/lucid-futures` @ `7947a85` (`main` untouched @ `c83bbb5`, tag `v1.0.0` @ `2504649`)
**Ending point:** Ready-for-review package presented to the user **before** merging `feat/lucid-futures` into `main` (target tag `v2.0.0`)
**Goal:** Complete Lucid Trading (CME Futures) end-to-end — close remaining runtime wiring gaps, verify live firm rules & broker fees, validate strategies honestly on real CME Databento data, prove NinjaTrader 8 `Sim101` execution end-to-end, and pass a full pre-merge review gate.

---

## Current Baseline (Already Verified on `feat/lucid-futures` @ `7947a85`)

- All **11 Rust crates** build with zero warnings (`cargo clippy --workspace --all-targets -- -D warnings`), `cargo fmt --check` passes, and **195/195 tests** pass.
- `ui/` passes `npm run lint` (`--max-warnings 0`) and `npm run build` (`tsc --noEmit && vite build`).
- `ninjatrader/ProtoGenNt8Bridge.cs` passed `csc.exe` compile-check against installed `NinjaTrader.{Core,Gui}.dll`.
- `config/prop_firms/fundingpips_zero_25k.toml` is unchanged vs `main`.
- `pg-mcp` remains strictly read-only (`EXPOSES_LIVE_ORDER_TOOLS = false`, `SQLITE_OPEN_READ_ONLY`, `FORBIDDEN_VERBS` intact).

### Real Gaps Uncovered Before Merge (Why This Plan Exists)
1. **`crates/pg-backtest/src/main.rs` (CLI)** still hardcodes `fundingpips_zero_25k.toml` and `InstrumentConfig` (no futures/Databento CLI mode yet).
2. **`crates/pg-server/src/routes/quant.rs`** still loads `{sym}_M15.csv` / `{sym}_H1.csv` FX data rather than routing futures profiles to Databento + `run_futures_backtest`.
3. **`crates/pg-server/src/main.rs` & `bridge_task.rs`** only run `spawn_demo_bridge_loop` (MT5); no `--broker nt8|sim` runner wires `Nt8ExecutionAdapter` / `SimExecutionPort`, `on_timer_tick` (`16:40 ET` auto-flat), or `CrossAccountCoordinator` + `shared_open_positions` into the live server loop.
4. **`config/futures/{MES,MNQ,MGC}.toml`** still hold placeholder commission/exchange/NFA fees.
5. **No real CME historical data** exists in `data/futures/` yet (Phase 5 E2E verified on synthetic fixtures only).
6. **`ninjatrader/ProtoGenNt8Bridge.cs`** is not yet installed in `%USERPROFILE%\Documents\NinjaTrader 8\bin\Custom\AddOns\` or tested live on `Sim101`.
7. **Open Lucid rule checks** (Spec Section 10) still need confirmation against Lucid's live Help Center.
8. **Docs & release checklist** (`docs/NT8_BRIDGE_PROTOCOL.md`, `docs/RESEARCH_FUTURES_REPORT.md`, `docs/RELEASE_CHECKLIST.md`) still reflect v1.0.0 FX/MT5 only.

---

## Phase A — Close Runtime Wiring Gaps (Code Complete)

*Dependencies: none. Items A1 and A2 can run in parallel.*

### A1. Futures Backtest CLI & Quant Lab API Wiring
**Files:**
- Modify: `crates/pg-backtest/src/main.rs`
- Modify: `crates/pg-server/src/routes/quant.rs`
- Tests: unit/CLI tests in `pg-backtest` + integration test in `crates/pg-server/tests/`

**Deliverables:**
- [ ] Add `--mode futures` (auto-detected when `--profile` points to a `futures_eval` / `futures_funded` profile) to `pg-backtest`:
  - Flags: `--profile <id|path>`, `--symbols MES,MNQ,MGC`, `--strategy ny_orb_trend|vwap_prevday_fade|gold_ny_pullback`, `--data-dir data/futures`, `--tf M5|M15`, `--start-year`, `--end-year`, `--walk-forward`, `--mc-sims <n>`, `--json`, `--out <file>`.
  - Loads Databento `GLBX.MDP3` `ohlcv-1m` (`{SYM}.v.0.csv`), resamples cleanly to `M5`/`M15` (+ `H1` HTF if needed), runs `run_futures_backtest`, `1.5x` cost stress, purged walk-forward OOS, `simulate_lucid_survival`, and `evaluate_promotion_gate` (`swap_required = false`, `max_dd_cap_pct = 0.0240`, explicit `MULTI_INSTRUMENT` vs `SINGLE_INSTRUMENT` label).
  - Never hardcodes `fundingpips_zero_25k.toml` when running futures.
  - Emits clear metric summary including `microscalp_profit_share_pct`, `simulated_breaches`, `roll_flattens`, `eod_flat_count`, `eval_pass_rate`, and `payout_survival_pct`.
- [ ] Update `crates/pg-server/src/routes/quant.rs`:
  - `GET /api/v1/quant/strategies` includes both FX strategies and the 3 futures strategies (`asset_class` / `market` tag).
  - `POST /api/v1/quant/run` inspects `profile.program_type`: routes `FuturesEval | FuturesFunded` through `data/futures/` + `run_futures_backtest` + `simulate_lucid_survival`, while preserving FX behavior unchanged.
- [ ] Verify: `cargo clippy -p pg-backtest -p pg-server --all-targets -- -D warnings` and `cargo test -p pg-backtest -p pg-server`.

### A2. Live NT8 & Sim Bridge Runner inside `pg-server`
**Files:**
- Create: `crates/pg-server/src/nt8_bridge_task.rs`
- Modify: `crates/pg-server/src/lib.rs`, `crates/pg-server/src/main.rs`
- Tests: `crates/pg-server/tests/nt8_sim_integration.rs`

**Deliverables:**
- [ ] Add CLI flags to `pg-server`:
  - `--broker mt5|nt8|sim` (default `mt5` only when `--bridge-port` is specified for backwards compatibility; refuse ambiguous flags).
  - `--nt8-host 127.0.0.1` (validated loopback-only), `--nt8-port 5559`, `--nt8-account <Sim101|...>`, `--contracts MESM26,MGCM26`, `--require-sim` (default `true`; refusing live accounts unless explicitly opted in with `--allow-live-account` + human warning).
- [ ] Implement `spawn_nt8_bridge_loop` and `spawn_sim_replay_loop` using `pg_engine::{AccountOrchestrator, CrossAccountCoordinator, ExecutionPort, Nt8ExecutionAdapter, SimExecutionPort}`:
  1. Connect & handshake with `require_sim = true` interlock and explicit account binding.
  2. Reconcile positions & fills **before** evaluating any bar; sync into `CrossAccountCoordinator` + SQLite `shared_open_positions` (including manual positions).
  3. On every closed bar: run `on_closed_futures_bar`, persist compliance state on change, execute `EngineOrderAction` via `ExecutionPort`.
  4. On a **1-second wall-clock timer tick**: run `on_timer_tick` so `16:40 ET` auto-flat, soft-DLL/emergency flatten, and deferred `10s` non-emergency exits execute even when no bar closes.
  5. On every execution fill: record `(hold_duration_secs, net_pnl_usd)` via `record_fill`, persist trade (`fees_usd`, `hold_duration_secs`, `correlation_group`) and updated compliance state atomically.
  6. On disconnect / unprotected position / DB error: set `reconciled = false`, mark sibling stale in `CrossAccountCoordinator` (fail-closed across accounts), emit audit event & WebSocket update.
  7. Push live `NT8 SIM` / `SIM REPLAY` bridge snapshots to `ui/` so `SAMPLE PREVIEW` switches off automatically when connected.
- [ ] Integration test (`nt8_sim_integration.rs`): test full mock NT8 TCP peer flow through `pg-server` (handshake, SIM interlock reject, unprotected manual halt, bracket entry + fill, `16:40 ET` timer auto-flat, disconnect fail-closed, restart hydration from SQLite).
- [ ] Verify: `cargo clippy -p pg-server --all-targets -- -D warnings`, `cargo test -p pg-server`.

---

## Phase B — Verify Live Lucid Rules & Broker Fee Schedules

*Dependencies: independent of Phase A; must complete before Phase C final verdicts and Phase D live testing.*

- [ ] **Check Lucid Trading's live Help Center / support** and record answers (with date checked) in `docs/superpowers/specs/2026-12-30-lucid-futures-design.md` Section 10:
  1. `4:45 PM` flat cutoff: follows `America/New_York` DST (`EDT`/`EST`) or fixed `UTC-5`?
  2. `50K LucidPro` Funded `LucidScale DLL` floor when peak EOD balance is between `$50,000` and `$52,100` (`$1,200` vs no DLL).
  3. `50K LucidPro` Funded `40%` consistency reset scope: per payout cycle vs account-lifetime.
  4. Re-verify `50K LucidFlex` Eval + Funded headline terms (`$3K` target, `$2K` EOD MLL, `$1,200` soft DLL, `$50,100` payout lock, `5` winning days `>= $150`, `50%` up to `$2,000`, `20/30/40` scaling, news allowed, `>50% <= 5s` microscalping ban, `30`-day inactivity).
- [ ] **Update `config/futures/{MES,MNQ,MGC}.toml`** with exact all-in per-side fees from your actual CQG/Tradovate or Rithmic broker schedule (`commission_per_side_usd`, `exchange_fee_per_side_usd`, `nfa_fee_per_side_usd`).
- [ ] **Apply any rule corrections** to `config/prop_firms/lucid_{flex,pro}_50k_{eval,funded}.toml`, and re-run `cargo test -p pg-core -p pg-compliance`.

---

## Phase C — Real CME Data & Honest Out-of-Sample Research

*Dependencies: Phase A1 + Phase B complete.*

- [ ] **Acquire real historical CME Globex data:**
  - Export **2–3 years** of Databento `GLBX.MDP3` `ohlcv-1m` continuous volume-front CSVs into `data/futures/`:
    - `data/futures/MES.v.0.csv`
    - `data/futures/MNQ.v.0.csv`
    - `data/futures/MGC.v.0.csv`
    - *(Optional)* Short `tbbo` sample per symbol to measure true RTH bid/ask spread ticks instead of defaults (`1` / `1` / `2`).
  - Verify `data/futures/` is gitignored; record exact dataset date range, row count, and SHA-256 checksums in the research report.
- [ ] **Run full untouched evaluation** via `pg-backtest` CLI (real fees, zero swap, `16:40 ET` auto-flat, roll-boundary flat):
  - All 3 strategies: `ny_orb_trend`, `vwap_prevday_fade`, `gold_ny_pullback`.
  - Both `lucid_flex_50k_eval` and `lucid_flex_50k_funded` (plus `lucid_pro_50k_funded` comparison).
  - Baseline `1.0x` cost, stressed `1.5x` cost, purged walk-forward OOS folds, and `>= 1,000` Lucid Monte Carlo simulations.
- [ ] **Evaluate honestly against the `$35–$40 / trading day` goal (`~$735–$840 / month`):**
  - Check OOS profit factor (`>= 1.25`), `1.5x` stress PF (`> 1.05`), OOS trades (`>= 150`), max EOD DD (`<= 2.40%`), `microscalp_profit_share_pct == 0%`, `simulated_breaches == 0`, Eval pass rate & median days-to-pass, Funded payout survival.
  - Check how the daily return distribution hits `$35–$40/day` average and `5` winning days `>= $150` per payout cycle.
- [ ] **Write `docs/RESEARCH_FUTURES_REPORT.md`:**
  - Publish full JSON/table metrics (winners **and** losers).
  - Explicit verdict per strategy (`PASS` / `REJECT` / `NEEDS_MORE_WORK`).
  - **Honest gate:** Never claim a strategy is viable without passing untouched OOS after `1.5x` stress. If none of the 3 passes, either iterate in research until at least 1 passes OR clearly mark the merge as *infrastructure-only, strategies still in research*.

---

## Phase D — NinjaTrader 8 `Sim101` Live Integration & Soak Test

*Dependencies: Phase A2 + Phase B complete (can start in parallel with Phase C strategy tuning using a simple test strategy).*

### D1. Install & Compile `ProtoGenNt8Bridge.cs`
- [ ] Copy `ninjatrader/ProtoGenNt8Bridge.cs` to `%USERPROFILE%\Documents\NinjaTrader 8\bin\Custom\AddOns\ProtoGenNt8Bridge.cs`.
- [ ] Open NinjaTrader 8 → **Tools → NinjaScript Editor** → compile (`F5`); confirm `0 errors` (record any warning or API adjustment back in repo).
- [ ] Open AddOn listener (`PROTOGEN_NT8_PORT=5559`), confirm loopback-only `127.0.0.1` binding.

### D2. Live 10-Point `Sim101` Verification Checklist
Start `pg-server --broker nt8 --nt8-port 5559 --nt8-account Sim101 --account-id lucid_flex_sim101 --contracts MESM26,MGCM26 --serve-ui` (with `require_sim = true` default) and verify every item:
- [ ] 1. **SIM interlock:** Attempting to bind a non-sim account name fails closed and refuses orders.
- [ ] 2. **Handshake & reconcile:** Clean startup reconciliation succeeds; UI shows `NT8 SIM` (not `SAMPLE PREVIEW`).
- [ ] 3. **Unprotected manual position halt:** Open a manual `MES` trade without Stop-Loss in NT8 → ProtoGen flags it & halts new automated entries.
- [ ] 4. **Bracket entry & scaling:** Entry submits market + OCO bracket SL/TP with exact integer qty respecting `20/30/40` scaling tier.
- [ ] 5. **Favorable-only SL ratchet:** Tightening SL succeeds; loosening SL is rejected.
- [ ] 6. **10s deferred exit vs bypass:** Non-emergency exit `< 10s` defers until `10s`; SL, soft DLL, and `16:40 ET` auto-flat bypass immediately.
- [ ] 7. **16:40 ET auto-flat:** Open position auto-flattens by `16:40 ET` well ahead of Lucid's `16:45 ET` cutoff.
- [ ] 8. **Soft DLL pause & reset:** Crossing internal soft-DLL halt/flatten pauses entries without marking `Breached`, and resets at `18:00 ET`.
- [ ] 9. **Anti-hedging (incl. manual):** Manual Long `MES` in NT8 blocks automated Short `MNQ` entry.
- [ ] 10. **Disconnect & restart recovery:** Killing NT8 immediately sets `reconciled = false` & halts entries; restarting `pg-server` hydrates SQLite compliance state with zero amnesia.

### D3. Soak Test on `Sim101` (2–4 Weeks / Target 20–30+ Fills)
- [ ] Run the winning Phase C strategy (or smoke-test strategy if research-only) hands-off on `Sim101`.
- [ ] Compare **actual NT8 fills, slippage, commissions, and hold times** against `FuturesCostModel` assumptions.
- [ ] Re-calibrate `config/futures/*.toml` and `FuturesCostModel` if live slippage exceeds `1` tick/side.
- [ ] Save soak-test summary to `docs/NT8_SIM_SOAK_REPORT.md` (trade count, net PnL, slippage delta, incidents, rule hits).

---

## Phase E — Documentation, Release Binaries & Pre-Merge Gate

*Dependencies: Phases A–D complete (or explicitly marked research-only where applicable).*

- [ ] Add `docs/NT8_BRIDGE_PROTOCOL.md` (documenting wire protocol, safety interlocks, install & troubleshooting steps — mirroring `docs/MT5_BRIDGE_PROTOCOL.md`).
- [ ] Update `docs/RELEASE_CHECKLIST.md` for `v2.0.0` (retaining FundingPips v1.0.0 regression checks).
- [ ] Build release binaries: `cargo build --release` (`pg-server.exe`, `pg-backtest.exe`, `pg-mcp.exe`).
- [ ] Run `pg-mcp.exe` stdio smoke test against the migrated v3 SQLite DB:
  - Confirms `exposesLiveOrderTools: false`.
  - Rejects `pg_place_order` / write verbs.
  - Returns Lucid compliance snapshot fields (`eod_balance_hwm`, `mll_locked_at_usd`, `soft_dll_tripped`, `seconds_until_flat_cutoff`, `microscalp_profit_share_pct`, `correlation_exposure`).
- [ ] Run final full workspace verification gate on `feat/lucid-futures`:
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace --no-fail-fast`
  - `ui/`: `npm run lint && npm run build`
  - `git diff main -- config/prop_firms/fundingpips_zero_25k.toml` (empty)
  - `git status` (clean)

---

## Pre-Merge Review Package (STOP Here — Review Before Merging to `main`)

Do **not** merge into `main` until all items below are reviewed and explicitly approved by the user:
1. Full diff summary (`git diff main..feat/lucid-futures --stat`).
2. `docs/RESEARCH_FUTURES_REPORT.md` (real Databento OOS metrics + honest verdict vs `$35–$40/day` target).
3. `docs/NT8_SIM_SOAK_REPORT.md` + signed 10-point `Sim101` checklist.
4. Verified Lucid live rule checklist (Spec Section 10) & confirmed broker fee schedule.
5. Clean verification output (`fmt`, `clippy`, `test`, `ui lint/build`, `pg-mcp` stdio smoke test).
6. Clear list of remaining deferred items (e.g., `25K`/`100K`/`150K` profiles, Tradovate/Rithmic direct API, live eval activation requiring separate human confirmation).

**Only after user sign-off:**
```powershell
git checkout main
git merge --no-ff feat/lucid-futures -m "release(v2.0.0): multi-firm ProtoGen with Lucid Trading CME futures"
git tag -a v2.0.0 -m "ProtoGen v2.0.0 — FundingPips FX/MT5 + Lucid Trading CME Futures/NT8"
```
*(Push to remote only if explicitly requested.)*
