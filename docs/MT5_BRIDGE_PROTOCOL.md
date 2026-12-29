# ProtoGen MT5 Bridge Wire Protocol (v1)

> **Transport:** Raw local loopback TCP on `127.0.0.1` (default port `19090`)  
> **Framing:** UTF-8 newline-delimited JSON (`\n`, LF only; no embedded newlines inside payloads)  
> **Max Frame Size:** `1,048,576` bytes (1 MiB) — larger frames are rejected fail-closed  
> **Dependencies:** Native MQL5 sockets only (`SocketCreate`/`SocketConnect`/`SocketSend`/`SocketRead`) — **zero DLLs**  
> **MT5 Setup Note:** In MetaTrader 5, confirm `Tools → Options → Expert Advisors → Allow WebRequest for listed URL` includes `http://127.0.0.1` (or allow socket connections as required by your terminal build) and attach `mql5/ProtoGenBridge.mq5` to a single always-active chart.

---

## 1. Numeric & Timestamp Rules

1. **Exact Decimals as Strings:** All prices, lots, PnL, commissions, swaps, balances, equities, `tick_size`, and `tick_value` are encoded as JSON **strings** (e.g., `"1.08425"`, `"25000.00"`) so Rust parses them directly into `rust_decimal::Decimal` with zero IEEE-754 rounding drift.
2. **UTC vs. Broker-Local Timestamps:**
   - Instantaneous live events (`tick`, `heartbeat`, `handshake_ack`) include `server_time_raw` (`YYYY-MM-DDTHH:MM:SS` in MT5 broker server time) AND `server_tz` identifier configured by the operator.
   - Historical bars returned by `fetch_bars` carry **raw broker-local naive timestamps** (`YYYY-MM-DDTHH:MM:SS`). **Never** subtract a single live tick offset in MQL5; `pg-mt5-bridge` converts **every bar individually** to UTC via `MT5_SERVER_TZ` (`chrono-tz`) and rejects DST gaps/ambiguities.
3. **Magic Number Isolation:** Every automated order carries a deterministic 63-bit positive `magic_number` scoped to `(account_id, strategy_id, symbol)`. `0` (manual trades) is never managed by ProtoGen.

---

## 2. Envelope Types

Every message is a single JSON object terminated by `\n`:

### Rust Server → MQL5 EA (`BridgeRequest`)
```json
{
  "schema_version": 1,
  "request_id": "req-000042",
  "cmd": { "type": "handshake", ... }
}
```

### MQL5 EA → Rust Server (`BridgeResponse` or `BridgeEvent`)
Responses correlate directly with `request_id`:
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

Unsolicited stream events (`heartbeat`, `tick`) omit `request_id`:
```json
{
  "kind": "event",
  "schema_version": 1,
  "event": {
    "type": "tick",
    "symbol": "EURUSD",
    "bid": "1.08500",
    "ask": "1.08504",
    "spread_points": 4,
    "server_time_raw": "2026-06-15T12:00:01"
  }
}
```

---

## 3. Commands (`cmd.type`)

| Command | Purpose | Safety Guard |
| :--- | :--- | :--- |
| `handshake` | Verify `schema_version`, `mt5_login`, `mt5_server`, `require_demo`, and subscribe symbols | Hard-rejects login/server mismatch and `trade_mode != DEMO` when `require_demo = true` |
| `ping` | Liveness check returning terminal timestamp, equity, balance, and bridge uptime | Non-blocking |
| `get_symbol_spec` | Fetch exact live `tick_size`, `tick_value`, `contract_size`, `volume_min/max/step`, `stops_level`, `swap_long/short`, `digits`, `bid`, `ask` | Validates positive tick/volume fields before sizing |
| `fetch_bars` | Fetch closed historical bars via `CopyRates` for `(symbol, timeframe, count)` | Returns raw broker-local naive timestamps for per-bar UTC conversion |
| `reconcile_state` | Return all live open positions, pending orders, and recent deal history (incl. `commission`, `swap`, `profit`, `magic`) | MUST succeed before evaluating any signal after start/reconnect |
| `order_send` | Submit market order with `idempotency_key`, `magic_number`, `symbol`, `direction`, `volume`, `stop_loss`, `take_profit`, `deviation_points` | Rejects missing/zero SL, wrong-side SL, `stops_level` violations, duplicate `idempotency_key`, and non-Demo accounts when interlocked |
| `modify_sltp` | Update SL/TP via `TRADE_ACTION_SLTP` | **Favorable-only SL ratchet:** refuses any modification that widens SL risk |
| `close_position` | Close a specific position ticket (manual/strategy exit or emergency flatten) | Verifies ticket matches requested `magic_number` (unless `emergency_flatten = true`) |

---

## 4. Safety & Failure Semantics

- **Non-blocking EA loop:** `OnTimer()` drains at most a bounded frame budget per tick (e.g., 16 messages) and reads sockets with tiny timeouts (`<= 5 ms`) so MT5 never freezes.
- **Single-owner Rust actor:** One dedicated connection owner serializes all requests to each MT5 terminal connection.
- **Fail-closed on disconnect:** Lost heartbeat marks live quotes stale and blocks **new entries** immediately; open broker-side Stop-Losses remain active inside MT5.
- **Idempotency:** `order_send` carries an `idempotency_key` cached in an EA ring buffer (64 recent keys) so network retries cannot double-open positions.
- **Reconnect recovery:** Every reconnect triggers `handshake` → `reconcile_state` before any bar evaluation resumes.
