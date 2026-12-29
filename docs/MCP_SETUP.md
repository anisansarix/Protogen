# ProtoGen Local MCP Setup (Antigravity)

ProtoGen exposes a **strictly read-only & sandboxed research** stdio MCP server (`pg-mcp.exe`).
It requires **zero API keys**, **zero open network ports**, and **NEVER** exposes live order placement, modification, closing, flattening, guard-disabling, or limit-editing tools.

## 1. Build Release Binary
```powershell
cargo build --release --bin pg-mcp
```

## 2. Register in Antigravity MCP Config
Add the following server entry pointing to your local build:

```json
{
  "mcpServers": {
    "protogen": {
      "command": "D:\\Trading\\Protogen\\target\\release\\pg-mcp.exe",
      "args": [
        "--db", "D:\\Trading\\Protogen\\data\\protogen.db",
        "--config", "D:\\Trading\\Protogen\\config",
        "--data-raw", "D:\\Trading\\Protogen\\data\\raw",
        "--snapshots", "D:\\Trading\\Protogen\\ops\\snapshots"
      ]
    }
  }
}
```

## 3. Available Tools (11 Allowlisted)
- **Read-only operator tools:** `pg_system_health`, `pg_list_accounts`, `pg_account_compliance`, `pg_currency_exposure`, `pg_trade_journal`, `pg_strategy_attribution`, `pg_news_calendar`
- **Sandboxed research tools:** `pg_run_backtest`, `pg_run_walk_forward`, `pg_simulate_prop_survival`, `pg_export_daily_brief`

SQLite is opened strictly with `SQLITE_OPEN_READ_ONLY`.
