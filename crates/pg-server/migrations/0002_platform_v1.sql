-- ProtoGen SQLite v2 schema (idempotent upgrade on top of 0001_init.sql).
-- All monetary, price, lot, and percentage fields remain exact TEXT decimal strings.

CREATE TABLE IF NOT EXISTS account_runtime_flags (
    account_id          TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    kill_switch_active  INTEGER NOT NULL DEFAULT 0 CHECK (kill_switch_active IN (0, 1)),
    kill_switch_reason  TEXT NOT NULL DEFAULT '',
    updated_at_utc      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS news_events (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    currency        TEXT NOT NULL,
    impact          TEXT NOT NULL CHECK (impact IN ('low', 'medium', 'high')),
    event_time_utc  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS news_calendar_meta (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    updated_at_utc  TEXT,
    source          TEXT NOT NULL DEFAULT 'uninitialized'
);

CREATE TABLE IF NOT EXISTS strategy_deployments (
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    strategy_id     TEXT NOT NULL,
    symbol          TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('research', 'demo_approved', 'demo_active', 'paused')),
    risk_multiplier TEXT NOT NULL DEFAULT '1.00',
    updated_at_utc  TEXT NOT NULL,
    PRIMARY KEY (account_id, strategy_id, symbol)
);

CREATE TABLE IF NOT EXISTS backtest_runs (
    id              TEXT PRIMARY KEY,
    strategy_id     TEXT NOT NULL,
    symbols_json    TEXT NOT NULL,
    mode            TEXT NOT NULL,
    demo_approved   INTEGER NOT NULL CHECK (demo_approved IN (0, 1)),
    result_json     TEXT NOT NULL,
    created_at_utc  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bridge_snapshots (
    account_id          TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    connected           INTEGER NOT NULL CHECK (connected IN (0, 1)),
    last_heartbeat_utc  TEXT,
    mt5_login           INTEGER NOT NULL DEFAULT 0,
    mt5_server          TEXT NOT NULL DEFAULT '',
    trade_mode          TEXT NOT NULL DEFAULT 'unknown',
    balance             TEXT NOT NULL DEFAULT '0.00',
    equity              TEXT NOT NULL DEFAULT '0.00',
    server_tz           TEXT NOT NULL DEFAULT '',
    open_positions_json TEXT NOT NULL DEFAULT '[]',
    symbol_specs_json   TEXT NOT NULL DEFAULT '[]'
);

CREATE INDEX IF NOT EXISTS idx_news_events_time
    ON news_events(event_time_utc);
CREATE INDEX IF NOT EXISTS idx_backtest_runs_created
    ON backtest_runs(created_at_utc DESC);
