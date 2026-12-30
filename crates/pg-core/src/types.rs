//! Fundamental Forex and Metals domain types.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Supported portfolio currencies and precious metals for net exposure tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Currency {
    /// US Dollar.
    USD,
    /// Euro.
    EUR,
    /// British Pound Sterling.
    GBP,
    /// Japanese Yen.
    JPY,
    /// Australian Dollar.
    AUD,
    /// Canadian Dollar.
    CAD,
    /// Swiss Franc.
    CHF,
    /// New Zealand Dollar.
    NZD,
    /// Gold (spot troy ounce).
    XAU,
    /// Silver (spot troy ounce).
    XAG,
}

impl Currency {
    /// Returns every currency tracked in the portfolio exposure matrix.
    pub const ALL: [Self; 10] = [
        Self::USD,
        Self::EUR,
        Self::GBP,
        Self::JPY,
        Self::AUD,
        Self::CAD,
        Self::CHF,
        Self::NZD,
        Self::XAU,
        Self::XAG,
    ];

    /// Canonical three-letter ISO / spot code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::USD => "USD",
            Self::EUR => "EUR",
            Self::GBP => "GBP",
            Self::JPY => "JPY",
            Self::AUD => "AUD",
            Self::CAD => "CAD",
            Self::CHF => "CHF",
            Self::NZD => "NZD",
            Self::XAU => "XAU",
            Self::XAG => "XAG",
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Broad instrument asset class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetClass {
    /// Spot foreign exchange pair.
    Forex,
    /// Spot precious metal (e.g., XAUUSD, XAGUSD).
    Metal,
    /// Exchange-traded futures contract (e.g., CME MES, MNQ, COMEX MGC).
    Futures,
}

/// Correlation group used for multi-asset exposure caps and anti-hedging enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationGroup {
    /// US equity index products (e.g., MES, ES, MNQ, NQ).
    UsEquityIndex,
    /// Precious and industrial metals (e.g., MGC, GC, XAUUSD, XAGUSD).
    Metals,
    /// Energy contracts (e.g., MCL, CL).
    Energy,
    /// Interest rate / Treasury futures.
    Rates,
    /// G10 spot FX and currency futures.
    FxG10,
    /// Cryptocurrency products.
    Crypto,
    /// Unclassified or standalone instruments.
    Other,
}

impl CorrelationGroup {
    /// Returns every correlation group tracked by exposure and anti-hedging checks.
    pub const ALL: [Self; 7] = [
        Self::UsEquityIndex,
        Self::Metals,
        Self::Energy,
        Self::Rates,
        Self::FxG10,
        Self::Crypto,
        Self::Other,
    ];

    /// Canonical snake_case identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UsEquityIndex => "us_equity_index",
            Self::Metals => "metals",
            Self::Energy => "energy",
            Self::Rates => "rates",
            Self::FxG10 => "fx_g10",
            Self::Crypto => "crypto",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for CorrelationGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// CME Globex / Lucid intraday session classification in `America/New_York`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmeSession {
    /// Extended electronic session outside RTH, flat window, maintenance, and weekend.
    Globex,
    /// Regular Trading Hours (`09:30`–`16:00 ET`, Mon–Fri).
    Rth,
    /// Mandatory Lucid pre-close flat window (`16:40`–`17:00 ET`, Mon–Fri).
    LucidFlatWindow,
    /// Daily CME maintenance break (`17:00`–`18:00 ET`, Mon–Thu).
    MaintenanceBreak,
    /// Weekend close (`Fri 17:00 ET`–`Sun 18:00 ET`).
    WeekendClosed,
}

/// Execution bridge / broker backend kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BrokerKind {
    /// MetaTrader 5 bridge (Spot FX / Metals CFDs).
    #[default]
    Mt5,
    /// NinjaTrader 8 NinjaScript loopback TCP bridge (CME Futures).
    Nt8,
    /// Deterministic in-process simulation / paper replay adapter.
    Sim,
}

/// Order or position direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Long base currency / short quote currency.
    Long,
    /// Short base currency / long quote currency.
    Short,
}

impl Direction {
    /// Signed unit multiplier (`+1` for `Long`, `-1` for `Short`).
    #[must_use]
    pub const fn sign(self) -> i32 {
        match self {
            Self::Long => 1,
            Self::Short => -1,
        }
    }

    /// Returns the opposite trade direction.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Long => Self::Short,
            Self::Short => Self::Long,
        }
    }
}

/// Account execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// Emit tickets only; human places/logs manually.
    SignalOnly,
    /// Automated execution restricted by bridge DEMO interlock.
    Demo,
    /// Real/funded account execution (requires explicit human activation).
    Live,
}

/// Prop-firm evaluation/funding structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramType {
    /// Instant funding (e.g., FundingPips Zero).
    Instant,
    /// One-step evaluation.
    OneStep,
    /// Two-step evaluation.
    TwoStep,
    /// Futures evaluation phase (e.g., LucidFlex / LucidPro Eval).
    FuturesEval,
    /// Futures funded phase (e.g., LucidFlex / LucidPro Funded).
    FuturesFunded,
}

/// DST-aware global trading session classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradingSession {
    /// Tokyo / Asian session.
    Tokyo,
    /// London session.
    London,
    /// New York session (includes London/NY overlap).
    NewYork,
    /// Low-liquidity daily rollover window.
    Rollover,
}

/// Computes a deterministic, platform-independent MT5 magic number scoped to
/// `(account_id, strategy_id, symbol)`.
///
/// Uses 64-bit FNV-1a masked into `1..=i64::MAX` so the value fits identically in
/// MT5 (`ulong`), SQLite (`INTEGER`), and JSON across restarts and platforms.
#[must_use]
pub fn magic_number(account_id: &str, strategy_id: &str, symbol: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    const MASK_POSITIVE_I64: u64 = 0x7fff_ffff_ffff_ffff;

    let mut hash = FNV_OFFSET;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(FNV_PRIME);
        }
    };

    feed(&mut hash, account_id.as_bytes());
    feed(&mut hash, &[0xff]);
    feed(&mut hash, strategy_id.as_bytes());
    feed(&mut hash, &[0xff]);
    for ch in symbol.bytes() {
        let upper = ch.to_ascii_uppercase();
        feed(&mut hash, &[upper]);
    }

    let masked = hash & MASK_POSITIVE_I64;
    if masked == 0 {
        1
    } else {
        masked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_number_is_deterministic_case_insensitive_symbol_and_scoped() {
        let a = magic_number("fp_zero_1", "london_pullback", "EURUSD");
        let b = magic_number("fp_zero_1", "london_pullback", "eurusd");
        let c = magic_number("fp_zero_2", "london_pullback", "EURUSD");
        let d = magic_number("fp_zero_1", "london_pullback", "GBPUSD");

        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert!(a >= 1);
        assert!(a <= i64::MAX as u64);
    }

    #[test]
    fn direction_sign_and_opposite() {
        assert_eq!(Direction::Long.sign(), 1);
        assert_eq!(Direction::Short.sign(), -1);
        assert_eq!(Direction::Long.opposite(), Direction::Short);
        assert_eq!(Direction::Short.opposite(), Direction::Long);
    }

    #[test]
    fn correlation_group_all_and_display_are_unique() {
        assert_eq!(CorrelationGroup::ALL.len(), 7);
        let mut seen = std::collections::BTreeSet::new();
        for g in CorrelationGroup::ALL {
            assert!(seen.insert(g.to_string()));
            assert_eq!(g.to_string(), g.as_str());
        }
    }

    #[test]
    fn broker_kind_defaults_to_mt5_and_roundtrips_serde() {
        assert_eq!(BrokerKind::default(), BrokerKind::Mt5);
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Wrap {
            broker_kind: BrokerKind,
        }
        let encoded = toml::to_string(&Wrap {
            broker_kind: BrokerKind::Nt8,
        })
        .unwrap_or_default();
        assert_eq!(encoded.trim(), "broker_kind = \"nt8\"");
        let decoded: Wrap = toml::from_str(&encoded).unwrap_or(Wrap {
            broker_kind: BrokerKind::Sim,
        });
        assert_eq!(decoded.broker_kind, BrokerKind::Nt8);
    }
}
