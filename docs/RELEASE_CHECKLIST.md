# ProtoGen v1.0.0 Release Checklist

- [x] `cargo fmt --check` clean across all 10 crates
- [x] `cargo clippy --workspace --all-targets -- -D warnings` (zero warnings, zero `unwrap`/`expect`/`panic`/`f32`/`f64`/`unsafe`)
- [x] `cargo test --workspace` passing
- [x] `ui/` `npm run lint` (`--max-warnings 0`) and `npm run build` (`tsc --noEmit && vite build`) passing
- [x] `mql5/ProtoGenBridge.mq5` compiled via `MetaEditor64.exe` (`0 errors, 0 warnings`)
- [x] Release binaries built (`pg-server.exe`, `pg-backtest.exe`, `pg-mcp.exe`)
- [x] `pg-mcp.exe` stdio smoke test verified (rejects `pg_place_order`, reports `exposesLiveOrderTools: false`)
- [x] Qualifying-day threshold bug fixed and unit-tested
- [x] Kill-switch persistence across restarts verified
- [x] FX quote→USD conversion and missing-rate fail-closed tested

## Ready for Next Phase
1. **Strategy Research:** Use `target\release\pg-backtest.exe --symbols EURUSD,GBPUSD,AUDUSD,XAUUSD --walk-forward --mc-sims 1000 --research-no-halt` or the Quant Lab UI to design and validate strategies across the full 2022–2026 dataset.
2. **MT5 Demo Verification:** Attach `mql5/ProtoGenBridge.ex5` to a **FundingPips Zero Demo** chart (`InpRequireDemo = true`).
3. **Antigravity MCP:** Register `target\release\pg-mcp.exe` using [MCP_SETUP.md](MCP_SETUP.md).

---

## ProtoGen v2.0.0 (Lucid Trading CME Futures) — Pre-Merge Checklist

### Software & Wiring (Phase A — Complete on `feat/lucid-futures`)
- [x] `pg-backtest` CLI supports `--mode futures` (auto-detected for `futures_eval` / `futures_funded` profiles) with Databento `GLBX.MDP3` `ohlcv-1m` loader, resampling, `1.5x` cost stress, purged walk-forward OOS, Lucid Monte Carlo survival, and explicit promotion-gate reporting
- [x] `pg-server` Quant Lab API routes futures profiles through `data/futures/` and `run_futures_backtest` while preserving FX behavior unchanged
- [x] `pg-server` supports `--broker nt8|sim` with `spawn_nt8_bridge_loop` / `spawn_sim_replay_loop`, `require_sim = true` default interlock, `1s` wall-clock timer tick (`16:40 ET` auto-flat), `CrossAccountCoordinator` integration, and SQLite state persistence
- [x] `crates/pg-nt8-bridge` implements schema v1 loopback TCP (`127.0.0.1:5559`) newline-JSON protocol, SIM interlock, explicit contract symbol checks, mandatory OCO bracket validation, favorable-only SL ratchets, and startup reconciliation (flagging unprotected manual & managed positions + anti-hedging)
- [x] `ninjatrader/ProtoGenNt8Bridge.cs` implemented with zero external DLLs (passed `csc.exe` compile-check against installed `NinjaTrader.{Core,Gui}.dll`)
- [x] `config/prop_firms/fundingpips_zero_25k.toml` preserved unchanged vs `main`
- [x] `docs/NT8_BRIDGE_PROTOCOL.md` added (wire protocol, safety interlocks, install steps, `pg-server` launch command, troubleshooting)
- [x] `docs/RELEASE_CHECKLIST.md` updated with v2.0.0 pre-merge section

### Phase B — Manual Firm Rule & Broker Fee Verification (Updated 2026-12-30)
- [x] Verify Lucid Trading live Help Center rules and record answers + date checked in `docs/superpowers/specs/2026-12-30-lucid-futures-design.md` Section 10
- [x] Replace placeholder fees in `config/futures/{MES,MNQ,MGC}.toml` with verified Lucid all-in per-side commissions (`MES`/`MNQ` `$0.50/side`, `MGC` `$0.80/side`; re-confirm on broker statement before real capital)
- [ ] Verify FundingPips MT5 live `USDCAD` `SYMBOL_SWAP_ROLLOVER3DAYS` (`Wednesday` vs `Thursday`)

### Phase C — Real Databento CME Data & Honest OOS Research (Complete; rerun pending after Phase 3 engine fixes)
- [x] Export Databento `GLBX.MDP3` `ohlcv-1m` continuous CSVs to `data/futures/{MES,MNQ,MGC}.v.0.csv` (gitignored)
- [x] Run initial evaluation for `ny_orb_trend`, `vwap_prevday_fade`, and `gold_ny_pullback` (`0/6 DEMO_APPROVED`) and publish [RESEARCH_FUTURES_REPORT.md](RESEARCH_FUTURES_REPORT.md)
- [ ] Rerun all FX, Futures, and ML evaluations on the fixed Phase 3 engines (Short Ask-side spread, `17:00 ET` 3× swap, weekend-safe ML purge)

### Phase D — Live NinjaTrader 8 `Sim101` Integration & Soak Test (In Progress — 8/10 Live Verified 2026-12-30)
- [x] Compile `ninjatrader/ProtoGenNt8Bridge.cs` and `mql5/ProtoGenBridge.mq5` with `0 errors` after Phase 1 safety fixes
- [ ] Complete live 10-point `Sim101` verification checklist (`8/10` live-verified on `Sim101`):
  - [x] 1. SIM interlock (`Sim101` on built-in `Simulation` connection)
  - [x] 2. Handshake & reconcile (`MESH27`, `MGCG27` live quotes)
  - [x] 3. Unprotected manual halt (`MNQH27` long, no SL → Audit `#960`)
  - [x] 4. Bracket entry / OCO SL & TP (`MESH27` long 1, SL/TP verified)
  - [x] 5. Favorable-only SL ratchet (rejected remove/widen, accepted tighten)
  - [ ] 6. `10s` deferred exit vs bypass (unit-tested; pending live trigger)
  - [ ] 7. `16:40 ET` auto-flat (unit-tested; observe live during soak)
  - [x] 8. Soft DLL pause / reset (`$48,500.00` tripped `soft_pause`; reset to `$50,000.00`)
  - [x] 9. Anti-hedging (opposing `MNQH27` + `MESH27` → Audit `#961`/`#962`)
  - [x] 10. Disconnect / restart recovery (`pg-server` restart re-detected open legs & anti-hedge → Audit `#963`–`#965`)
- [ ] Run 2–4 week `Sim101` soak test (target 20–30+ fills) and record actual fill/slippage/fee comparison in `docs/NT8_SIM_SOAK_REPORT.md`

### Phase E — Final Pre-Merge Verification Gate (Pending Verifier Sign-Off)
- [ ] `cargo fmt --check` clean across all 11 crates
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` clean
- [ ] `cargo test --workspace --no-fail-fast` passing
- [ ] `cargo build --release` clean (`pg-server.exe`, `pg-backtest.exe`, `pg-mcp.exe`)
- [ ] `pg-mcp.exe` stdio smoke test verified (`exposesLiveOrderTools: false`, rejects `pg_place_order`, returns Lucid compliance fields on v3 SQLite DB)
- [ ] `ui/`: `npm run lint` and `npm run build` passing
- [ ] User review & explicit approval before merging `feat/lucid-futures` → `main` (`v2.0.0`)
