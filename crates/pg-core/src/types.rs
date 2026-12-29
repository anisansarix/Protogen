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
}
