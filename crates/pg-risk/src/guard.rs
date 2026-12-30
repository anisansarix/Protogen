//! Fail-closed `RiskGuard` combining compliance gates, quote freshness, spread caps,
//! exact floor lot sizing, and portfolio currency-exposure netting.

use chrono::{DateTime, Utc};
use pg_compliance::ComplianceDecision;
use pg_core::decimal::{checked_mul, round_money};
use pg_core::{
    magic_number, Direction, FuturesInstrumentConfig, InstrumentConfig, LiveSymbolSpec,
    OpenPosition, PropFirmProfile, ScalingTier, SignalTicket,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::RiskError;
use crate::exposure::{
    check_anti_hedging, CorrelationExposureMatrix, CurrencyExposureMatrix, SiblingAccountExposure,
};
use crate::sizing::{compute_futures_contracts, compute_lot_size, FuturesSizingInput, SizingInput};

/// Per-entry context supplied to [`RiskGuard::evaluate_entry`].
#[derive(Debug, Clone)]
pub struct RiskGuardContext<'a> {
    /// Target account ID.
    pub account_id: &'a str,
    /// Originating strategy ID.
    pub strategy_id: &'a str,
    /// Prop-firm rule and risk-cap profile.
    pub profile: &'a PropFirmProfile,
    /// Authoritative compliance decision from `pg-compliance`.
    pub compliance: &'a ComplianceDecision,
    /// Instrument template configuration.
    pub instrument: &'a InstrumentConfig,
    /// Live broker symbol spec and bid/ask quote.
    pub live_spec: &'a LiveSymbolSpec,
    /// Current open and pending positions across the account.
    pub open_positions: &'a [OpenPosition],
    /// Number of trades already opened today for this symbol.
    pub trades_today_for_symbol: u32,
    /// Effective equity used for sizing.
    pub effective_equity: Decimal,
    /// Proposed trade direction.
    pub direction: Direction,
    /// Intended entry price.
    pub entry_price: Decimal,
    /// Mandatory broker-side Stop-Loss price.
    pub stop_loss: Decimal,
    /// Optional Take-Profit price.
    pub take_profit: Option<Decimal>,
    /// Maximum allowed live quote age in seconds (fail-closed on stale ticks).
    pub max_tick_age_seconds: i64,
    /// Maximum allowed spread in price units.
    pub max_allowed_spread_price: Decimal,
    /// Optional per-account maximum lot size cap.
    pub max_lot_cap: Decimal,
    /// Evaluation timestamp in UTC.
    pub now_utc: DateTime<Utc>,
}

/// Decision returned by [`RiskGuard::evaluate_entry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RiskGuardOutcome {
    /// Entry passed every safety, compliance, sizing, and currency-exposure gate.
    Approved {
        /// Ready-to-execute/display ticket with exact floored `actual_risk_usd`.
        ticket: SignalTicket,
        /// Projected post-trade currency exposure matrix.
        post_trade_exposure: CurrencyExposureMatrix,
    },
    /// Entry blocked (ticket always carries `final_lot_size = 0` and `actual_risk_usd = 0.00`).
    Rejected {
        /// Machine/human-readable reasons for rejection.
        reasons: Vec<String>,
        /// Zero-lot diagnostic ticket.
        ticket: SignalTicket,
        /// Unchanged pre-trade currency exposure matrix.
        current_exposure: CurrencyExposureMatrix,
    },
}

/// Per-entry context supplied to [`RiskGuard::evaluate_futures_entry`].
#[derive(Debug, Clone)]
pub struct FuturesRiskGuardContext<'a> {
    /// Target account ID.
    pub account_id: &'a str,
    /// Originating strategy ID.
    pub strategy_id: &'a str,
    /// Prop-firm rule and risk-cap profile.
    pub profile: &'a PropFirmProfile,
    /// Authoritative compliance decision from `pg-compliance`.
    pub compliance: &'a ComplianceDecision,
    /// Futures contract template configuration.
    pub instrument: &'a FuturesInstrumentConfig,
    /// Live broker symbol spec and bid/ask quote.
    pub live_spec: &'a LiveSymbolSpec,
    /// Current open and pending positions across this account (including manual positions).
    pub open_positions: &'a [OpenPosition],
    /// Cross-account sibling exposure snapshots for anti-hedging enforcement.
    pub sibling_accounts: &'a [SiblingAccountExposure],
    /// Number of trades already opened today for this contract root.
    pub trades_today_for_symbol: u32,
    /// Closed account balance used to resolve profit-gated scaling tiers.
    pub closed_balance: Decimal,
    /// Effective account equity used for sizing.
    pub effective_equity: Decimal,
    /// Proposed trade direction.
    pub direction: Direction,
    /// Intended entry price.
    pub entry_price: Decimal,
    /// Mandatory broker-side Stop-Loss price.
    pub stop_loss: Decimal,
    /// Optional Take-Profit price.
    pub take_profit: Option<Decimal>,
    /// Maximum allowed live quote age in seconds (fail-closed on stale ticks).
    pub max_tick_age_seconds: i64,
    /// Maximum allowed spread in price units.
    pub max_allowed_spread_price: Decimal,
    /// Account/strategy maximum contract cap (before scaling-tier narrowing).
    pub max_contracts_cap: u32,
    /// Minimum broker stop distance in ticks.
    pub stops_level_ticks: u32,
    /// Evaluation timestamp in UTC.
    pub now_utc: DateTime<Utc>,
}

/// Decision returned by [`RiskGuard::evaluate_futures_entry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum FuturesRiskGuardOutcome {
    /// Entry passed every futures safety, compliance, anti-hedging, scaling, sizing, and exposure gate.
    Approved {
        /// Ready-to-execute/display ticket with exact floored integer contracts and fee-inclusive risk.
        ticket: SignalTicket,
        /// Projected post-trade correlation exposure matrix.
        post_trade_exposure: CorrelationExposureMatrix,
        /// Active scaling-tier cap in micro-equivalents (`None` if uncapped).
        active_scaling_cap_micros: Option<u32>,
    },
    /// Entry blocked (ticket always carries `final_lot_size = 0` and `actual_risk_usd = 0.00`).
    Rejected {
        /// Machine/human-readable reasons for rejection.
        reasons: Vec<String>,
        /// Zero-contract diagnostic ticket.
        ticket: SignalTicket,
        /// Unchanged pre-trade correlation exposure matrix.
        current_exposure: CorrelationExposureMatrix,
        /// Active scaling-tier cap in micro-equivalents (`None` if uncapped).
        active_scaling_cap_micros: Option<u32>,
    },
}

/// Resolves the active maximum simultaneous micro-equivalent contract cap from profit-gated tiers.
///
/// Returns `Some(tier.max_micro_contracts)` for the highest tier whose `min_profit_usd` is met
/// (`closed_profit_usd >= tier.min_profit_usd`). When `closed_profit_usd` is below the lowest
/// tier threshold (e.g., negative drawdown on LucidFlex `$0` base tier), returns the lowest
/// tier's micro cap. Returns `None` when `tiers` is empty (uncapped).
#[must_use]
pub fn resolve_scaling_cap_micros(
    closed_profit_usd: Decimal,
    tiers: &[ScalingTier],
) -> Option<u32> {
    if tiers.is_empty() {
        return None;
    }

    let mut active: Option<&ScalingTier> = None;
    for tier in tiers {
        if closed_profit_usd >= tier.min_profit_usd {
            match active {
                Some(cur) if cur.min_profit_usd >= tier.min_profit_usd => {}
                _ => active = Some(tier),
            }
        }
    }

    if let Some(tier) = active {
        return Some(tier.max_micro_contracts);
    }

    tiers
        .iter()
        .min_by_key(|tier| tier.min_profit_usd)
        .map(|tier| tier.max_micro_contracts)
}

/// Stateless, deterministic risk gate shared identically across backtest, demo, and live.
#[derive(Debug, Default, Clone, Copy)]
pub struct RiskGuard;

impl RiskGuard {
    /// Evaluates a proposed entry fail-closed against every safety invariant.
    pub fn evaluate_entry(ctx: &RiskGuardContext<'_>) -> Result<RiskGuardOutcome, RiskError> {
        let mut reasons = Vec::new();
        let current_exposure = CurrencyExposureMatrix::from_positions(ctx.open_positions);
        let magic = magic_number(ctx.account_id, ctx.strategy_id, &ctx.instrument.symbol);

        // 1. Compliance gate (DD limits, daily profit lock, currency news blackout).
        if !ctx.compliance.can_open_new_entry {
            if ctx.compliance.block_reasons.is_empty() {
                reasons.push("compliance gate blocked new entry".to_owned());
            } else {
                reasons.extend(ctx.compliance.block_reasons.clone());
            }
        }

        // 1b. Verify live broker spec matches requested instrument.
        if !ctx
            .live_spec
            .symbol
            .eq_ignore_ascii_case(&ctx.instrument.symbol)
        {
            reasons.push(format!(
                "live_spec symbol mismatch: expected {}, got {}",
                ctx.instrument.symbol, ctx.live_spec.symbol
            ));
        }

        // 1b. Validate live broker spec matches futures contract.
        if let Err(err) = ctx.live_spec.validate() {
            reasons.push(format!("invalid live broker spec: {err}"));
        }
        if !ctx
            .live_spec
            .symbol
            .eq_ignore_ascii_case(&ctx.instrument.symbol)
        {
            reasons.push(format!(
                "live_spec symbol mismatch: expected {}, got {}",
                ctx.instrument.symbol, ctx.live_spec.symbol
            ));
        }

        // 2. Fail-closed stale tick check.
        let tick_age_secs = (ctx.now_utc - ctx.live_spec.updated_at_utc).num_seconds();
        if tick_age_secs > ctx.max_tick_age_seconds || tick_age_secs < -5 {
            reasons.push(format!(
                "stale or invalid quote age ({tick_age_secs}s > {}s)",
                ctx.max_tick_age_seconds
            ));
        }

        // 3. Fail-closed spread check.
        let live_spread = ctx.live_spec.spread();
        if live_spread > ctx.max_allowed_spread_price {
            reasons.push(format!(
                "live spread {live_spread} exceeds max allowed {}",
                ctx.max_allowed_spread_price
            ));
        }

        // 4. Max open positions cap.
        if current_exposure.position_count >= ctx.profile.max_open_positions {
            reasons.push(format!(
                "max open positions reached ({}/{})",
                current_exposure.position_count, ctx.profile.max_open_positions
            ));
        }

        // 5. Optional per-instrument daily trade cap (e.g., XAUUSD max 1/day).
        if let Some(max_day) = ctx.instrument.max_trades_per_day {
            if ctx.trades_today_for_symbol >= max_day {
                reasons.push(format!(
                    "{} daily trade cap reached ({}/{max_day})",
                    ctx.instrument.symbol, ctx.trades_today_for_symbol
                ));
            }
        }

        // 6. Exact broker-spec floor lot sizing.
        let sizing = compute_lot_size(&SizingInput {
            effective_equity: ctx.effective_equity,
            base_risk_pct: ctx.profile.default_risk_per_trade_pct,
            max_risk_pct: ctx.profile.max_risk_per_trade_pct,
            compliance_risk_multiplier: ctx.compliance.risk_multiplier,
            instrument_risk_factor: ctx.instrument.default_risk_factor,
            max_lot_cap: ctx.max_lot_cap,
            direction: ctx.direction,
            entry_price: ctx.entry_price,
            stop_loss: ctx.stop_loss,
            spec: ctx.live_spec,
        })?;

        if let Some(skip) = &sizing.skip_reason {
            reasons.push(skip.clone());
        }

        // If any pre-sizing or sizing block occurred, fail closed with zero lot & zero risk.
        if !reasons.is_empty() {
            let ticket = SignalTicket::build(
                ctx.account_id.to_owned(),
                ctx.strategy_id.to_owned(),
                ctx.instrument.symbol.clone(),
                ctx.direction,
                magic,
                ctx.entry_price,
                ctx.stop_loss,
                ctx.take_profit,
                Decimal::ZERO,
                sizing.loss_per_lot_usd,
                ctx.effective_equity,
                ctx.now_utc,
            )?;
            return Ok(RiskGuardOutcome::Rejected {
                reasons,
                ticket,
                current_exposure,
            });
        }

        // 7. Portfolio total open risk cap.
        let post_trade_exposure = current_exposure.with_candidate(
            ctx.instrument.base_currency,
            ctx.instrument.quote_currency,
            ctx.direction,
            sizing.actual_risk_pct,
        );
        if post_trade_exposure.total_open_risk_pct > ctx.profile.max_total_open_risk_pct {
            reasons.push(format!(
                "total open risk {} exceeds cap {}",
                post_trade_exposure.total_open_risk_pct, ctx.profile.max_total_open_risk_pct
            ));
        }

        // 8. Net single-currency exposure cap (allow strictly exposure-reducing legs).
        for currency in [ctx.instrument.base_currency, ctx.instrument.quote_currency] {
            let pre_abs = current_exposure.net(currency).abs();
            let post_abs = post_trade_exposure.net(currency).abs();
            if post_abs > ctx.profile.max_currency_exposure_pct && post_abs >= pre_abs {
                reasons.push(format!(
                    "net {currency} exposure {} exceeds cap {}",
                    post_trade_exposure.net(currency),
                    ctx.profile.max_currency_exposure_pct
                ));
            }
        }

        if !reasons.is_empty() {
            let ticket = SignalTicket::build(
                ctx.account_id.to_owned(),
                ctx.strategy_id.to_owned(),
                ctx.instrument.symbol.clone(),
                ctx.direction,
                magic,
                ctx.entry_price,
                ctx.stop_loss,
                ctx.take_profit,
                Decimal::ZERO,
                sizing.loss_per_lot_usd,
                ctx.effective_equity,
                ctx.now_utc,
            )?;
            return Ok(RiskGuardOutcome::Rejected {
                reasons,
                ticket,
                current_exposure,
            });
        }

        let ticket = SignalTicket::build(
            ctx.account_id.to_owned(),
            ctx.strategy_id.to_owned(),
            ctx.instrument.symbol.clone(),
            ctx.direction,
            magic,
            ctx.entry_price,
            ctx.stop_loss,
            ctx.take_profit,
            sizing.final_lot_size,
            sizing.loss_per_lot_usd,
            ctx.effective_equity,
            ctx.now_utc,
        )?;

        Ok(RiskGuardOutcome::Approved {
            ticket,
            post_trade_exposure,
        })
    }

    /// Evaluates a proposed futures entry fail-closed against compliance gates, quote freshness,
    /// spread cap, position/daily trade caps, intra- & cross-account anti-hedging, scaling tiers,
    /// fee-inclusive integer contract sizing (capped by DLL/MLL room), and group/total risk caps.
    pub fn evaluate_futures_entry(
        ctx: &FuturesRiskGuardContext<'_>,
    ) -> Result<FuturesRiskGuardOutcome, RiskError> {
        let mut reasons = Vec::new();
        let current_exposure = CorrelationExposureMatrix::from_positions(ctx.open_positions);
        let magic = magic_number(ctx.account_id, ctx.strategy_id, &ctx.instrument.symbol);
        let group = ctx.instrument.correlation_group;

        // 1. Compliance gate (flat window, soft DLL, microscalp latch, eval_passed, DD buffers).
        if !ctx.compliance.can_open_new_entry {
            reasons.extend(ctx.compliance.block_reasons.clone());
        }
        if (ctx.compliance.in_entry_halt_window || ctx.compliance.in_force_flat_window)
            && !reasons
                .iter()
                .any(|r| r.contains("flat") || r.contains("halt") || r.contains("window"))
        {
            reasons.push("session flat/entry-halt window active".to_owned());
        }
        if ctx.compliance.soft_dll_tripped && !reasons.iter().any(|r| r.contains("DLL")) {
            reasons.push("soft DLL pause tripped".to_owned());
        }
        if ctx.compliance.microscalp_halt_latched
            && !reasons.iter().any(|r| r.contains("microscalp"))
        {
            reasons.push("microscalping entry halt latched".to_owned());
        }
        if ctx.compliance.eval_passed && !reasons.iter().any(|r| r.contains("eval")) {
            reasons.push("evaluation passed; awaiting funded promotion".to_owned());
        }

        // 1b. Validate live broker spec matches futures contract.
        if let Err(err) = ctx.live_spec.validate() {
            reasons.push(format!("invalid live broker spec: {err}"));
        }
        if !ctx
            .live_spec
            .symbol
            .eq_ignore_ascii_case(&ctx.instrument.symbol)
        {
            reasons.push(format!(
                "live_spec symbol mismatch: expected {}, got {}",
                ctx.instrument.symbol, ctx.live_spec.symbol
            ));
        }

        // 2. Fail-closed stale tick check.
        let tick_age_secs = (ctx.now_utc - ctx.live_spec.updated_at_utc).num_seconds();
        if tick_age_secs > ctx.max_tick_age_seconds || tick_age_secs < -5 {
            reasons.push(format!(
                "stale or invalid quote age ({tick_age_secs}s > {}s)",
                ctx.max_tick_age_seconds
            ));
        }

        // 3. Fail-closed spread check.
        let live_spread = ctx.live_spec.spread();
        if live_spread > ctx.max_allowed_spread_price {
            reasons.push(format!(
                "live spread {live_spread} exceeds max allowed {}",
                ctx.max_allowed_spread_price
            ));
        }

        // 4. Max open positions cap.
        if current_exposure.position_count >= ctx.profile.max_open_positions {
            reasons.push(format!(
                "max open positions reached ({}/{})",
                current_exposure.position_count, ctx.profile.max_open_positions
            ));
        }

        // 5. Optional per-instrument daily trade cap.
        if let Some(max_day) = ctx.instrument.max_trades_per_day {
            if ctx.trades_today_for_symbol >= max_day {
                reasons.push(format!(
                    "{} daily trade cap reached ({}/{max_day})",
                    ctx.instrument.symbol, ctx.trades_today_for_symbol
                ));
            }
        }

        // 6. Intra-account (including manual) & cross-account anti-hedging guard.
        reasons.extend(check_anti_hedging(
            group,
            ctx.direction,
            ctx.open_positions,
            ctx.sibling_accounts,
        ));

        // 7. Scaling tier cap (`1 mini = 10 micro` equivalents).
        let closed_profit_usd = ctx.closed_balance - ctx.profile.initial_balance;
        let active_scaling_cap_micros =
            resolve_scaling_cap_micros(closed_profit_usd, &ctx.profile.scaling_tiers);
        let weight = ctx.instrument.micro_equivalent_weight.max(1);
        let effective_max_contracts_cap = if let Some(cap) = active_scaling_cap_micros {
            let remaining_micros = cap.saturating_sub(current_exposure.total_micro_equivalents);
            let max_by_scaling = remaining_micros / weight;
            if max_by_scaling == 0 {
                reasons.push(format!(
                    "scaling tier cap reached ({}/{cap} micro-eq open, need {weight})",
                    current_exposure.total_micro_equivalents
                ));
            }
            ctx.max_contracts_cap.min(max_by_scaling)
        } else {
            ctx.max_contracts_cap
        };

        // 8. Fee-inclusive integer contract floor sizing capped by REMAINING DLL and MLL room
        //    (existing open positions' stop-loss risk MUST be subtracted first).
        let open_sl_risk_usd = current_exposure
            .total_open_risk_pct
            .saturating_mul(ctx.effective_equity)
            .max(Decimal::ZERO);
        let remaining_dll_room_usd =
            (ctx.compliance.daily_loss_room_usd - open_sl_risk_usd).max(Decimal::ZERO);
        let remaining_mll_room_usd =
            (ctx.compliance.overall_dd_room_usd - open_sl_risk_usd).max(Decimal::ZERO);
        let sizing = compute_futures_contracts(&FuturesSizingInput {
            effective_equity: ctx.effective_equity,
            base_risk_pct: ctx.profile.default_risk_per_trade_pct,
            max_risk_pct: ctx.profile.max_risk_per_trade_pct,
            compliance_risk_multiplier: ctx.compliance.risk_multiplier,
            instrument_risk_factor: ctx.instrument.default_risk_factor,
            max_contracts_cap: effective_max_contracts_cap,
            remaining_dll_room_usd: Some(remaining_dll_room_usd),
            remaining_mll_room_usd: Some(remaining_mll_room_usd),
            direction: ctx.direction,
            entry_price: ctx.entry_price,
            stop_loss: ctx.stop_loss,
            instrument: ctx.instrument,
            stops_level_ticks: ctx.stops_level_ticks,
        })?;

        if let Some(skip) = &sizing.skip_reason {
            reasons.push(skip.clone());
        }

        if !reasons.is_empty() {
            let mut ticket = SignalTicket::build(
                ctx.account_id.to_owned(),
                ctx.strategy_id.to_owned(),
                ctx.instrument.symbol.clone(),
                ctx.direction,
                magic,
                ctx.entry_price,
                ctx.stop_loss,
                ctx.take_profit,
                Decimal::ZERO,
                sizing.loss_per_lot_usd,
                ctx.effective_equity,
                ctx.now_utc,
            )?;
            ticket.correlation_group = Some(group);
            ticket.estimated_rt_fees_usd = Decimal::ZERO;
            return Ok(FuturesRiskGuardOutcome::Rejected {
                reasons,
                ticket,
                current_exposure,
                active_scaling_cap_micros,
            });
        }

        // 9. Post-trade scaling, group risk, and total open risk caps.
        let candidate_contracts =
            sizing
                .final_lot_size
                .to_u32()
                .ok_or_else(|| RiskError::InvalidInput {
                    field: "final_lot_size",
                    reason: format!(
                        "non-integer or out-of-range contract count {}",
                        sizing.final_lot_size
                    ),
                })?;
        let candidate_micro_eq = candidate_contracts.saturating_mul(weight);
        let post_trade_exposure = current_exposure.with_candidate(
            group,
            ctx.direction,
            sizing.actual_risk_pct,
            candidate_micro_eq,
        );

        if let Some(cap) = active_scaling_cap_micros {
            if post_trade_exposure.total_micro_equivalents > cap {
                reasons.push(format!(
                    "scaling tier cap exceeded ({}/{cap} micro-eq)",
                    post_trade_exposure.total_micro_equivalents
                ));
            }
        }

        let max_group_risk_pct = ctx.profile.effective_max_group_risk_pct();
        let post_group_risk = post_trade_exposure.group(group).total_risk_pct;
        if post_group_risk > max_group_risk_pct {
            reasons.push(format!(
                "{group} group risk {post_group_risk} exceeds cap {max_group_risk_pct}"
            ));
        }

        if post_trade_exposure.total_open_risk_pct > ctx.profile.max_total_open_risk_pct {
            reasons.push(format!(
                "total open risk {} exceeds cap {}",
                post_trade_exposure.total_open_risk_pct, ctx.profile.max_total_open_risk_pct
            ));
        }

        if !reasons.is_empty() {
            let mut ticket = SignalTicket::build(
                ctx.account_id.to_owned(),
                ctx.strategy_id.to_owned(),
                ctx.instrument.symbol.clone(),
                ctx.direction,
                magic,
                ctx.entry_price,
                ctx.stop_loss,
                ctx.take_profit,
                Decimal::ZERO,
                sizing.loss_per_lot_usd,
                ctx.effective_equity,
                ctx.now_utc,
            )?;
            ticket.correlation_group = Some(group);
            ticket.estimated_rt_fees_usd = Decimal::ZERO;
            return Ok(FuturesRiskGuardOutcome::Rejected {
                reasons,
                ticket,
                current_exposure,
                active_scaling_cap_micros,
            });
        }

        let mut ticket = SignalTicket::build(
            ctx.account_id.to_owned(),
            ctx.strategy_id.to_owned(),
            ctx.instrument.symbol.clone(),
            ctx.direction,
            magic,
            ctx.entry_price,
            ctx.stop_loss,
            ctx.take_profit,
            sizing.final_lot_size,
            sizing.loss_per_lot_usd,
            ctx.effective_equity,
            ctx.now_utc,
        )?;
        ticket.correlation_group = Some(group);
        ticket.estimated_rt_fees_usd = round_money(checked_mul(
            sizing.final_lot_size,
            ctx.instrument.round_trip_fees_per_contract_usd(),
            "estimated_rt_fees_usd",
        )?);

        Ok(FuturesRiskGuardOutcome::Approved {
            ticket,
            post_trade_exposure,
            active_scaling_cap_micros,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use chrono::{Duration, TimeZone};
    use pg_compliance::{evaluate_compliance, AccountComplianceState, NewsCalendarStatus};
    use pg_core::Currency;
    use rust_decimal_macros::dec;
    use std::path::PathBuf;

    use super::*;

    fn load_fp() -> PropFirmProfile {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/prop_firms/fundingpips_zero_25k.toml");
        PropFirmProfile::from_toml_file(&path).unwrap()
    }

    fn load_instrument(symbol: &str) -> InstrumentConfig {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/instruments/{symbol}.toml"));
        InstrumentConfig::from_toml_file(&path).unwrap()
    }

    fn live_spec(symbol: &str, bid: Decimal, ask: Decimal, now: DateTime<Utc>) -> LiveSymbolSpec {
        LiveSymbolSpec {
            symbol: symbol.to_owned(),
            tick_size: dec!(0.00001),
            tick_value: dec!(1.00),
            contract_size: dec!(100000),
            volume_min: dec!(0.01),
            volume_max: dec!(100.00),
            volume_step: dec!(0.01),
            stops_level_points: 20,
            digits: 5,
            bid,
            ask,
            updated_at_utc: now,
        }
    }

    fn safe_compliance(profile: &PropFirmProfile, now: DateTime<Utc>) -> ComplianceDecision {
        let mut state = AccountComplianceState::new("fp1", profile, now).unwrap();
        let cal = NewsCalendarStatus::Fresh {
            events: vec![],
            updated_at_utc: now,
        };
        evaluate_compliance(
            profile,
            &mut state,
            dec!(25000),
            dec!(25000),
            now,
            None,
            &cal,
        )
        .unwrap()
    }

    #[test]
    fn blocks_third_correlated_short_usd_position() {
        let profile = load_fp(); // max_currency_exposure_pct = 0.0060
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let comp = safe_compliance(&profile, now);
        let inst = load_instrument("AUDUSD");
        let spec = live_spec("AUDUSD", dec!(0.66500), dec!(0.66506), now);

        let open = vec![
            OpenPosition {
                symbol: "EURUSD".to_owned(),
                base_currency: Currency::EUR,
                quote_currency: Currency::USD,
                direction: Direction::Long,
                risk_pct: dec!(0.0025),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
            OpenPosition {
                symbol: "GBPUSD".to_owned(),
                base_currency: Currency::GBP,
                quote_currency: Currency::USD,
                direction: Direction::Long,
                risk_pct: dec!(0.0025),
                correlation_group: None,
                micro_equivalent_count: 0,
            },
        ];

        let out = RiskGuard::evaluate_entry(&RiskGuardContext {
            account_id: "fp1",
            strategy_id: "london_pb",
            profile: &profile,
            compliance: &comp,
            instrument: &inst,
            live_spec: &spec,
            open_positions: &open,
            trades_today_for_symbol: 0,
            effective_equity: dec!(25000.00),
            direction: Direction::Long,
            entry_price: dec!(0.66500),
            stop_loss: dec!(0.66300),
            take_profit: Some(dec!(0.66800)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.00020),
            max_lot_cap: dec!(10.00),
            now_utc: now,
        })
        .unwrap();

        match out {
            RiskGuardOutcome::Rejected {
                reasons, ticket, ..
            } => {
                assert!(reasons.iter().any(|r| r.contains("net USD exposure")));
                assert_eq!(ticket.final_lot_size, Decimal::ZERO);
                assert_eq!(ticket.actual_risk_usd, Decimal::ZERO);
            }
            RiskGuardOutcome::Approved { .. } => {
                panic!("expected correlated USD exposure rejection");
            }
        }
    }

    #[test]
    fn blocks_stale_ticks_and_wide_spread_fail_closed() {
        let profile = load_fp();
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let comp = safe_compliance(&profile, now);
        let inst = load_instrument("EURUSD");
        let stale_spec = live_spec(
            "EURUSD",
            dec!(1.08500),
            dec!(1.08540), // 4 pips > 2 pips
            now - Duration::seconds(60),
        );

        let out = RiskGuard::evaluate_entry(&RiskGuardContext {
            account_id: "fp1",
            strategy_id: "london_pb",
            profile: &profile,
            compliance: &comp,
            instrument: &inst,
            live_spec: &stale_spec,
            open_positions: &[],
            trades_today_for_symbol: 0,
            effective_equity: dec!(25000.00),
            direction: Direction::Long,
            entry_price: dec!(1.08500),
            stop_loss: dec!(1.08300),
            take_profit: Some(dec!(1.08800)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.00020),
            max_lot_cap: dec!(10.00),
            now_utc: now,
        })
        .unwrap();

        match out {
            RiskGuardOutcome::Rejected {
                reasons, ticket, ..
            } => {
                assert!(reasons.iter().any(|r| r.contains("stale")));
                assert!(reasons.iter().any(|r| r.contains("spread")));
                assert_eq!(ticket.actual_risk_usd, Decimal::ZERO);
            }
            RiskGuardOutcome::Approved { .. } => {
                panic!("expected fail-closed rejection on stale quote and wide spread");
            }
        }
    }

    #[test]
    fn approves_clean_eurusd_entry_with_exact_ticket_and_exposure() {
        let profile = load_fp();
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 9, 0, 0).unwrap();
        let comp = safe_compliance(&profile, now);
        let inst = load_instrument("EURUSD");
        let spec = live_spec("EURUSD", dec!(1.08500), dec!(1.08504), now);

        let out = RiskGuard::evaluate_entry(&RiskGuardContext {
            account_id: "fp1",
            strategy_id: "london_pb",
            profile: &profile,
            compliance: &comp,
            instrument: &inst,
            live_spec: &spec,
            open_positions: &[],
            trades_today_for_symbol: 0,
            effective_equity: dec!(25000.00),
            direction: Direction::Long,
            entry_price: dec!(1.08500),
            stop_loss: dec!(1.08300),
            take_profit: Some(dec!(1.08800)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.00020),
            max_lot_cap: dec!(10.00),
            now_utc: now,
        })
        .unwrap();

        match out {
            RiskGuardOutcome::Approved {
                ticket,
                post_trade_exposure,
            } => {
                assert_eq!(ticket.final_lot_size, dec!(0.31));
                assert_eq!(ticket.actual_risk_usd, dec!(62.00));
                assert_eq!(post_trade_exposure.net(Currency::EUR), dec!(0.00248));
                assert_eq!(post_trade_exposure.net(Currency::USD), dec!(-0.00248));
            }
            RiskGuardOutcome::Rejected { reasons, .. } => {
                panic!("expected approval, got rejected: {reasons:?}");
            }
        }
    }
}
