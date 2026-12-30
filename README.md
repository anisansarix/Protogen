# ProtoGen

Local-first, Rust-powered Forex, Metals & CME Futures Prop-Firm Operating System built for rule-compliant execution and honest quantitative research.

> **Status:** Development & demo-soak hardening. Do **not** connect to real, funded, or evaluation accounts without completing [`docs/RELEASE_CHECKLIST.md`](docs/RELEASE_CHECKLIST.md), recompiling the native MT5/NT8 bridges on Windows, and verifying current prop-firm rules against the live dashboards.

## Architecture

- **`crates/pg-core`** — Exact `Decimal` types, instruments, prop-firm profiles, DST-aware IANA session & flat-window clocks.
- **`crates/pg-compliance`** — Single source of truth for daily loss, trailing/EOD drawdown floors, consistency caps, weekend-only Friday cutoffs, and fail-closed news gating.
- **`crates/pg-risk`** — Floor lot/contract sizing, currency exposure decomposition, anti-hedging, scaling tiers, and open-position risk math.
- **`crates/pg-data`** — UTC-normalized OHLC loaders, `H1 → H4` completed-bucket resampling, and Databento continuous futures series.
- **`crates/pg-strategy`** — Shared FX/metals and CME futures strategy interfaces executed identically in backtest, paper/demo, and live.
- **`crates/pg-backtest`** — Single-symbol and shared-account portfolio backtest engines (intrabar drawdown, next-bar-open fills, fixed-param rolling slices with warm-up, Monte Carlo survival, promotion gate).
- **`crates/pg-mt5-bridge` & `mql5/ProtoGenBridge.mq5`** — Zero-DLL loopback TCP bridge (`127.0.0.1`) for MetaTrader 5 demo accounts with authenticated handshake.
- **`crates/pg-nt8-bridge` & `ninjatrader/ProtoGenNt8Bridge.cs`** — Zero-DLL loopback TCP bridge (`127.0.0.1`) for NinjaTrader 8 `Sim101` with authenticated handshake.
- **`crates/pg-engine`** — Unified `ExecutionPort`, live runtime state reconciliation, in-flight order tracking, and cross-account coordinator.
- **`crates/pg-server`** — Localhost REST/WS server, SQLite WAL state store, authenticated mutating routes, MT5 allowlist enforcement, and snapshot exporter.
- **`crates/pg-mcp`** — Strictly read-only stdio MCP server (zero order placement, modification, closing, or limit-editing tools).
- **`ui/`** — Localhost Operating Center (React + TypeScript + Vite + Tailwind).

## Verification

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd ui && npm run lint && npm run build
```

## Security Notes

- Mutating REST routes require `X-ProtoGen-Token` (or `Authorization: Bearer`) matching `PROTOGEN_API_TOKEN` / `.protogen_api_token`.
- Both MT5 and NT8 bridge handshakes require `PROTOGEN_BRIDGE_TOKEN` / `.protogen_bridge_token`.
- MT5 mode requires an explicit `--mt5-allowlist` (`PROTOGEN_MT5_ALLOWLIST`) of `login:server` pairs.
- Market data (`data/`), databases (`*.db`), and generated secrets are gitignored and must never be committed.

## Documentation

- [`AGENTS.md`](AGENTS.md) — Non-negotiable engineering and safety invariants
- [`docs/PROTOGEN_ARCHITECTURE.md`](docs/PROTOGEN_ARCHITECTURE.md) — System architecture
- [`docs/MT5_BRIDGE_PROTOCOL.md`](docs/MT5_BRIDGE_PROTOCOL.md) — MT5 bridge protocol
- [`docs/NT8_BRIDGE_PROTOCOL.md`](docs/NT8_BRIDGE_PROTOCOL.md) — NT8 bridge protocol
- [`docs/RELEASE_CHECKLIST.md`](docs/RELEASE_CHECKLIST.md) — Demo / `Sim101` release checklist
- [`research/TRIAL_LOG.md`](research/TRIAL_LOG.md) — Research trial register and superseded-report notice

## License

Licensed under either of:

- Apache License, Version 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE))
- MIT license ([`LICENSE-MIT`](LICENSE-MIT))

at your option.
