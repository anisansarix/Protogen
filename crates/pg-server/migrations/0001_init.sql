-- ProtoGen SQLite (WAL mode, foreign_keys = ON) initial schema.
-- All monetary, price, lot, and percentage columns are stored as TEXT decimal strings
-- so zero IEEE-754 rounding drift ever enters persistent state.

PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS accounts (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    firm              TEXT NOT NULL,
    program_type      TEXT NOT NULL CHECK (program_type IN ('instant', 'one_step', 'two_step')),
    firm_profile_id   TEXT NOT NULL,
    execution_mode    TEXT NOT NULL CHECK (execution_mode IN ('signal_only', 'demo', 'live')),
    mt5_login         INTEGER NOT NULL,
    mt5_server        TEXT NOT NULL,
    reset_timezone    TEXT NOT NULL,
    initial_balance   TEXT NOT NULL,
    created_at_utc    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS account_compliance_state (
    account_id          TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    sod_equity          TEXT NOT NULL,
    high_water_mark     TEXT NOT NULL,
    trailing_locked     INTEGER NOT NULL CHECK (trailing_locked IN (0, 1)),
    daily_profit_locked INTEGER NOT NULL CHECK (daily_profit_locked IN (0, 1)),
    last_trade_date     TEXT NOT NULL,
    updated_at_utc      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS daily_pnl (
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    trade_date  TEXT NOT NULL,
    pnl_usd     TEXT NOT NULL,
    qualifying  INTEGER NOT NULL CHECK (qualifying IN (0, 1)),
    PRIMARY KEY (account_id, trade_date)
);

CREATE TABLE IF NOT EXISTS signal_tickets (
    id               TEXT PRIMARY KEY,
    account_id       TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    strategy_id      TEXT NOT NULL,
    symbol           TEXT NOT NULL,
    direction        TEXT NOT NULL CHECK (direction IN ('long', 'short')),
    magic_number     INTEGER NOT NULL,
    entry_price      TEXT NOT NULL,
    stop_loss        TEXT NOT NULL,
    take_profit      TEXT,
    final_lot_size   TEXT NOT NULL,
    loss_per_lot_usd TEXT NOT NULL,
    actual_risk_usd  TEXT NOT NULL,
    actual_risk_pct  TEXT NOT NULL,
    status           TEXT NOT NULL CHECK (status IN ('pending', 'approved_manual', 'sent_demo', 'skipped')),
    skip_reason      TEXT,
    created_at_utc   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS trades (
    id                 TEXT PRIMARY KEY,
    account_id         TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    strategy_id        TEXT NOT NULL,
    symbol             TEXT NOT NULL,
    direction          TEXT NOT NULL CHECK (direction IN ('long', 'short')),
    magic_number       INTEGER NOT NULL,
    lot_size           TEXT NOT NULL,
    intended_entry     TEXT NOT NULL,
    actual_fill        TEXT NOT NULL,
    exit_price         TEXT,
    slippage_pips      TEXT NOT NULL,
    spread_points      INTEGER NOT NULL,
    gross_pnl_usd      TEXT NOT NULL,
    commission_usd     TEXT NOT NULL,
    swap_usd           TEXT NOT NULL,
    net_pnl_usd        TEXT NOT NULL,
    r_multiple         TEXT NOT NULL,
    session            TEXT NOT NULL,
    opened_at_utc      TEXT NOT NULL,
    closed_at_utc      TEXT
);

CREATE TABLE IF NOT EXISTS audit_log (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    event_type      TEXT NOT NULL,
    detail          TEXT NOT NULL,
    created_at_utc  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_trades_account_closed
    ON trades(account_id, closed_at_utc);
CREATE INDEX IF NOT EXISTS idx_tickets_account_status
    ON signal_tickets(account_id, status);
CREATE INDEX IF NOT EXISTS idx_audit_account_created
    ON audit_log(account_id, created_at_utc);
