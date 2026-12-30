//! TDD integration and property tests for futures sizing, scaling tiers,
//! correlation-group exposure, anti-hedging, and `RiskGuard::evaluate_futures_entry`.

#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use chrono::{DateTime, Duration, TimeZone, Utc};
    use pg_compliance::{evaluate_compliance, AccountComplianceState, NewsCalendarStatus};
    use pg_core::{
        CorrelationGroup, Currency, Direction, FuturesInstrumentConfig, LiveSymbolSpec,
        OpenPosition, PropFirmProfile, ScalingTier,
    };
    use pg_risk::{
        check_anti_hedging, compute_futures_contracts, resolve_scaling_cap_micros,
        CorrelationExposureMatrix, FuturesRiskGuardContext, FuturesRiskGuardOutcome,
        FuturesSizingInput, RiskError, RiskGuard, SiblingAccountExposure,
    };
    use proptest::prelude::*;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    fn load_profile(name: &str) -> PropFirmProfile {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/prop_firms/{name}.toml"));
        PropFirmProfile::from_toml_file(&path).unwrap()
    }

    fn load_futures(root: &str) -> FuturesInstrumentConfig {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../config/futures/{root}.toml"));
        FuturesInstrumentConfig::from_toml_file(&path).unwrap()
    }

    fn make_live_spec(
        symbol: &str,
        bid: Decimal,
        ask: Decimal,
        now: DateTime<Utc>,
    ) -> LiveSymbolSpec {
        LiveSymbolSpec {
            symbol: symbol.to_owned(),
            tick_size: dec!(0.25),
            tick_value: dec!(1.25),
            contract_size: dec!(5),
            volume_min: dec!(1),
            volume_max: dec!(40),
            volume_step: dec!(1),
            stops_level_points: 1,
            digits: 2,
            bid,
            ask,
            updated_at_utc: now,
        }
    }

    fn safe_lucid_compliance(
        profile: &PropFirmProfile,
        balance: Decimal,
        equity: Decimal,
        now: DateTime<Utc>,
    ) -> pg_compliance::ComplianceDecision {
        let mut state = AccountComplianceState::new("lucid1", profile, now).unwrap();
        let cal = NewsCalendarStatus::Unavailable;
        evaluate_compliance(profile, &mut state, balance, equity, now, None, &cal).unwrap()
    }

    fn rth_utc() -> DateTime<Utc> {
        // Monday 2026-06-15 14:30 UTC = 10:30 EDT (RTH, outside flat window)
        Utc.with_ymd_and_hms(2026, 6, 15, 14, 30, 0).unwrap()
    }

    fn make_futures_pos(
        symbol: &str,
        group: CorrelationGroup,
        direction: Direction,
        risk_pct: Decimal,
        micro_eq: u32,
    ) -> OpenPosition {
        OpenPosition {
            symbol: symbol.to_owned(),
            base_currency: Currency::USD,
            quote_currency: Currency::USD,
            direction,
            risk_pct,
            correlation_group: Some(group),
            micro_equivalent_count: micro_eq,
        }
    }

    #[test]
    fn futures_sizing_floors_integer_contracts_and_includes_rt_fees() {
        let mes = load_futures("MES");
        // Budget: $50,000 * 0.0015 = $75.00
        // SL: 5500.00 -> 5496.00 = 4.00 pts = 16 ticks * $1.25 = $20.00 + $1.24 RT fees = $21.24/contract
        // 75.00 / 21.24 = 3.531... -> floor to 3 contracts -> actual risk $63.72
        let res = compute_futures_contracts(&FuturesSizingInput {
            effective_equity: dec!(50000.00),
            base_risk_pct: dec!(0.0015),
            max_risk_pct: dec!(0.0025),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: dec!(1),
            max_contracts_cap: 20,
            remaining_dll_room_usd: None,
            remaining_mll_room_usd: None,
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            instrument: &mes,
            stops_level_ticks: 1,
        })
        .unwrap();

        assert_eq!(res.final_lot_size, dec!(3));
        assert_eq!(res.loss_per_lot_usd, dec!(21.00));
        assert_eq!(res.actual_risk_usd, dec!(63.00));
        assert_eq!(res.actual_risk_pct, dec!(0.00126));
        assert!(res.skip_reason.is_none());
    }

    #[test]
    fn futures_sizing_caps_by_dll_and_mll_room_and_skips_below_one() {
        let mes = load_futures("MES");
        // Default budget is $75, DLL room is $50, MLL room is $45 -> effective cap $45
        // $45 / $21.00 = 2.142... -> 2 contracts -> $42.00
        let capped = compute_futures_contracts(&FuturesSizingInput {
            effective_equity: dec!(50000.00),
            base_risk_pct: dec!(0.0015),
            max_risk_pct: dec!(0.0025),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: dec!(1),
            max_contracts_cap: 20,
            remaining_dll_room_usd: Some(dec!(50.00)),
            remaining_mll_room_usd: Some(dec!(45.00)),
            direction: Direction::Short,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5504.00),
            instrument: &mes,
            stops_level_ticks: 1,
        })
        .unwrap();
        assert_eq!(capped.final_lot_size, dec!(2));
        assert_eq!(capped.actual_risk_usd, dec!(42.00));
        assert_eq!(capped.target_risk_usd, dec!(45.00));

        // Room below 1 contract ($20.00 < $21.24) -> 0 contracts, 0 risk, skip_reason populated
        let skipped = compute_futures_contracts(&FuturesSizingInput {
            effective_equity: dec!(50000.00),
            base_risk_pct: dec!(0.0015),
            max_risk_pct: dec!(0.0025),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: dec!(1),
            max_contracts_cap: 20,
            remaining_dll_room_usd: Some(dec!(20.00)),
            remaining_mll_room_usd: Some(dec!(500.00)),
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            instrument: &mes,
            stops_level_ticks: 1,
        })
        .unwrap();
        assert_eq!(skipped.final_lot_size, Decimal::ZERO);
        assert_eq!(skipped.actual_risk_usd, Decimal::ZERO);
        assert_eq!(skipped.actual_risk_pct, Decimal::ZERO);
        assert!(skipped.skip_reason.is_some());

        // Negative room clamps to 0 and skips fail-closed
        let neg_room = compute_futures_contracts(&FuturesSizingInput {
            effective_equity: dec!(50000.00),
            base_risk_pct: dec!(0.0015),
            max_risk_pct: dec!(0.0025),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: dec!(1),
            max_contracts_cap: 20,
            remaining_dll_room_usd: Some(dec!(-5.00)),
            remaining_mll_room_usd: None,
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            instrument: &mes,
            stops_level_ticks: 1,
        })
        .unwrap();
        assert_eq!(neg_room.final_lot_size, Decimal::ZERO);
        assert_eq!(neg_room.actual_risk_usd, Decimal::ZERO);
        assert!(neg_room.skip_reason.is_some());
    }

    #[test]
    fn futures_sizing_applies_instrument_risk_factor_and_rejects_bad_sl() {
        let mnq = load_futures("MNQ");
        // Budget: $50,000 * 0.0015 * 0.75 = $56.25
        // SL: 20 pts = 80 ticks * $0.50 = $40.00 + $1.00 = $41.00/contract -> 1 contract
        let res = compute_futures_contracts(&FuturesSizingInput {
            effective_equity: dec!(50000.00),
            base_risk_pct: dec!(0.0015),
            max_risk_pct: dec!(0.0025),
            compliance_risk_multiplier: dec!(1),
            instrument_risk_factor: mnq.default_risk_factor,
            max_contracts_cap: 20,
            remaining_dll_room_usd: None,
            remaining_mll_room_usd: None,
            direction: Direction::Long,
            entry_price: dec!(20000.00),
            stop_loss: dec!(19980.00),
            instrument: &mnq,
            stops_level_ticks: 2,
        })
        .unwrap();
        assert_eq!(res.final_lot_size, dec!(1));
        assert_eq!(res.loss_per_lot_usd, dec!(41.00));
        assert_eq!(res.actual_risk_usd, dec!(41.00));

        // Too-close SL (< 2 ticks = 0.50)
        assert!(matches!(
            compute_futures_contracts(&FuturesSizingInput {
                effective_equity: dec!(50000.00),
                base_risk_pct: dec!(0.0015),
                max_risk_pct: dec!(0.0025),
                compliance_risk_multiplier: dec!(1),
                instrument_risk_factor: dec!(1),
                max_contracts_cap: 20,
                remaining_dll_room_usd: None,
                remaining_mll_room_usd: None,
                direction: Direction::Long,
                entry_price: dec!(20000.00),
                stop_loss: dec!(19999.75),
                instrument: &mnq,
                stops_level_ticks: 2,
            }),
            Err(RiskError::StopTooClose { .. })
        ));

        // Wrong-side SL
        assert!(matches!(
            compute_futures_contracts(&FuturesSizingInput {
                effective_equity: dec!(50000.00),
                base_risk_pct: dec!(0.0015),
                max_risk_pct: dec!(0.0025),
                compliance_risk_multiplier: dec!(1),
                instrument_risk_factor: dec!(1),
                max_contracts_cap: 20,
                remaining_dll_room_usd: None,
                remaining_mll_room_usd: None,
                direction: Direction::Short,
                entry_price: dec!(20000.00),
                stop_loss: dec!(19990.00),
                instrument: &mnq,
                stops_level_ticks: 1,
            }),
            Err(RiskError::InvalidStopLoss { .. })
        ));
    }

    #[test]
    fn resolves_scaling_tier_caps_for_lucid_flex_and_pro() {
        let flex = load_profile("lucid_flex_50k_funded");
        assert_eq!(
            resolve_scaling_cap_micros(dec!(-500.00), &flex.scaling_tiers),
            Some(20)
        );
        assert_eq!(
            resolve_scaling_cap_micros(dec!(0.00), &flex.scaling_tiers),
            Some(20)
        );
        assert_eq!(
            resolve_scaling_cap_micros(dec!(999.99), &flex.scaling_tiers),
            Some(20)
        );
        assert_eq!(
            resolve_scaling_cap_micros(dec!(1000.00), &flex.scaling_tiers),
            Some(30)
        );
        assert_eq!(
            resolve_scaling_cap_micros(dec!(1999.99), &flex.scaling_tiers),
            Some(30)
        );
        assert_eq!(
            resolve_scaling_cap_micros(dec!(2000.00), &flex.scaling_tiers),
            Some(40)
        );
        assert_eq!(
            resolve_scaling_cap_micros(dec!(9999.00), &flex.scaling_tiers),
            Some(40)
        );

        let pro = load_profile("lucid_pro_50k_funded");
        assert_eq!(
            resolve_scaling_cap_micros(dec!(0.00), &pro.scaling_tiers),
            None
        );

        // Unsorted slice still picks highest met tier.
        let unsorted = vec![
            ScalingTier {
                min_profit_usd: dec!(2000),
                max_mini_contracts: 4,
                max_micro_contracts: 40,
            },
            ScalingTier {
                min_profit_usd: dec!(0),
                max_mini_contracts: 2,
                max_micro_contracts: 20,
            },
            ScalingTier {
                min_profit_usd: dec!(1000),
                max_mini_contracts: 3,
                max_micro_contracts: 30,
            },
        ];
        assert_eq!(resolve_scaling_cap_micros(dec!(1500), &unsorted), Some(30));
    }

    #[test]
    fn correlation_matrix_tracks_groups_micros_and_opposing_directions() {
        let positions = vec![
            make_futures_pos(
                "MES",
                CorrelationGroup::UsEquityIndex,
                Direction::Long,
                dec!(0.0015),
                2,
            ),
            make_futures_pos(
                "MNQ",
                CorrelationGroup::UsEquityIndex,
                Direction::Long,
                dec!(0.0010),
                1,
            ),
            make_futures_pos(
                "MGC",
                CorrelationGroup::Metals,
                Direction::Short,
                dec!(0.0012),
                10,
            ),
        ];
        let matrix = CorrelationExposureMatrix::from_positions(&positions);
        let eq_grp = matrix.group(CorrelationGroup::UsEquityIndex);
        assert_eq!(eq_grp.long_risk_pct, dec!(0.0025));
        assert_eq!(eq_grp.short_risk_pct, Decimal::ZERO);
        assert_eq!(eq_grp.total_risk_pct, dec!(0.0025));
        assert_eq!(eq_grp.micro_equivalents, 3);
        assert_eq!(eq_grp.position_count, 2);

        assert!(matrix.has_opposing_direction(CorrelationGroup::UsEquityIndex, Direction::Short));
        assert!(!matrix.has_opposing_direction(CorrelationGroup::UsEquityIndex, Direction::Long));
        assert!(matrix.has_opposing_direction(CorrelationGroup::Metals, Direction::Long));
        assert!(!matrix.has_opposing_direction(CorrelationGroup::Energy, Direction::Long));
        assert_eq!(matrix.total_open_risk_pct, dec!(0.0037));
        assert_eq!(matrix.total_micro_equivalents, 13);
        assert_eq!(matrix.position_count, 3);

        // Non-mutating preview
        let next =
            matrix.with_candidate(CorrelationGroup::Metals, Direction::Short, dec!(0.0005), 1);
        assert_eq!(matrix.total_micro_equivalents, 13);
        assert_eq!(next.total_micro_equivalents, 14);
        assert_eq!(
            next.group(CorrelationGroup::Metals).short_risk_pct,
            dec!(0.0017)
        );

        // Legacy FX position with correlation_group = None maps XAU/XAG -> Metals
        let legacy_xau = OpenPosition {
            symbol: "XAUUSD".to_owned(),
            base_currency: Currency::XAU,
            quote_currency: Currency::USD,
            direction: Direction::Long,
            risk_pct: dec!(0.0020),
            correlation_group: None,
            micro_equivalent_count: 0,
        };
        let m2 = CorrelationExposureMatrix::from_positions(&[legacy_xau]);
        assert!(m2.has_opposing_direction(CorrelationGroup::Metals, Direction::Short));
    }

    #[test]
    fn anti_hedging_blocks_manual_intra_cross_and_stale_sibling_fail_closed() {
        // Intra-account manual short MNQ with risk_pct == 0 still blocks long MES!
        let manual_mnq = make_futures_pos(
            "MNQ",
            CorrelationGroup::UsEquityIndex,
            Direction::Short,
            Decimal::ZERO,
            1,
        );
        let v_intra = check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            std::slice::from_ref(&manual_mnq),
            &[],
        );
        assert!(!v_intra.is_empty());

        // Same direction intra-account is allowed
        let v_same = check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Short,
            &[manual_mnq],
            &[],
        );
        assert!(v_same.is_empty());

        // Healthy sibling with opposing direction blocks
        let mut opp_groups = BTreeMap::new();
        opp_groups.insert(CorrelationGroup::UsEquityIndex, vec![Direction::Short]);
        let sibling_opp = SiblingAccountExposure {
            account_id: "acct_2".to_owned(),
            healthy: true,
            open_groups: opp_groups,
            unknown_exposure_groups: vec![],
        };
        assert!(!check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            &[],
            &[sibling_opp],
        )
        .is_empty());

        // Healthy sibling with SAME direction is allowed
        let mut same_groups = BTreeMap::new();
        same_groups.insert(CorrelationGroup::UsEquityIndex, vec![Direction::Long]);
        let sibling_same = SiblingAccountExposure {
            account_id: "acct_2".to_owned(),
            healthy: true,
            open_groups: same_groups.clone(),
            unknown_exposure_groups: vec![],
        };
        assert!(check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            &[],
            &[sibling_same],
        )
        .is_empty());

        // Disconnected sibling with last-open exposure in group blocks (even same direction!)
        let sibling_stale_open = SiblingAccountExposure {
            account_id: "acct_2".to_owned(),
            healthy: false,
            open_groups: same_groups,
            unknown_exposure_groups: vec![],
        };
        assert!(!check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            &[],
            &[sibling_stale_open],
        )
        .is_empty());

        // Disconnected sibling with unknown exposure in group blocks
        let sibling_stale_unknown = SiblingAccountExposure {
            account_id: "acct_3".to_owned(),
            healthy: false,
            open_groups: BTreeMap::new(),
            unknown_exposure_groups: vec![CorrelationGroup::UsEquityIndex],
        };
        assert!(!check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            &[],
            &[sibling_stale_unknown],
        )
        .is_empty());

        // Disconnected sibling with exposure ONLY in Metals does NOT block UsEquityIndex
        let mut metals_only = BTreeMap::new();
        metals_only.insert(CorrelationGroup::Metals, vec![Direction::Short]);
        let sibling_other = SiblingAccountExposure {
            account_id: "acct_4".to_owned(),
            healthy: false,
            open_groups: metals_only,
            unknown_exposure_groups: vec![CorrelationGroup::Metals],
        };
        assert!(check_anti_hedging(
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            &[],
            &[sibling_other],
        )
        .is_empty());
    }

    #[test]
    fn guard_approves_clean_mes_entry_and_populates_fees_and_group() {
        let profile = load_profile("lucid_flex_50k_funded");
        let mes = load_futures("MES");
        let now = rth_utc();
        let comp = safe_lucid_compliance(&profile, dec!(50000), dec!(50000), now);
        let spec = make_live_spec("MES", dec!(5500.00), dec!(5500.25), now);

        let out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "ny_orb_trend",
            profile: &profile,
            compliance: &comp,
            instrument: &mes,
            live_spec: &spec,
            open_positions: &[],
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            take_profit: Some(dec!(5508.00)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.50),
            max_contracts_cap: 20,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();

        match out {
            FuturesRiskGuardOutcome::Approved {
                ticket,
                post_trade_exposure,
                active_scaling_cap_micros,
            } => {
                assert_eq!(ticket.contracts_u32(), Some(3));
                assert_eq!(ticket.loss_per_lot_usd, dec!(21.00));
                assert_eq!(ticket.actual_risk_usd, dec!(63.00));
                assert_eq!(ticket.estimated_rt_fees_usd, dec!(3.00));
                assert_eq!(
                    ticket.correlation_group,
                    Some(CorrelationGroup::UsEquityIndex)
                );
                assert_eq!(active_scaling_cap_micros, Some(20));
                assert_eq!(post_trade_exposure.total_micro_equivalents, 3);
                assert_eq!(post_trade_exposure.position_count, 1);
            }
            FuturesRiskGuardOutcome::Rejected { reasons, .. } => {
                panic!("expected approval, got rejected: {reasons:?}");
            }
        }
    }

    #[test]
    fn guard_rejects_scaling_overflow_with_mini_equivalents() {
        let profile = load_profile("lucid_flex_50k_funded"); // tier 0 cap = 20 micros
        let mut mini_es = load_futures("MES");
        mini_es.symbol = "ES".to_owned();
        mini_es.micro_equivalent_weight = 10;
        let now = rth_utc();
        let comp = safe_lucid_compliance(&profile, dec!(50000), dec!(50000), now);
        let spec = make_live_spec("ES", dec!(5500.00), dec!(5500.25), now);

        // 15 micros already open -> only 5 micros left -> cannot open 1 mini (10 micros)
        let open = vec![make_futures_pos(
            "MES",
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            dec!(0.0010),
            15,
        )];
        let out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "ny_orb_trend",
            profile: &profile,
            compliance: &comp,
            instrument: &mini_es,
            live_spec: &spec,
            open_positions: &open,
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            take_profit: None,
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.50),
            max_contracts_cap: 10,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();

        match out {
            FuturesRiskGuardOutcome::Rejected {
                reasons,
                ticket,
                active_scaling_cap_micros,
                ..
            } => {
                assert!(reasons.iter().any(|r| r.contains("scaling tier cap")));
                assert_eq!(ticket.final_lot_size, Decimal::ZERO);
                assert_eq!(ticket.actual_risk_usd, Decimal::ZERO);
                assert_eq!(ticket.estimated_rt_fees_usd, Decimal::ZERO);
                assert_eq!(active_scaling_cap_micros, Some(20));
            }
            FuturesRiskGuardOutcome::Approved { .. } => {
                panic!("expected scaling tier cap rejection");
            }
        }
    }

    #[test]
    fn guard_rejects_flat_window_stale_tick_spread_anti_hedge_and_group_cap() {
        let profile = load_profile("lucid_flex_50k_funded");
        let mes = load_futures("MES");
        // Monday 2026-06-15 20:35 UTC = 16:35 EDT (inside entry halt window)
        let halt_time = Utc.with_ymd_and_hms(2026, 6, 15, 20, 35, 0).unwrap();
        let comp_halt = safe_lucid_compliance(&profile, dec!(50000), dec!(50000), halt_time);
        let stale_wide_spec = make_live_spec(
            "MES",
            dec!(5500.00),
            dec!(5501.00), // 1.00 spread > 0.50 max
            halt_time - Duration::seconds(60),
        );
        let open_opp = vec![make_futures_pos(
            "MNQ",
            CorrelationGroup::UsEquityIndex,
            Direction::Short,
            dec!(0.0035),
            1,
        )];

        let out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "ny_orb_trend",
            profile: &profile,
            compliance: &comp_halt,
            instrument: &mes,
            live_spec: &stale_wide_spec,
            open_positions: &open_opp,
            sibling_accounts: &[],
            trades_today_for_symbol: 2, // hits max_trades_per_day = 2
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            take_profit: None,
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.50),
            max_contracts_cap: 20,
            stops_level_ticks: 1,
            now_utc: halt_time,
        })
        .unwrap();

        match out {
            FuturesRiskGuardOutcome::Rejected {
                reasons, ticket, ..
            } => {
                assert!(reasons
                    .iter()
                    .any(|r| r.contains("flat") || r.contains("halt") || r.contains("window")));
                assert!(reasons.iter().any(|r| r.contains("stale")));
                assert!(reasons.iter().any(|r| r.contains("spread")));
                assert!(reasons.iter().any(|r| r.contains("daily trade cap")));
                assert!(reasons.iter().any(|r| r.contains("anti-hedging")));
                assert_eq!(ticket.final_lot_size, Decimal::ZERO);
                assert_eq!(ticket.actual_risk_usd, Decimal::ZERO);
            }
            FuturesRiskGuardOutcome::Approved { .. } => {
                panic!("expected multi-gate fail-closed rejection");
            }
        }
    }

    #[test]
    fn guard_rejects_group_risk_cap_and_reports_none_cap_on_lucid_pro() {
        let profile = load_profile("lucid_pro_50k_funded"); // max_group_risk_pct = 0.0040, scaling_tiers = []
        let mes = load_futures("MES");
        let now = rth_utc();
        let comp = safe_lucid_compliance(&profile, dec!(50000), dec!(50000), now);
        let spec = make_live_spec("MES", dec!(5500.00), dec!(5500.25), now);

        // Existing long MNQ using 0.0030 risk -> adding 3 MES (0.0012744) = 0.0042744 > 0.0040 cap
        let open = vec![make_futures_pos(
            "MNQ",
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            dec!(0.0030),
            2,
        )];
        let out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_pro_1",
            strategy_id: "ny_orb_trend",
            profile: &profile,
            compliance: &comp,
            instrument: &mes,
            live_spec: &spec,
            open_positions: &open,
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(5500.00),
            stop_loss: dec!(5496.00),
            take_profit: None,
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.50),
            max_contracts_cap: 40,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();

        match out {
            FuturesRiskGuardOutcome::Rejected {
                reasons,
                active_scaling_cap_micros,
                ..
            } => {
                assert!(reasons.iter().any(|r| r.contains("group risk")));
                assert_eq!(active_scaling_cap_micros, None);
            }
            FuturesRiskGuardOutcome::Approved { .. } => {
                panic!("expected group risk cap rejection");
            }
        }
    }

    #[test]
    fn guard_rejects_max_open_positions_total_risk_and_compliance_latches() {
        let profile = load_profile("lucid_flex_50k_funded"); // max_open_positions = 2, max_total_open_risk_pct = 0.0060
        let mgc = load_futures("MGC");
        let now = rth_utc();
        let mut comp = safe_lucid_compliance(&profile, dec!(50000), dec!(50000), now);
        comp.soft_dll_tripped = true;
        comp.microscalp_halt_latched = true;
        comp.eval_passed = true;

        let spec = LiveSymbolSpec {
            symbol: "MGC".to_owned(),
            tick_size: dec!(0.10),
            tick_value: dec!(1.00),
            contract_size: dec!(10),
            volume_min: dec!(1),
            volume_max: dec!(40),
            volume_step: dec!(1),
            stops_level_points: 1,
            digits: 1,
            bid: dec!(2350.0),
            ask: dec!(2350.2),
            updated_at_utc: now,
        };
        let open = vec![
            make_futures_pos(
                "MES",
                CorrelationGroup::UsEquityIndex,
                Direction::Long,
                dec!(0.0010),
                1,
            ),
            make_futures_pos(
                "MNQ",
                CorrelationGroup::UsEquityIndex,
                Direction::Long,
                dec!(0.0010),
                1,
            ),
        ];

        let out = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "gold_ny_pullback",
            profile: &profile,
            compliance: &comp,
            instrument: &mgc,
            live_spec: &spec,
            open_positions: &open,
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(2350.0),
            stop_loss: dec!(2348.0),
            take_profit: Some(dec!(2354.0)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.5),
            max_contracts_cap: 20,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();

        match out {
            FuturesRiskGuardOutcome::Rejected {
                reasons, ticket, ..
            } => {
                assert!(reasons.iter().any(|r| r.contains("DLL")));
                assert!(reasons.iter().any(|r| r.contains("microscalp")));
                assert!(reasons.iter().any(|r| r.contains("eval")));
                assert!(reasons.iter().any(|r| r.contains("max open positions")));
                assert_eq!(ticket.final_lot_size, Decimal::ZERO);
                assert_eq!(ticket.actual_risk_usd, Decimal::ZERO);
            }
            FuturesRiskGuardOutcome::Approved { .. } => {
                panic!("expected rejection on latches and max open positions");
            }
        }
    }

    #[test]
    fn guard_sizes_down_to_remaining_dll_room_and_rejects_total_open_risk_cap() {
        let profile = load_profile("lucid_flex_50k_funded"); // max_total_open_risk_pct = 0.0060
        let mgc = load_futures("MGC"); // tick 0.10, tick_val $1.00, RT fee $1.54
        let now = rth_utc();
        let mut comp = safe_lucid_compliance(&profile, dec!(50000), dec!(50000), now);
        comp.daily_loss_room_usd = dec!(45.00);

        let spec = LiveSymbolSpec {
            symbol: "MGC".to_owned(),
            tick_size: dec!(0.10),
            tick_value: dec!(1.00),
            contract_size: dec!(10),
            volume_min: dec!(1),
            volume_max: dec!(40),
            volume_step: dec!(1),
            stops_level_points: 1,
            digits: 1,
            bid: dec!(2350.0),
            ask: dec!(2350.2),
            updated_at_utc: now,
        };

        // SL = 2.0 pts = 20 ticks * $1.00 + $1.54 = $21.54/contract
        // DLL room $45.00 / $21.54 = 2.089... -> 2 contracts ($43.08)
        let approved = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "gold_ny_pullback",
            profile: &profile,
            compliance: &comp,
            instrument: &mgc,
            live_spec: &spec,
            open_positions: &[],
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(2350.0),
            stop_loss: dec!(2348.0),
            take_profit: Some(dec!(2354.0)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.5),
            max_contracts_cap: 20,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();

        match approved {
            FuturesRiskGuardOutcome::Approved { ticket, .. } => {
                assert_eq!(ticket.contracts_u32(), Some(2));
                assert_eq!(ticket.actual_risk_usd, dec!(43.20));
                assert_eq!(ticket.estimated_rt_fees_usd, dec!(3.20));
                assert_eq!(ticket.correlation_group, Some(CorrelationGroup::Metals));
            }
            FuturesRiskGuardOutcome::Rejected { reasons, .. } => {
                panic!("expected DLL-room-sized approval, got: {reasons:?}");
            }
        }

        // Open MES in UsEquityIndex with 0.0055 risk ($275). With only $45 DLL room remaining,
        // C-RK-1 subtracts open SL risk first so remaining DLL room is $0 -> rejected safely.
        let open_heavy = vec![make_futures_pos(
            "MES",
            CorrelationGroup::UsEquityIndex,
            Direction::Long,
            dec!(0.0055),
            1,
        )];
        let rejected_dll = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "gold_ny_pullback",
            profile: &profile,
            compliance: &comp,
            instrument: &mgc,
            live_spec: &spec,
            open_positions: &open_heavy,
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(2350.0),
            stop_loss: dec!(2348.0),
            take_profit: Some(dec!(2354.0)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.5),
            max_contracts_cap: 20,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();
        assert!(matches!(
            rejected_dll,
            FuturesRiskGuardOutcome::Rejected { .. }
        ));

        // With ample DLL/MLL room, open 0.0055 + 2 MGC (0.000864) = 0.006364 > 0.0060 total cap.
        let mut comp_full_room = comp.clone();
        comp_full_room.daily_loss_room_usd = dec!(1200.00);
        comp_full_room.overall_dd_room_usd = dec!(2000.00);
        let rejected = RiskGuard::evaluate_futures_entry(&FuturesRiskGuardContext {
            account_id: "lucid_flex_1",
            strategy_id: "gold_ny_pullback",
            profile: &profile,
            compliance: &comp_full_room,
            instrument: &mgc,
            live_spec: &spec,
            open_positions: &open_heavy,
            sibling_accounts: &[],
            trades_today_for_symbol: 0,
            closed_balance: dec!(50000.00),
            effective_equity: dec!(50000.00),
            direction: Direction::Long,
            entry_price: dec!(2350.0),
            stop_loss: dec!(2348.0),
            take_profit: Some(dec!(2354.0)),
            max_tick_age_seconds: 15,
            max_allowed_spread_price: dec!(0.5),
            max_contracts_cap: 20,
            stops_level_ticks: 1,
            now_utc: now,
        })
        .unwrap();

        match rejected {
            FuturesRiskGuardOutcome::Rejected { reasons, .. } => {
                assert!(reasons.iter().any(|r| r.contains("total open risk")));
            }
            FuturesRiskGuardOutcome::Approved { .. } => {
                panic!("expected total open risk cap rejection");
            }
        }
    }

    proptest! {
        #[test]
        fn prop_futures_sizing_is_exact_integer_and_never_exceeds_budget_or_rooms(
            equity_dollars in 10_000i64..200_000i64,
            sl_ticks in 1i64..200i64,
            dll_room in 0i64..5_000i64,
            mll_room in 0i64..5_000i64,
            cap in 1u32..40u32,
            is_short in proptest::bool::ANY,
        ) {
            let mes = load_futures("MES");
            let equity = Decimal::from(equity_dollars);
            let sl_dist = Decimal::from(sl_ticks) * mes.tick_size;
            let entry = dec!(5500.00);
            let (direction, stop_loss) = if is_short {
                (Direction::Short, entry + sl_dist)
            } else {
                (Direction::Long, entry - sl_dist)
            };

            let res = compute_futures_contracts(&FuturesSizingInput {
                effective_equity: equity,
                base_risk_pct: dec!(0.0025),
                max_risk_pct: dec!(0.0040),
                compliance_risk_multiplier: dec!(1),
                instrument_risk_factor: dec!(1),
                max_contracts_cap: cap,
                remaining_dll_room_usd: Some(Decimal::from(dll_room)),
                remaining_mll_room_usd: Some(Decimal::from(mll_room)),
                direction,
                entry_price: entry,
                stop_loss,
                instrument: &mes,
                stops_level_ticks: 1,
            }).unwrap();

            prop_assert!(res.final_lot_size.fract().is_zero());
            prop_assert!(res.final_lot_size <= Decimal::from(cap));
            prop_assert!(res.final_lot_size <= mes.volume_max);
            let exact_budget = (equity * res.effective_risk_pct)
                .min(Decimal::from(dll_room))
                .min(Decimal::from(mll_room));
            prop_assert!(res.final_lot_size * res.loss_per_lot_usd <= exact_budget);
            if res.final_lot_size == Decimal::ZERO {
                prop_assert_eq!(res.actual_risk_usd, Decimal::ZERO);
                prop_assert!(res.skip_reason.is_some());
            } else {
                prop_assert!(res.final_lot_size >= mes.volume_min);
                prop_assert!(res.skip_reason.is_none());
            }
        }

        #[test]
        fn prop_correlation_matrix_totals_match_group_sums(
            items in prop::collection::vec(
                (1i64..40i64, 0usize..7usize, proptest::bool::ANY, 1u32..10u32),
                0..10
            ),
        ) {
            let mut positions = Vec::new();
            for (risk, group_idx, is_long, micro) in items {
                let g = CorrelationGroup::ALL[group_idx % CorrelationGroup::ALL.len()];
                let d = if is_long { Direction::Long } else { Direction::Short };
                positions.push(make_futures_pos("SYM", g, d, Decimal::new(risk, 4), micro));
            }
            let matrix = CorrelationExposureMatrix::from_positions(&positions);
            let sum_risk: Decimal = matrix.by_group.values().map(|e| e.total_risk_pct).sum();
            let sum_micros: u32 = matrix.by_group.values().map(|e| e.micro_equivalents).sum();
            let sum_count: usize = matrix.by_group.values().map(|e| e.position_count).sum();
            prop_assert_eq!(matrix.total_open_risk_pct, sum_risk);
            prop_assert_eq!(matrix.total_micro_equivalents, sum_micros);
            prop_assert_eq!(matrix.position_count, sum_count);
            for e in matrix.by_group.values() {
                prop_assert_eq!(e.total_risk_pct, e.long_risk_pct + e.short_risk_pct);
            }
        }
    }
}
