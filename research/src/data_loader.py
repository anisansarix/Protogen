"""Exact per-bar UTC MT5 CSV loader and instrument-cost reader for Phase 4 research.

Reads broker-local MT5 exports (`Europe/Athens`), converts every bar timestamp individually
to UTC via `zoneinfo.ZoneInfo` (DST-aware, never fixed offsets), and loads real spread,
commission, pip/tick sizes, and swap specs directly from `config/instruments/*.toml`.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import tomllib
from zoneinfo import ZoneInfo

import numpy as np
import pandas as pd


REPO_ROOT = Path(__file__).resolve().parents[2]
RAW_DIR = REPO_ROOT / "data" / "raw"
INST_DIR = REPO_ROOT / "config" / "instruments"

DEFAULT_SYMBOLS = ("EURUSD", "GBPUSD", "AUDUSD", "USDJPY", "EURJPY", "GBPJPY", "XAUUSD")


@dataclass(frozen=True)
class InstrumentSpec:
    symbol: str
    base: str
    quote: str
    pip_size: float
    tick_size: float
    contract_size: float
    typical_spread_pips: float
    commission_per_lot_rt_usd: float
    swap_long_usd_per_lot: float
    swap_short_usd_per_lot: float
    triple_swap_weekday: str
    digits: int


def load_instrument_spec(symbol: str) -> InstrumentSpec:
    path = INST_DIR / f"{symbol.upper()}.toml"
    with path.open("rb") as f:
        raw = tomllib.load(f)
    return InstrumentSpec(
        symbol=raw["symbol"],
        base=raw["base_currency"],
        quote=raw["quote_currency"],
        pip_size=float(raw["pip_size"]),
        tick_size=float(raw["tick_size"]),
        contract_size=float(raw["contract_size"]),
        typical_spread_pips=float(raw["typical_spread_pips"]),
        commission_per_lot_rt_usd=float(raw["commission_per_lot_rt_usd"]),
        swap_long_usd_per_lot=float(raw["swap_long_usd_per_lot"]),
        swap_short_usd_per_lot=float(raw["swap_short_usd_per_lot"]),
        triple_swap_weekday=raw["triple_swap_weekday"],
        digits=int(raw["digits"]),
    )


def load_mt5_h1_csv(symbol: str, server_tz: str = "Europe/Athens") -> pd.DataFrame:
    """Loads one MT5-exported tab/comma-separated H1 CSV and converts per-bar to UTC."""
    path = RAW_DIR / f"{symbol.upper()}_H1.csv"
    # Detect delimiter automatically (MT5 exports tab-delimited `<DATE>\t<TIME>...`).
    with path.open("r", encoding="utf-8") as f:
        header = f.readline()
    sep = "\t" if "\t" in header else ","
    df = pd.read_csv(path, sep=sep)
    cols = {c.strip().strip("<>").upper(): c for c in df.columns}

    date_col = cols.get("DATE")
    time_col = cols.get("TIME")
    if date_col is None or time_col is None:
        raise ValueError(f"Unsupported MT5 CSV header in {path}: {list(df.columns)}")

    ts_raw = df[date_col].astype(str).str.strip() + " " + df[time_col].astype(str).str.strip()
    naive = pd.to_datetime(ts_raw, format="%Y.%m.%d %H:%M:%S", errors="coerce")
    valid = naive.notna()
    df = df.loc[valid].copy()
    naive = naive.loc[valid]

    # Per-bar DST-aware conversion; drop any rare DST gap/ambiguous timestamp fail-closed.
    tz = ZoneInfo(server_tz)
    localized = naive.dt.tz_localize(tz, ambiguous="NaT", nonexistent="NaT")
    ok = localized.notna()
    df = df.loc[ok].copy()
    utc_idx = localized.loc[ok].dt.tz_convert("UTC")

    out = pd.DataFrame(
        {
            "open": pd.to_numeric(df[cols["OPEN"]], errors="coerce").to_numpy(dtype=np.float64),
            "high": pd.to_numeric(df[cols["HIGH"]], errors="coerce").to_numpy(dtype=np.float64),
            "low": pd.to_numeric(df[cols["LOW"]], errors="coerce").to_numpy(dtype=np.float64),
            "close": pd.to_numeric(df[cols["CLOSE"]], errors="coerce").to_numpy(dtype=np.float64),
            "volume": pd.to_numeric(
                df[cols.get("TICKVOL", cols.get("VOL"))], errors="coerce"
            ).fillna(0.0).to_numpy(dtype=np.float64),
            "spread_points": pd.to_numeric(df[cols["SPREAD"]], errors="coerce")
            .fillna(0.0)
            .to_numpy(dtype=np.float64),
        },
        index=pd.DatetimeIndex(utc_idx, name="open_time_utc"),
    )
    out = out[~out.index.duplicated(keep="last")].sort_index()
    out = out[(out["high"] >= out["low"]) & (out["open"] > 0) & (out["close"] > 0)]
    return out


def load_panel(
    symbols: tuple[str, ...] = DEFAULT_SYMBOLS,
    server_tz: str = "Europe/Athens",
) -> tuple[dict[str, pd.DataFrame], dict[str, InstrumentSpec]]:
    """Loads all symbols and their TOML specs."""
    bars = {sym: load_mt5_h1_csv(sym, server_tz=server_tz) for sym in symbols}
    specs = {sym: load_instrument_spec(sym) for sym in symbols}
    return bars, specs


def quote_to_usd_series(
    symbol_bars: dict[str, pd.DataFrame],
    specs: dict[str, InstrumentSpec],
    target_index: pd.DatetimeIndex,
    currency: str,
) -> pd.Series:
    """Builds exact causal quote->USD conversion series aligned to target_index."""
    if currency == "USD":
        return pd.Series(1.0, index=target_index, dtype=np.float64)
    for sym, spec in specs.items():
        if sym not in symbol_bars:
            continue
        if spec.base == "USD" and spec.quote == currency:
            s = (1.0 / symbol_bars[sym]["close"]).reindex(target_index).ffill()
            return s
        if spec.quote == "USD" and spec.base == currency:
            s = symbol_bars[sym]["close"].reindex(target_index).ffill()
            return s
    raise ValueError(f"No USD conversion pair loaded for quote currency '{currency}'")
