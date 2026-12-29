//! TDD tests and property invariants for Lucid Trading futures compliance rules.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use pg_compliance::{
    evaluate_compliance, evaluate_consistency, AccountComplianceState, ComplianceDecision,
    ComplianceStatus, ConsistencySnapshot, NewsCalendarStatus, NewsGate, PayoutSnapshot,
};
use pg_core::{Currency, PropFirmProfile};
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn load_profile(filename: &str) -> PropFirmProfile {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../config/prop_firms")
        .join(filename);
    PropFirmProfile::from_toml_file(&path).unwrap()
}

fn fresh_empty_calendar(now: DateTime<Utc>) -> NewsCalendarStatus {
    NewsCalendarStatus::Fresh {
        events: vec![],
        updated_at_utc: now,
    }
}

#[test]
fn payout_snapshot_alias_matches_consistency_snapshot() {
    let profile = load_profile("fundingpips_zero_25k.toml");
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap();
    let state = AccountComplianceState::new("fp1", &profile, now).unwrap();
    let snap: PayoutSnapshot = evaluate_consistency(&profile, &state, dec!(25000)).unwrap();
    let snap2: ConsistencySnapshot = snap.clone();
    assert_eq!(snap, snap2);
}

#[test]
fn eod_trailing_mll_ignores_intraday_peaks_and_updates_strictly_at_eod_close() {
    let profile = load_profile("lucid_pro_50k_funded.toml");
    // Monday 2026-06-15 (EDT = UTC-4): 10:00 EDT = 14:00 UTC, 17:00 EDT = 21:00 UTC, 18:00 EDT = 22:00 UTC
    let open = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let midday = Utc.with_ymd_and_hms(2026, 6, 15, 16, 0, 0).unwrap();
    let eod_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    let reopen = Utc.with_ymd_and_hms(2026, 6, 15, 22, 0, 0).unwrap();

    let mut state = AccountComplianceState::new("lp1", &profile, open).unwrap();
    assert_eq!(state.eod_balance_hwm, dec!(50000.00));
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(48000.00));

    // Intraday floating peak AND intraday realized peak must NOT move eod_balance_hwm or floor.
    state
        .sync_equity(&profile, dec!(52500.00), dec!(53200.00), midday)
        .unwrap();
    assert_eq!(state.eod_balance_hwm, dec!(50000.00));
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(48000.00));
    assert!(state.high_water_mark >= dec!(53200.00));

    // Closed back at $51,500 at 17:00 ET EOD close -> floor moves strictly to $49,500.
    state
        .sync_eod_close(&profile, dec!(51500.00), eod_date)
        .unwrap();
    assert_eq!(state.eod_balance_hwm, dec!(51500.00));
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(49500.00));

    // Reopen at 18:00 ET rolls date cleanly and keeps eod_balance_hwm anchored.
    let rolled = state
        .sync_equity(&profile, dec!(51500.00), dec!(51500.00), reopen)
        .unwrap();
    assert!(rolled);
    assert_eq!(state.sod_equity, dec!(51500.00));
    assert_eq!(state.eod_balance_hwm, dec!(51500.00));
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(49500.00));
}

#[test]
fn lucid_pro_funded_mll_stays_anchored_across_payout_withdrawals() {
    let profile = load_profile("lucid_pro_50k_funded.toml");
    let day1 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let day4 = Utc.with_ymd_and_hms(2026, 6, 18, 14, 0, 0).unwrap();
    let mut state = AccountComplianceState::new("lp1", &profile, day1).unwrap();

    state
        .sync_eod_close(
            &profile,
            dec!(54500.00),
            NaiveDate::from_ymd_opt(2026, 6, 17).unwrap(),
        )
        .unwrap();
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(52500.00));
    assert_eq!(state.mll_locked_at_usd, None);

    // Withdraw $2,000 -> balance drops to $52,500, floor MUST remain anchored at $52,500 (no drop!).
    state
        .record_payout_request(&profile, dec!(2000.00), day4)
        .unwrap();
    assert_eq!(state.payout_count, 1);
    assert_eq!(state.mll_locked_at_usd, None);
    assert_eq!(state.eod_balance_hwm, dec!(54500.00));
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(52500.00));

    // Even after syncing lowered balance post-withdrawal, floor does not move down.
    state
        .sync_eod_close(
            &profile,
            dec!(52500.00),
            NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        )
        .unwrap();
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(52500.00));
}

#[test]
fn lucid_flex_funded_locks_mll_at_50100_on_first_payout_and_resets_cycle() {
    let profile = load_profile("lucid_flex_50k_funded.toml");
    let day1 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let day6 = Utc.with_ymd_and_hms(2026, 6, 22, 14, 0, 0).unwrap();
    let mut state = AccountComplianceState::new("lf1", &profile, day1).unwrap();

    // EOD balance reaches $51,000 -> unlocked floor is $49,000.
    state
        .sync_eod_close(
            &profile,
            dec!(51000.00),
            NaiveDate::from_ymd_opt(2026, 6, 19).unwrap(),
        )
        .unwrap();
    assert_eq!(state.mll_locked_at_usd, None);
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(49000.00));

    // Simulate positive cycle profit and request first payout -> locks permanently at $50,100.
    state
        .record_closed_trade(&profile, 120, dec!(1000.00), day1)
        .unwrap();
    assert_eq!(state.cycle_profit_usd, dec!(1000.00));

    state
        .record_payout_request(&profile, dec!(500.00), day6)
        .unwrap();
    assert_eq!(state.mll_locked_at_usd, Some(dec!(50100.00)));
    assert!(state.trailing_locked);
    assert_eq!(state.payout_count, 1);
    assert_eq!(state.cycle_profit_usd, dec!(0.00));
    assert_eq!(
        state.cycle_start_date,
        NaiveDate::from_ymd_opt(2026, 6, 22).unwrap()
    );
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(50100.00));

    // Even if EOD balance climbs to $60,000 later, floor remains locked at $50,100.
    state
        .sync_eod_close(
            &profile,
            dec!(60000.00),
            NaiveDate::from_ymd_opt(2026, 6, 25).unwrap(),
        )
        .unwrap();
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(50100.00));
}

#[test]
fn lucid_flex_funded_caps_floor_at_50100_before_first_payout() {
    let profile = load_profile("lucid_flex_50k_funded.toml");
    let day1 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let mut state = AccountComplianceState::new("lf1", &profile, day1).unwrap();

    // EOD hits $54,000 before first payout -> capped at $50,100 (monotonic upon payout lock).
    state
        .sync_eod_close(
            &profile,
            dec!(54000.00),
            NaiveDate::from_ymd_opt(2026, 6, 19).unwrap(),
        )
        .unwrap();
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(50100.00));
    state
        .record_payout_request(&profile, dec!(2000.00), day1)
        .unwrap();
    assert_eq!(state.trailing_floor(&profile).unwrap(), dec!(50100.00));
}

#[test]
fn soft_dll_flattens_and_trips_without_breaching_even_on_slippage_past_1200() {
    let profile = load_profile("lucid_flex_50k_funded.toml");
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap(); // 10:00 EDT
    let reopen = Utc.with_ymd_and_hms(2026, 6, 15, 22, 0, 0).unwrap(); // 18:00 EDT
    let cal = fresh_empty_calendar(now);

    let mut state = AccountComplianceState::new("lf1", &profile, now).unwrap();

    // Floating loss of -$1,200 (closed balance still $50,000, equity $48,800) -> Soft DLL trips, NOT Breached.
    let d1 = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000.00),
        dec!(48800.00),
        now,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d1.status, ComplianceStatus::EmergencyFlatten);
    assert!(d1.should_emergency_flatten);
    assert!(!d1.can_open_new_entry);
    assert!(d1.soft_dll_tripped);
    assert!(state.soft_dll_tripped);
    assert_eq!(d1.active_daily_loss_limit_usd, dec!(1200.00));

    // Slippage fills past -$1,200 to -$1,500 ($48,500 > $48,000 MLL floor) -> STILL NOT Breached!
    let d2 = evaluate_compliance(
        &profile,
        &mut state,
        dec!(48500.00),
        dec!(48500.00),
        now,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d2.status, ComplianceStatus::EmergencyFlatten);
    assert_ne!(d2.status, ComplianceStatus::Breached);
    assert!(d2.soft_dll_tripped);

    // Even if equity bounces to $49,900 same session, soft_dll_tripped stays latched (EntryHalted).
    let d3 = evaluate_compliance(
        &profile,
        &mut state,
        dec!(49900.00),
        dec!(49900.00),
        now,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d3.status, ComplianceStatus::EntryHalted);
    assert!(!d3.can_open_new_entry);
    assert!(d3.soft_dll_tripped);

    // At 18:00 ET reopen, soft_dll_tripped clears.
    let d4 = evaluate_compliance(
        &profile,
        &mut state,
        dec!(49900.00),
        dec!(49900.00),
        reopen,
        None,
        &cal,
    )
    .unwrap();
    assert!(!d4.soft_dll_tripped);
    assert!(!state.soft_dll_tripped);
    assert_eq!(d4.status, ComplianceStatus::Safe);
    assert!(d4.can_open_new_entry);

    // Dropping to MLL floor ($48,000) DOES breach.
    let d5 = evaluate_compliance(
        &profile,
        &mut state,
        dec!(47900.00),
        dec!(47900.00),
        reopen,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d5.status, ComplianceStatus::Breached);
    assert!(d5.should_emergency_flatten);
}

#[test]
fn lucid_scale_dll_scales_above_52100_peak_eod() {
    let profile = load_profile("lucid_pro_50k_funded.toml");
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let mut state = AccountComplianceState::new("lp1", &profile, now).unwrap();

    assert_eq!(
        state.active_daily_loss_limit_usd(&profile).unwrap(),
        dec!(1200.00)
    );

    state
        .sync_eod_close(
            &profile,
            dec!(52100.00),
            NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
        )
        .unwrap();
    assert_eq!(
        state.active_daily_loss_limit_usd(&profile).unwrap(),
        dec!(1200.00)
    );

    state
        .sync_eod_close(
            &profile,
            dec!(54100.00),
            NaiveDate::from_ymd_opt(2026, 6, 16).unwrap(),
        )
        .unwrap();
    assert_eq!(
        state.active_daily_loss_limit_usd(&profile).unwrap(),
        dec!(1200.00)
    );

    state
        .sync_eod_close(
            &profile,
            dec!(55100.00),
            NaiveDate::from_ymd_opt(2026, 6, 17).unwrap(),
        )
        .unwrap();
    // (55100 - 52100) * 0.60 = 1800
    assert_eq!(
        state.active_daily_loss_limit_usd(&profile).unwrap(),
        dec!(1800.00)
    );

    state
        .sync_eod_close(
            &profile,
            dec!(60000.00),
            NaiveDate::from_ymd_opt(2026, 6, 18).unwrap(),
        )
        .unwrap();
    // (60000 - 52100) * 0.60 = 4740
    assert_eq!(
        state.active_daily_loss_limit_usd(&profile).unwrap(),
        dec!(4740.00)
    );
}

#[test]
fn optional_news_gate_never_blocks_lucid_and_still_blocks_fundingpips() {
    let fp = load_profile("fundingpips_zero_25k.toml");
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();

    for cal in [
        NewsCalendarStatus::Unavailable,
        NewsCalendarStatus::Stale {
            last_updated_utc: None,
        },
    ] {
        // FundingPips MUST still block fail-closed.
        let mut fp_state = AccountComplianceState::new("fp1", &fp, now).unwrap();
        let fp_dec = evaluate_compliance(
            &fp,
            &mut fp_state,
            dec!(25000),
            dec!(25000),
            now,
            Some((Currency::EUR, Currency::USD)),
            &cal,
        )
        .unwrap();
        assert_eq!(fp_dec.news_gate, NewsGate::BlockedUnknownCalendar);
        assert!(!fp_dec.can_open_new_entry);

        // All four Lucid profiles MUST NOT be blocked by stale/unavailable news calendars.
        for file in [
            "lucid_flex_50k_eval.toml",
            "lucid_flex_50k_funded.toml",
            "lucid_pro_50k_eval.toml",
            "lucid_pro_50k_funded.toml",
        ] {
            let lucid = load_profile(file);
            let mut l_state = AccountComplianceState::new("l1", &lucid, now).unwrap();
            let l_dec = evaluate_compliance(
                &lucid,
                &mut l_state,
                dec!(50000),
                dec!(50000),
                now,
                None,
                &cal,
            )
            .unwrap();
            assert_eq!(l_dec.news_gate, NewsGate::Clear, "failed for {file}");
            assert!(l_dec.can_open_new_entry, "failed for {file}");
        }
    }
}

#[test]
fn flat_window_gate_enforces_halt_force_flat_and_reopen_in_america_new_york() {
    let profile = load_profile("lucid_flex_50k_funded.toml");
    // Friday 2026-06-19 (EDT = UTC-4).
    let open = Utc.with_ymd_and_hms(2026, 6, 19, 20, 29, 0).unwrap(); // 16:29 EDT
    let halt = Utc.with_ymd_and_hms(2026, 6, 19, 20, 30, 0).unwrap(); // 16:30 EDT
    let force = Utc.with_ymd_and_hms(2026, 6, 19, 20, 40, 0).unwrap(); // 16:40 EDT
    let cutoff = Utc.with_ymd_and_hms(2026, 6, 19, 20, 45, 0).unwrap(); // 16:45 EDT
    let weekend = Utc.with_ymd_and_hms(2026, 6, 19, 21, 5, 0).unwrap(); // 17:05 EDT
    let sun_reopen = Utc.with_ymd_and_hms(2026, 6, 21, 22, 0, 0).unwrap(); // Sun 18:00 EDT
    let cal = fresh_empty_calendar(open);

    let mut state = AccountComplianceState::new("lf1", &profile, open).unwrap();

    let d_open = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000),
        dec!(50000),
        open,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_open.status, ComplianceStatus::Safe);
    assert!(d_open.can_open_new_entry);
    assert!(!d_open.in_entry_halt_window);
    assert!(!d_open.in_force_flat_window);
    assert_eq!(d_open.seconds_until_flat_cutoff, Some(16 * 60));

    let d_halt = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000),
        dec!(50000),
        halt,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_halt.status, ComplianceStatus::EntryHalted);
    assert!(!d_halt.can_open_new_entry);
    assert!(!d_halt.should_emergency_flatten);
    assert!(d_halt.in_entry_halt_window);
    assert!(!d_halt.in_force_flat_window);

    let d_force = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000),
        dec!(50000),
        force,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_force.status, ComplianceStatus::EmergencyFlatten);
    assert!(d_force.should_emergency_flatten);
    assert!(d_force.in_force_flat_window);

    let d_cutoff = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000),
        dec!(50000),
        cutoff,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_cutoff.status, ComplianceStatus::EmergencyFlatten);
    assert_eq!(d_cutoff.seconds_until_flat_cutoff, Some(0));

    let d_wknd = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000),
        dec!(50000),
        weekend,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_wknd.status, ComplianceStatus::EntryHalted);
    assert!(!d_wknd.can_open_new_entry);
    assert!(!d_wknd.should_emergency_flatten);

    let d_reopen = evaluate_compliance(
        &profile,
        &mut state,
        dec!(50000),
        dec!(50000),
        sun_reopen,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_reopen.status, ComplianceStatus::Safe);
    assert!(d_reopen.can_open_new_entry);
}

#[test]
fn microscalp_guard_sticky_latch_at_40_pct_and_manual_clear() {
    let profile = load_profile("lucid_flex_50k_funded.toml");
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let cal = fresh_empty_calendar(now);

    let mut state = AccountComplianceState::new("lf1", &profile, now).unwrap();

    // $100 trade held 60s -> 0% microscalp share.
    state
        .record_closed_trade(&profile, 60, dec!(100.00), now)
        .unwrap();
    assert_eq!(state.microscalp_profit_share_pct(), dec!(0));
    assert!(!state.microscalp_halt_latched);

    // Losing trade held 2s does NOT count toward microscalp share.
    state
        .record_closed_trade(&profile, 2, dec!(-50.00), now)
        .unwrap();
    assert_eq!(state.microscalp_profit_usd, dec!(0));
    assert_eq!(state.total_positive_trade_profit_usd, dec!(100.00));

    // $50 win held 5s -> 50/150 = 33.3% (above 25% warn, below 40% halt).
    state
        .record_closed_trade(&profile, 5, dec!(50.00), now)
        .unwrap();
    assert!(!state.microscalp_halt_latched);

    // $50 win held 3s -> 100/200 = 50% >= 40% -> LATCHES!
    state
        .record_closed_trade(&profile, 3, dec!(50.00), now)
        .unwrap();
    assert_eq!(state.microscalp_profit_share_pct(), dec!(0.5));
    assert!(state.microscalp_halt_latched);

    // Huge normal win dilutes share to 100/1200 = 8.3%, but latch MUST stay sticky!
    state
        .record_closed_trade(&profile, 300, dec!(1000.00), now)
        .unwrap();
    assert!(state.microscalp_profit_share_pct() < dec!(0.10));
    assert!(state.microscalp_halt_latched);

    let d_halted = evaluate_compliance(
        &profile,
        &mut state,
        dec!(51150),
        dec!(51150),
        now,
        None,
        &cal,
    )
    .unwrap();
    assert_eq!(d_halted.status, ComplianceStatus::EntryHalted);
    assert!(!d_halted.can_open_new_entry);
    assert!(d_halted.microscalp_halt_latched);

    // Explicit human reset clears the latch.
    state.clear_microscalp_latch();
    let d_cleared = evaluate_compliance(
        &profile,
        &mut state,
        dec!(51150),
        dec!(51150),
        now,
        None,
        &cal,
    )
    .unwrap();
    assert!(!d_cleared.microscalp_halt_latched);
    assert_eq!(d_cleared.status, ComplianceStatus::Safe);
    assert!(d_cleared.can_open_new_entry);
}

#[test]
fn consistency_handles_none_eval_target_and_pro_cycle_rules() {
    // 1. LucidFlex Funded: ConsistencyRule::None + 5 winning days >= $150 + 50% share capped $2,000.
    let flex_funded = load_profile("lucid_flex_50k_funded.toml");
    let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
    let mut ff_state = AccountComplianceState::new("lf1", &flex_funded, t0).unwrap();
    let zero_snap = evaluate_consistency(&flex_funded, &ff_state, dec!(50000)).unwrap();
    assert!(!zero_snap.consistency_enabled);
    assert_eq!(zero_snap.best_day_share_pct, dec!(0));
    assert!(!zero_snap.daily_profit_locked);
    assert!(!zero_snap.is_payout_eligible);

    for day in 15..=19 {
        ff_state
            .set_day_pnl(
                NaiveDate::from_ymd_opt(2026, 6, day).unwrap(),
                dec!(1000.00),
            )
            .unwrap();
    }
    let ff_snap = evaluate_consistency(&flex_funded, &ff_state, dec!(55000)).unwrap();
    assert_eq!(ff_snap.qualifying_days, 5);
    assert_eq!(ff_snap.min_day_profit_usd, dec!(150.00));
    // 50% of $5,000 = $2,500, capped at $2,000.
    assert_eq!(ff_snap.withdrawable_payout_usd, dec!(2000.00));
    assert!(ff_snap.is_payout_eligible);

    // 2. LucidFlex Eval: 40% consistency on $3,000 -> $1,200 daily cap.
    let flex_eval = load_profile("lucid_flex_50k_eval.toml");
    let mut fe_state = AccountComplianceState::new("lfe1", &flex_eval, t0).unwrap();
    fe_state
        .sync_equity(&flex_eval, dec!(51200), dec!(51200), t0)
        .unwrap();
    let fe_snap = evaluate_consistency(&flex_eval, &fe_state, dec!(51200)).unwrap();
    assert!(fe_snap.consistency_enabled);
    assert_eq!(fe_snap.daily_profit_cap_usd, dec!(1200.00));
    assert!(fe_snap.daily_profit_locked);

    // Eval target hit sets eval_passed = true and halts entries.
    fe_state
        .sync_equity(&flex_eval, dec!(53000), dec!(53000), t0)
        .unwrap();
    assert!(fe_state.eval_passed);
    let cal = fresh_empty_calendar(t0);
    let d_passed = evaluate_compliance(
        &flex_eval,
        &mut fe_state,
        dec!(53000),
        dec!(53000),
        t0,
        None,
        &cal,
    )
    .unwrap();
    assert!(d_passed.eval_passed);
    assert!(!d_passed.can_open_new_entry);

    // 3. LucidPro Funded: 40% cycle consistency ($840 cap on $2,100), 3-day $500 cycle, buffer $2,100.
    let pro_funded = load_profile("lucid_pro_50k_funded.toml");
    let mut pf_state = AccountComplianceState::new("lp1", &pro_funded, t0).unwrap();
    for day in 15..=17 {
        pf_state
            .set_day_pnl(NaiveDate::from_ymd_opt(2026, 6, day).unwrap(), dec!(900.00))
            .unwrap();
    }
    let pf_snap = evaluate_consistency(&pro_funded, &pf_state, dec!(52700)).unwrap();
    assert!(pf_snap.consistency_enabled);
    assert!(pf_snap.payout_buffer_met);
    assert_eq!(pf_snap.cycle_days_elapsed, 3);
    assert_eq!(pf_snap.withdrawable_payout_usd, dec!(600.00));
    assert!(pf_snap.best_day_share_pct <= dec!(0.40));
    assert!(pf_snap.lifetime_best_day_share_pct <= dec!(0.40));
    assert!(pf_snap.is_payout_eligible);

    // Second payout cap is $2,500 on LucidPro Funded.
    pf_state
        .record_payout_request(
            &pro_funded,
            dec!(600.00),
            Utc.with_ymd_and_hms(2026, 6, 18, 14, 0, 0).unwrap(),
        )
        .unwrap();
    for day in 18..=20 {
        pf_state
            .set_day_pnl(
                NaiveDate::from_ymd_opt(2026, 6, day).unwrap(),
                dec!(1200.00),
            )
            .unwrap();
    }
    let pf_snap2 = evaluate_consistency(&pro_funded, &pf_state, dec!(55700)).unwrap();
    assert_eq!(pf_snap2.withdrawable_payout_usd, dec!(2500.00));
}

#[test]
fn inactivity_tracking_resets_on_one_dollar_abs_net_pnl() {
    let profile = load_profile("lucid_flex_50k_funded.toml");
    let fp = load_profile("fundingpips_zero_25k.toml");
    let d0 = Utc.with_ymd_and_hms(2026, 6, 1, 14, 0, 0).unwrap();
    let d10 = Utc.with_ymd_and_hms(2026, 6, 11, 14, 0, 0).unwrap();

    let mut state = AccountComplianceState::new("lf1", &profile, d0).unwrap();
    assert_eq!(
        state.days_until_inactivity_deletion(
            &profile,
            NaiveDate::from_ymd_opt(2026, 6, 11).unwrap()
        ),
        Some(20)
    );

    // $0.99 does NOT reset inactivity clock.
    state
        .record_closed_trade(&profile, 30, dec!(0.99), d10)
        .unwrap();
    assert_eq!(state.last_nonzero_trade_date, None);

    // -$1.00 DOES reset inactivity clock.
    state
        .record_closed_trade(&profile, 30, dec!(-1.00), d10)
        .unwrap();
    assert_eq!(
        state.last_nonzero_trade_date,
        Some(NaiveDate::from_ymd_opt(2026, 6, 11).unwrap())
    );
    assert_eq!(
        state.days_until_inactivity_deletion(
            &profile,
            NaiveDate::from_ymd_opt(2026, 6, 11).unwrap()
        ),
        Some(30)
    );

    // FundingPips returns None.
    let fp_state = AccountComplianceState::new("fp1", &fp, d0).unwrap();
    assert_eq!(
        fp_state.days_until_inactivity_deletion(&fp, NaiveDate::from_ymd_opt(2026, 6, 11).unwrap()),
        None
    );
}

#[test]
fn legacy_json_deserializes_with_defaults() {
    let legacy_state = r#"{
        "account_id": "legacy_fp",
        "sod_equity": "25000.00",
        "high_water_mark": "25500.00",
        "trailing_locked": false,
        "daily_profit_locked": false,
        "last_trade_date": "2026-06-15",
        "daily_pnl_by_date": { "2026-06-15": "0.00" }
    }"#;
    let parsed: AccountComplianceState = serde_json::from_str(legacy_state).unwrap();
    assert_eq!(parsed.account_id, "legacy_fp");
    assert!(!parsed.soft_dll_tripped);
    assert!(!parsed.eval_passed);
    assert_eq!(parsed.payout_count, 0);
    assert_eq!(parsed.mll_locked_at_usd, None);
    assert!(!parsed.microscalp_halt_latched);

    let legacy_decision = r#"{
        "status": "safe",
        "can_open_new_entry": true,
        "should_emergency_flatten": false,
        "risk_multiplier": "1",
        "daily_loss_used_usd": "0.00",
        "daily_loss_used_pct": "0",
        "daily_loss_room_usd": "750.00",
        "trailing_floor_usd": "23750.00",
        "trailing_locked": false,
        "overall_dd_room_usd": "1250.00",
        "overall_dd_used_usd": "0.00",
        "overall_dd_used_pct": "0",
        "consistency": {
            "total_profit_usd": "0.00",
            "best_day_profit_usd": "0.00",
            "best_day_share_pct": "0",
            "effective_target_profit_usd": "1500.00",
            "daily_profit_cap_usd": "225.00",
            "today_profit_usd": "0.00",
            "remaining_daily_profit_room_usd": "225.00",
            "daily_profit_locked": false,
            "qualifying_days": 0,
            "required_qualifying_days": 7,
            "min_day_profit_usd": "62.50",
            "additional_profit_for_consistency_usd": "0.00",
            "is_payout_eligible": false
        },
        "news_gate": { "gate": "clear" },
        "block_reasons": []
    }"#;
    let d: ComplianceDecision = serde_json::from_str(legacy_decision).unwrap();
    assert!(d.can_open_new_entry);
    assert!(!d.soft_dll_tripped);
    assert!(!d.consistency.eval_passed);
}

proptest! {
    #[test]
    fn prop_eod_trailing_floor_is_monotonic_for_flex_and_pro(
        balances_cents in prop::collection::vec(4_800_000_i64..6_000_000_i64, 1..30),
        payout_step in 1usize..30,
    ) {
        for file in ["lucid_flex_50k_funded.toml", "lucid_pro_50k_funded.toml"] {
            let profile = load_profile(file);
            let t0 = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
            let mut state = AccountComplianceState::new("p1", &profile, t0).unwrap();
            let mut prev_floor = state.trailing_floor(&profile).unwrap();

            for (idx, cents) in balances_cents.iter().enumerate() {
                let bal = Decimal::new(*cents, 2);
                let day = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
                    + chrono::Duration::days(idx as i64);
                state.sync_eod_close(&profile, bal, day).unwrap();
                if idx + 1 == payout_step {
                    state.record_payout_request(&profile, dec!(500.00), t0 + chrono::Duration::days(idx as i64)).unwrap();
                }
                let next_floor = state.trailing_floor(&profile).unwrap();
                prop_assert!(next_floor >= prev_floor, "floor regressed for {file}: {next_floor} < {prev_floor}");
                prev_floor = next_floor;
            }
        }
    }

    #[test]
    fn prop_soft_dll_never_breaches_above_mll_floor(
        loss_cents in 0i64..199_999i64,
    ) {
        let profile = load_profile("lucid_flex_50k_funded.toml");
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
        let cal = NewsCalendarStatus::Unavailable;
        let mut state = AccountComplianceState::new("lf_prop", &profile, now).unwrap();

        let eq = dec!(50000.00) - Decimal::new(loss_cents, 2);
        let d = evaluate_compliance(&profile, &mut state, eq, eq, now, None, &cal).unwrap();
        prop_assert_ne!(d.status, ComplianceStatus::Breached);
    }

    #[test]
    fn prop_lucid_scale_dll_is_monotonic_and_at_least_base(
        peaks_cents in prop::collection::vec(4_900_000_i64..7_000_000_i64, 1..25),
    ) {
        let profile = load_profile("lucid_pro_50k_funded.toml");
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 14, 0, 0).unwrap();
        let mut state = AccountComplianceState::new("lp_prop", &profile, now).unwrap();
        let mut prev_dll = state.active_daily_loss_limit_usd(&profile).unwrap();

        for (idx, cents) in peaks_cents.iter().enumerate() {
            let bal = Decimal::new(*cents, 2);
            let day = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
                + chrono::Duration::days(idx as i64);
            state.sync_eod_close(&profile, bal, day).unwrap();
            let dll = state.active_daily_loss_limit_usd(&profile).unwrap();
            prop_assert!(dll >= dec!(1200.00));
            prop_assert!(dll >= prev_dll);
            prev_dll = dll;
        }
    }
}
