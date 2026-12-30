-- ProtoGen SQLite v3 migration: Lucid Futures multi-firm support.
-- Executed exactly once by SqliteStateStore::init() via schema_migrations version tracking.
-- All monetary, price, lot, fee, and percentage fields remain exact TEXT decimal strings.

PRAGMA foreign_keys = OFF;

BEGIN;

-- 1. Rebuild accounts to relax program_type CHECK for futures_eval / futures_funded
--    and add broker_kind + account_phase columns while preserving all legacy rows.
CREATE TABLE accounts_v3 (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    firm              TEXT NOT NULL,
    program_type      TEXT NOT NULL CHECK (program_type IN ('instant', 'one_step', 'two_step', 'futures_eval', 'futures_funded')),
    firm_profile_id   TEXT NOT NULL,
    execution_mode    TEXT NOT NULL CHECK (execution_mode IN ('signal_only', 'demo', 'live')),
    mt5_login         INTEGER NOT NULL,
    mt5_server        TEXT NOT NULL,
    reset_timezone    TEXT NOT NULL,
    initial_balance   TEXT NOT NULL,
    broker_kind       TEXT NOT NULL DEFAULT 'mt5' CHECK (broker_kind IN ('mt5', 'nt8', 'sim')),
    account_phase     TEXT NOT NULL DEFAULT 'instant',
    created_at_utc    TEXT NOT NULL
);

INSERT INTO accounts_v3 (
    id, name, firm, program_type, firm_profile_id, execution_mode,
    mt5_login, mt5_server, reset_timezone, initial_balance,
    broker_kind, account_phase, created_at_utc
)
SELECT
    id, name, firm, program_type, firm_profile_id, execution_mode,
    mt5_login, mt5_server, reset_timezone, initial_balance,
    'mt5', program_type, created_at_utc
FROM accounts;

DROP TABLE accounts;
ALTER TABLE accounts_v3 RENAME TO accounts;

-- 2. Add Lucid / multi-firm compliance state columns with safe defaults.
ALTER TABLE account_compliance_state ADD COLUMN eod_balance_hwm TEXT NOT NULL DEFAULT '';
ALTER TABLE account_compliance_state ADD COLUMN mll_locked_at_usd TEXT;
ALTER TABLE account_compliance_state ADD COLUMN soft_dll_tripped INTEGER NOT NULL DEFAULT 0 CHECK (soft_dll_tripped IN (0, 1));
ALTER TABLE account_compliance_state ADD COLUMN eval_passed INTEGER NOT NULL DEFAULT 0 CHECK (eval_passed IN (0, 1));
ALTER TABLE account_compliance_state ADD COLUMN payout_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE account_compliance_state ADD COLUMN cycle_start_date TEXT NOT NULL DEFAULT '';
ALTER TABLE account_compliance_state ADD COLUMN cycle_profit_usd TEXT NOT NULL DEFAULT '0.00';
ALTER TABLE account_compliance_state ADD COLUMN cycle_daily_pnl_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE account_compliance_state ADD COLUMN last_nonzero_trade_date TEXT;
ALTER TABLE account_compliance_state ADD COLUMN microscalp_profit_usd TEXT NOT NULL DEFAULT '0.00';
ALTER TABLE account_compliance_state ADD COLUMN total_positive_trade_profit_usd TEXT NOT NULL DEFAULT '0.00';
ALTER TABLE account_compliance_state ADD COLUMN microscalp_halt_latched INTEGER NOT NULL DEFAULT 0 CHECK (microscalp_halt_latched IN (0, 1));

-- Backfill legacy compliance rows from their authoritative v1 values.
UPDATE account_compliance_state
SET eod_balance_hwm = sod_equity
WHERE eod_balance_hwm = '';

UPDATE account_compliance_state
SET cycle_start_date = last_trade_date
WHERE cycle_start_date = '';

-- 3. Add futures cost, hold-duration, and correlation-group columns to trades and signal_tickets.
ALTER TABLE trades ADD COLUMN fees_usd TEXT NOT NULL DEFAULT '0.00';
ALTER TABLE trades ADD COLUMN hold_duration_secs INTEGER NOT NULL DEFAULT 0;
ALTER TABLE trades ADD COLUMN correlation_group TEXT;

ALTER TABLE signal_tickets ADD COLUMN fees_usd TEXT NOT NULL DEFAULT '0.00';
ALTER TABLE signal_tickets ADD COLUMN hold_duration_secs INTEGER NOT NULL DEFAULT 0;
ALTER TABLE signal_tickets ADD COLUMN correlation_group TEXT;

-- 4. Shared cross-account open-positions ledger backing fail-closed anti-hedging coordination.
CREATE TABLE IF NOT EXISTS shared_open_positions (
    account_id             TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    position_id            TEXT NOT NULL,
    symbol                 TEXT NOT NULL,
    correlation_group      TEXT,
    direction              TEXT NOT NULL CHECK (direction IN ('long', 'short')),
    quantity               TEXT NOT NULL DEFAULT '0',
    open_price             TEXT NOT NULL DEFAULT '0',
    stop_loss              TEXT NOT NULL DEFAULT '0',
    take_profit            TEXT,
    tag                    TEXT NOT NULL DEFAULT '',
    micro_equivalent_count INTEGER NOT NULL DEFAULT 0,
    risk_pct               TEXT NOT NULL DEFAULT '0.00',
    manual                 INTEGER NOT NULL DEFAULT 0 CHECK (manual IN (0, 1)),
    unrealized_pnl_usd     TEXT NOT NULL DEFAULT '0.00',
    opened_at_utc          TEXT NOT NULL,
    updated_at_utc         TEXT NOT NULL,
    PRIMARY KEY (account_id, position_id)
);

CREATE INDEX IF NOT EXISTS idx_shared_open_positions_group
    ON shared_open_positions(correlation_group, direction);

COMMIT;

PRAGMA foreign_keys = ON;
