---
name: mt5-bridge-safety
description: Use when writing or modifying `mql5/ProtoGenBridge.mq5` or `crates/pg-mt5-bridge` IPC, tick handling, order execution, or reconciliation logic.
---

# MT5 Bridge Safety

## When to Trigger
- Editing `mql5/ProtoGenBridge.mq5`
- Editing `crates/pg-mt5-bridge` protocol framing, serialization, or actor loop
- Changing order routing, SL/TP modification, symbol specs, or timestamp conversion

## Mandatory Safety Checklist
1. **Protocol & Transport:**
   - Local loopback TCP only (`127.0.0.1`), framed newline-delimited JSON messages with explicit schema version and request IDs.
   - Native MQL5 sockets only (zero third-party DLL dependencies).
   - Non-blocking tick/socket handling; never stall `OnTick()` or `OnTimer()`.
2. **Account & Demo Interlock:**
   - Explicit `mt5_login` and `mt5_server` binding checked on handshake.
   - Hard `ACCOUNT_TRADE_MODE == ACCOUNT_TRADE_MODE_DEMO` interlock when running in Demo mode (must fail closed on mismatch).
3. **Per-Bar Timezone Conversion:**
   - Convert every MT5 broker timestamp to UTC **per bar** using explicit `MT5_SERVER_TZ` via `chrono-tz`.
   - Never apply a single live tick offset to historical bars (breaks DST transitions and weekends).
   - Reject tz-naive timestamps.
4. **Magic Isolation & Live Specs:**
   - Scope magic numbers deterministically to `(account_id, strategy_id, symbol)`.
   - Fetch exact live `symbol_info`: `tick_size`, `tick_value`, `contract_size`, `volume_min`, `volume_max`, `volume_step`, `stops_level`, `swap_long`, `swap_short`, `digits`.
5. **Order Protection & State Recovery:**
   - Reject any entry request missing a broker-side Stop-Loss or violating `stops_level`.
   - `TRADE_ACTION_SLTP` modifications must be favorable-only ratchets (never widen SL risk).
   - On reconnect or restart, reconcile all live broker positions, pending orders, and deal history (including commission & swap) **before** evaluating any new signal.
   - Handle partial fills, requotes, market-closed, and connection drops idempotently without duplicate orders.
6. **Thread Safety:**
   - Single-owner actor/channel serializing all commands to a given MT5 terminal connection.
