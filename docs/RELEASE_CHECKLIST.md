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
