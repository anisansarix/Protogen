# ProtoGen NinjaTrader 8 Bridge Wire Protocol (v1)

> **Transport:** Raw local loopback TCP on `127.0.0.1` (`PROTOGEN_NT8_PORT`, default port `5559`)  
> **Framing:** UTF-8 newline-delimited JSON (`\n`, LF only; no embedded newlines inside payloads)  
> **Max Frame Size:** `1,048,576` bytes (1 MiB) — larger frames are rejected fail-closed  
> **Dependencies:** Native NinjaTrader 8 NinjaScript AddOn (.NET Framework 4.8 / C# 7.3 compatible) with self-contained `MiniJson` codec — **zero external DLLs**  
> **NT8 Setup Note:** `ninjatrader/ProtoGenNt8Bridge.cs` binds strictly to `IPAddress.Loopback` (`127.0.0.1`) with zero LAN exposure and enforces `require_sim = true` by default so non-simulation accounts are refused unless explicitly unlocked by a human operator.

---

## 1. Numeric, Timestamp & Symbol Rules

1. **Exact Decimals as Strings:** All prices, balances, equities, PnL, commissions, fees, `tick_size`, `tick_value_usd`, and `point_value_usd` are encoded as JSON **strings** (e.g., `"5850.25"`, `"50000.00"`, `"-1.48"`) so Rust parses them directly into `rust_decimal::Decimal` with zero IEEE-754 rounding drift.
2. **Strict UTC Timestamps (RFC3339):**
   - Every timestamp across commands, acknowledgments, bars, ticks, heartbeats, and fills uses explicit UTC RFC3339 format (`YYYY-MM-DDTHH:MM:SSZ`, e.g., `"2026-06-15T14:30:00Z"`).
   - `pg-nt8-bridge` parses timestamps via `parse_utc_timestamp` and **refuses tz-naive timestamps** unconditionally.
   - `fetch_bars` converts NT8 bar timestamps from local time to UTC and excludes the currently forming last bar (strict closed bars only).
3. **Explicit Futures Contract Symbols Only:**
   - Wire symbols must be explicit CME/COMEX contract tickers (4–7 uppercase ASCII chars: root + valid CME month code `F/G/H/J/K/M/N/Q/U/V/X/Z` + 2-digit year), such as `MESM26`, `MNQZ26`, `MGCG26`, `ESH27`, `6EM26`, `CLF26`.
   - Bare roots (`MES`), continuous aliases (`MES.v.0`), whitespace, and lowercase tickers are rejected on **both** Rust and C# sides.
   - Inside NT8, compact tickers translate automatically to NT8 instrument names (e.g., `MESM26` ↔ `MES 06-26`, `MGCM26` ↔ `MGC 06-26`).
4. **Ownership Tag & Manual Position Isolation:**
   - Every automated entry carries a non-empty `signal_tag` (e.g., `"ny_orb_trend"`) and `oco_group`. The tag `"manual"` is reserved and rejected.
   - Positions without a `signal_tag` (or with `manual = true`) are treated as manual positions: ProtoGen never edits or closes them automatically, **except** that missing Stop-Losses or opposing positions in the same `correlation_group` halt new automated entries fail-closed.

---

## 2. Envelope Types

Every message is a single UTF-8 JSON object terminated by `\n` and must carry `"schema_version": 1`. Any mismatch returns/raises `SchemaMismatch` and is rejected.

### Rust Server → NT8 AddOn (`Nt8Request`)
```json
{
  "schema_version": 1,
  "request_id": "req-000042",
  "cmd": {
    "type": "handshake",
    "expected_account": "Sim101",
    "require_sim": true
  }
}
```

### NT8 AddOn → Rust Server (`Nt8Response`)
Correlates directly with `request_id`:
```json
{
  "kind": "response",
  "schema_version": 1,
  "request_id": "req-000042",
  "ok": true,
  "data": { ... },
  "error": null
}
```

### NT8 AddOn → Rust Server (`Nt8EventEnvelope`)
Unsolicited stream events omit `request_id` and carry `"kind": "event"`:
```json
{
  "kind": "event",
  "schema_version": 1,
  "event": {
    "type": "heartbeat",
    "account_name": "Sim101",
    "balance": "50000.00",
    "equity": "50000.00",
    "positions_count": 0,
    "timestamp_utc": "2026-06-15T14:30:00Z"
  }
}
```

---

## 3. Commands (`cmd.type`)

| Command | Purpose | Key Payload / Safety Guard |
| :--- | :--- | :--- |
| `handshake` | Bind target NT8 account (`expected_account`) and enforce SIM interlock (`require_sim`) | Must succeed before any other command. Defaults to `require_sim = true`; rejects missing/mismatched account name, `schema_version != 1`, and non-SIM/non-Playback accounts when interlocked |
| `reconcile_state` | Return open positions (managed and manual), recent execution fills (`lookback_days`), cash balance, and net liquidation equity | MUST succeed before evaluating any bar after start/reconnect. Flags **both** managed and manual positions with `stop_loss <= 0` and opposing positions inside the same `correlation_group` |
| `get_symbol_spec` | Fetch exact live contract spec (`root_symbol`, `exchange`, `tick_size`, `tick_value_usd`, `point_value_usd`, `micro_equivalent_weight`, `bid`, `ask`) | Explicit contract symbol required (e.g., `MESM26`, `MGCM26`) |
| `fetch_bars` | Fetch closed historical bars (`symbol`, `timeframe`: `M1`/`M5`/`M15`/`M30`/`H1`, `count`: `1..5000`) | Excludes forming bar; returns RFC3339 UTC timestamps (`10s` timeout inside AddOn) |
| `submit_entry_bracket` | Submit market entry order paired with mandatory OCO broker-side Stop-Loss (and optional Take-Profit) | Rejects empty/duplicate `idempotency_key`, `quantity < 1`, missing/zero/wrong-side `stop_loss`, `stop_loss` closer than `min_stop_ticks`, wrong-side `take_profit`, reserved `"manual"` tag, empty `oco_group`, and non-SIM accounts when interlocked. OCO SL/TP attaches on fill using exact filled quantity |
| `modify_sl` | Tighten an active working `StopMarket`/`StopLimit` order on a managed position | **Favorable-only SL ratchet:** rejects removing SL (`new_stop_loss <= 0`) or widening risk (lowering Long SL / raising Short SL) |
| `close_position` | Cancel working orders and flatten a specific contract position (`position_id`, `symbol`, `signal_tag`, `emergency_flatten`) | Verifies `signal_tag` ownership unless `emergency_flatten = true` |
| `flatten_all` | Cancel all working orders and flatten every open position on the bound account (`reason`) | Used for compliance auto-flat (e.g., `cutoff_1640_et`, `soft_dll_flatten`) and emergency stops |

---

## 4. Unsolicited Events (`event.type`)

| Event | Trigger | Key Fields |
| :--- | :--- | :--- |
| `heartbeat` | Every `5s` while an account is bound | `account_name`, `balance`, `equity`, `positions_count`, `timestamp_utc` |
| `tick` | Streaming top-of-book quote update | `symbol`, `bid`, `ask`, `last`, `spread_ticks`, `timestamp_utc` |
| `bar_closed` | Bar rollover on subscribed contract/timeframe | `symbol`, `timeframe`, `timestamp_utc`, `open`, `high`, `low`, `close`, `volume` |
| `execution_fill` | Completed exit execution (also buffered up to 500 recent fills for `reconcile_state`) | `fill_id`, `position_id`, `symbol`, `signal_tag`, `direction`, `quantity`, `price`, `opened_at_utc`, `closed_at_utc`, `hold_duration_secs`, `gross_pnl_usd`, `commission_usd`, `fees_usd` |

> **Note on `commission_usd` & `fees_usd`:** NT8 reports `Execution.Commission` directly as a negative USD cost when provided by the broker feed. Separate exchange/clearing/NFA fee breakdowns are feed-dependent and default to `"0.00"` in the AddOn when bundled by the broker; always verify against your CQG/Tradovate or Rithmic statement.

---

## 5. Safety & Failure Semantics

- **Loopback-only binding:** Both Rust (`verify_loopback_host`) and C# (`IPAddress.Loopback` + `IPAddress.IsLoopback` peer check) reject any host other than `127.0.0.1`.
- **SIM interlock by default:** `HandshakePolicy::default()` and `ProtoGenNt8Bridge.cs` both default to `require_sim = true`. `IsSimulationAccount` allows only `Provider.Simulator`/`Provider.Playback`, or strictly `Sim101` on NT8's built-in `"Simulation"` connection.
- **Idempotency:** `submit_entry_bracket` tracks `idempotency_key` in the AddOn so network retries cannot double-open positions.
- **Partial-fill-safe OCO brackets:** The protective OCO Stop-Loss (and optional Take-Profit) is submitted/resized on `OnAccountExecutionUpdate` using the entry order's exact `ord.Filled` quantity to prevent orphaned oversized brackets.
- **Fail-closed reconciliation & disconnect:** Any disconnect, unprotected position (managed **or** manual), anti-hedging violation, or DB error sets `reconciled = false` and blocks **new entries** immediately (never exits).
- **Reconnect recovery:** Every reconnect must execute `handshake` → `reconcile_state` before any bar evaluation resumes.
- **Thread-safe AddOn dispatch:** Incoming commands are drained from a `ConcurrentQueue` on a dedicated worker thread; heartbeat timer callbacks catch exceptions so an IPC issue never crashes NinjaTrader 8.

---

## 6. Installation & Setup (NinjaTrader 8)

1. Run the OneDrive-safe setup script (copies `ProtoGenNt8Bridge.cs` to `[Environment]::GetFolderPath('MyDocuments')\NinjaTrader 8\bin\Custom\AddOns\`, verifies SHA-256, and syncs `PROTOGEN_BRIDGE_TOKEN` from `data\.protogen_bridge_token` into your Windows User environment):
   ```powershell
   .\scripts\setup_nt8_bridge.ps1 -LaunchNt8
   ```
   *(If you prefer manual setup, always use `[Environment]::GetFolderPath('MyDocuments')` instead of `$env:USERPROFILE\Documents`, because Windows 11 often redirects Documents to OneDrive.)*
2. *(Optional)* Override the listening port before starting NinjaTrader 8 (defaults to `5559`):
   ```powershell
   $env:PROTOGEN_NT8_PORT = "5559"
   ```
3. Open **NinjaTrader 8 → New → NinjaScript Editor**, press **`F5`** to compile, and confirm **0 errors**.
4. In NT8's Output window, confirm:
   ```text
   ProtoGenNt8Bridge listening on 127.0.0.1:5559
   ```
5. Connect your **`Sim101`** (or Playback) account in NT8 Control Center before starting `pg-server`. Make sure `--contracts` uses active front-month tickers (not expired months).

---

## 7. Launching `pg-server`

### Live NinjaTrader 8 SIM Bridge (`--broker nt8`)
```powershell
.\target\release\pg-server.exe `
  --broker nt8 `
  --nt8-host 127.0.0.1 `
  --nt8-port 5559 `
  --nt8-account Sim101 `
  --account-id lucid_flex_sim101 `
  --contracts MESM26,MGCM26 `
  --strategy ny_orb_trend `
  --tf M15 `
  --serve-ui
```

### Deterministic SIM Replay Mode (`--broker sim`)
```powershell
.\target\release\pg-server.exe `
  --broker sim `
  --account-id lucid_flex_sim101 `
  --contracts MESM26,MGCM26 `
  --strategy ny_orb_trend `
  --tf M15 `
  --serve-ui
```

### Relevant `pg-server` CLI Flags
| Flag | Default | Notes |
| :--- | :--- | :--- |
| `--broker <mt5\|nt8\|sim>` | *(none; `mt5` if `--bridge-port` set)* | Rejects combining `--bridge-port` with `--broker nt8\|sim` |
| `--nt8-host <ip>` | `127.0.0.1` | Loopback-only (`127.0.0.1` enforced) |
| `--nt8-port <port>` | `5559` | Must match `PROTOGEN_NT8_PORT` |
| `--nt8-account <name>` | *(required by handshake)* | Exact NT8 account name (e.g., `Sim101`) |
| `--account-id <id>` | *(required)* | ProtoGen SQLite account ID |
| `--contracts <list>` | falls back to `--symbols` | Comma-separated explicit contract symbols (e.g., `MESM26,MGCM26`) |
| `--require-sim` | `true` | Enforces SIM-only interlock |
| `--allow-live-account` | `false` | Disables SIM interlock and prints a live-capital warning — requires explicit human confirmation |
| `--strategy <id>` | `ny_orb_trend` (nt8/sim) | Futures strategy ID |
| `--tf <tf>` | `M15` (nt8/sim) | Timeframe label |
| `--server-tz <iana>` | `America/New_York` (nt8/sim) | Explicit IANA timezone |
| `--serve-ui` | `false` | Serves `ui/` on `http://127.0.0.1:8787` |

*(For offline Databento futures backtests, use `pg-backtest.exe --mode futures --profile <id|path> --symbols MES,MNQ,MGC --strategy ny_orb_trend|vwap_prevday_fade|gold_ny_pullback --data-dir data/futures --tf M5|M15 --walk-forward --mc-sims 1000`.)*

---

## 8. Troubleshooting

| Symptom | Likely Cause | Fix |
| :--- | :--- | :--- |
| `connection refused` on `127.0.0.1:5559` | NT8 AddOn not compiled/active or port mismatch | Check NT8 Output window for `ProtoGenNt8Bridge listening on 127.0.0.1:<port>`; ensure `PROTOGEN_NT8_PORT` matches `--nt8-port` |
| `NT8 bridge authentication token missing or invalid` | Stale pre-T6 AddOn copy (often due to OneDrive Documents redirection), or NT8 started before `PROTOGEN_BRIDGE_TOKEN` was set | Run `.\scripts\setup_nt8_bridge.ps1 -LaunchNt8` and press `F5` in NinjaScript Editor |
| `SIM interlock active: account '...' is not a simulation account` | `--nt8-account` points to a non-SIM/non-Playback account while `require_sim = true` (check the `[connection=... (provider=...)]` diagnostic) | Bind `Sim101` on the `Simulation` connection (or Playback) for Phase D testing. Never pass `--allow-live-account` without explicit human approval |
| `NT8 account not found: Sim101` | Exact-case account name mismatch or connection not enabled | Verify account name in NT8 Control Center → Accounts (case-sensitive match) |
| `NT8 instrument not found: MESM26 (MES 06-26)` | Contract expired, misspelled, or bare root passed | Pass an active explicit contract ticker (`MESM26`, `MGCM26`, `MNQZ26`) and ensure the contract database is updated in NT8 |
| `safe_to_resume_entries = false` after reconnect | Open position (managed or manual) has no broker-side SL, or opposing positions exist in the same `correlation_group` | Add a broker-side Stop-Loss to every open position (or flatten opposing positions) in NT8, then reconnect/reconcile |
| `fetch_bars timed out` | NT8 market data feed disconnected or historical request stalled | Confirm NT8 data connection is green and the contract has historical data available |
| `ambiguous flags: --bridge-port is MT5-only` | Passed MT5's `--bridge-port` alongside `--broker nt8\|sim` | Remove `--bridge-port` and use `--nt8-port 5559` |
| `fees_usd` shows `"0.00"` on live fills | Broker feed bundles exchange/NFA fees inside `Execution.Commission` or omits them in `Sim101` | Reconcile actual all-in fees against your broker statement and update `config/futures/{MES,MNQ,MGC}.toml` |
