//! The ledger's caps, backoff, crash recovery and quarantine, over persisted state.

use clarp_kernel::seat_switch::Seat;
use clarp_kernel::seats::Seats;

use super::super::ledger::*;
use super::*;

pub(super) fn seats_with_salt() -> Seats {
    Seats::with_salt("0123456789abcdef0123456789abcdef")
}

pub(super) fn controller() -> ControllerId {
    ControllerId {
        pid: 4242,
        token: "00000000-0000-0000-0000-000000000001:12345".to_string(),
    }
}

#[test]
fn durable_ledger_enforces_backoff_daily_caps_needs_user_and_privacy() {
    let seats = seats_with_salt();
    let mut ledger = RepairLedger::default();
    let profile = sample_profile("saved-a");
    let day_start = (NOW / DAY_MS) * DAY_MS + HOUR_MS;

    // 1st attempt -> transient_failure -> 6h backoff.
    let c1 = ledger
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "run-1",
            "n1".into(),
            controller(),
            |_| false,
            day_start,
        )
        .unwrap()
        .unwrap();
    assert!(
        ledger
            .finish(
                &seats,
                &c1,
                &controller(),
                RepairCode::TransientFailure,
                true,
                true,
                day_start
            )
            .unwrap()
    );
    // Serialized ledger never leaks raw email or org_uuid.
    let persisted = serde_json::to_string(&ledger).unwrap();
    assert!(!persisted.contains(&profile.email), "{persisted}");
    assert!(!persisted.contains(&profile.org_uuid), "{persisted}");
    let mut reloaded: RepairLedger = serde_json::from_str(&persisted).unwrap();

    // Same run_id blocked for any profile; same profile blocked during 6h backoff.
    let other = sample_profile("saved-b");
    assert!(
        reloaded
            .reserve(
                &seats,
                &other,
                "owner1",
                1,
                "run-1",
                "n2".into(),
                controller(),
                |_| false,
                day_start
            )
            .unwrap()
            .is_none()
    );
    assert!(
        reloaded
            .reserve(
                &seats,
                &profile,
                "owner1",
                1,
                "run-2",
                "n2".into(),
                controller(),
                |_| false,
                day_start + HOUR_MS
            )
            .unwrap()
            .is_none()
    );

    // After 6h -> 2nd attempt -> 24h backoff.
    let after_6h = day_start + FIRST_BACKOFF_MS + 1;
    let c2 = reloaded
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "run-3",
            "n3".into(),
            controller(),
            |_| false,
            after_6h,
        )
        .unwrap()
        .unwrap();
    assert!(
        reloaded
            .finish(
                &seats,
                &c2,
                &controller(),
                RepairCode::TransientFailure,
                true,
                true,
                after_6h
            )
            .unwrap()
    );
    // Midnight rollover does NOT bypass active 24h backoff.
    let next_day = ((after_6h / DAY_MS) + 1) * DAY_MS + 1000;
    assert!(
        reloaded
            .reserve(
                &seats,
                &profile,
                "owner1",
                1,
                "run-4",
                "n4".into(),
                controller(),
                |_| false,
                next_day
            )
            .unwrap()
            .is_none()
    );

    // Host daily cap (3/day across distinct profiles).
    let mut cap_ledger = RepairLedger::default();
    for i in 0..3 {
        let p = sample_profile(&format!("cap-{i}"));
        let c = cap_ledger
            .reserve(
                &seats,
                &p,
                "owner1",
                1,
                &format!("cap-run-{i}"),
                format!("cn-{i}"),
                controller(),
                |_| false,
                day_start + i as i64,
            )
            .unwrap()
            .unwrap();
        assert!(
            cap_ledger
                .finish(
                    &seats,
                    &c,
                    &controller(),
                    RepairCode::Cooldown,
                    true,
                    true,
                    day_start + i as i64
                )
                .unwrap()
        );
    }
    let fourth = sample_profile("cap-fourth");
    assert!(
        cap_ledger
            .reserve(
                &seats,
                &fourth,
                "owner1",
                1,
                "cap-run-4",
                "cn-4".into(),
                controller(),
                |_| false,
                day_start + 10
            )
            .unwrap()
            .is_none()
    );

    // needs_user blocks further retries even after 48h.
    let mut nu_ledger = RepairLedger::default();
    let c = nu_ledger
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "nu-1",
            "nun1".into(),
            controller(),
            |_| false,
            day_start,
        )
        .unwrap()
        .unwrap();
    assert!(
        nu_ledger
            .finish(
                &seats,
                &c,
                &controller(),
                RepairCode::NeedsUser,
                true,
                true,
                day_start
            )
            .unwrap()
    );
    assert_eq!(nu_ledger.preview(), "Auth repair: needs_user: 1");
    assert!(
        nu_ledger
            .reserve(
                &seats,
                &profile,
                "owner1",
                1,
                "nu-2",
                "nun2".into(),
                controller(),
                |_| false,
                day_start + 2 * DAY_MS
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn ledger_pauses_a_crashed_account_and_refuses_clock_rollback_and_salt_change() {
    let seats = seats_with_salt();
    let profile = sample_profile("saved-a");
    let other = sample_profile("saved-b");

    // A Host that ends while the child runs pauses that account (no TTL), and no other.
    let mut crashed = RepairLedger::default();
    let c = crashed
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "crash-1",
            "n1".into(),
            controller(),
            |_| false,
            NOW,
        )
        .unwrap()
        .unwrap();
    assert!(
        crashed
            .advance_phase(&seats, &c, &controller(), RepairPhase::SpawnPending, NOW)
            .unwrap()
    );
    assert!(
        crashed
            .advance_phase(&seats, &c, &controller(), RepairPhase::Running, NOW)
            .unwrap()
    );
    let of_other = crashed
        .reserve(
            &seats,
            &other,
            "owner1",
            1,
            "crash-2",
            "n2".into(),
            controller(),
            |_| true,
            NOW + 1000,
        )
        .unwrap()
        .expect("the other account is repaired");
    let row = &crashed.profiles[&c.key];
    assert_eq!(row.last_code, RepairCode::Interrupted);
    assert_eq!(row.paused_at, Some(NOW + 1000));
    assert!(row.unverified);
    assert_eq!(
        crashed.take_untold_pauses(&seats, &["saved-a".to_string(), "saved-b".to_string()]),
        vec![PauseNotice {
            alias: "saved-a".to_string(),
            paused_at: NOW + 1000,
        }]
    );
    assert!(
        crashed
            .finish(
                &seats,
                &of_other,
                &controller(),
                RepairCode::Repaired,
                true,
                true,
                NOW + 2000
            )
            .unwrap()
    );
    assert!(
        crashed
            .reserve(
                &seats,
                &profile,
                "owner1",
                1,
                "crash-3",
                "n3".into(),
                controller(),
                |_| true,
                NOW + 3 * DAY_MS
            )
            .unwrap()
            .is_none()
    );

    // Crash in Reserved releases active claim and marks interrupted.
    let mut reserved_crash = RepairLedger::default();
    let _ = reserved_crash
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "rc-1",
            "n1".into(),
            controller(),
            |_| false,
            NOW,
        )
        .unwrap()
        .unwrap();
    let next = reserved_crash
        .reserve(
            &seats,
            &other,
            "owner1",
            1,
            "rc-2",
            "n2".into(),
            controller(),
            |_| true,
            NOW + 1000,
        )
        .unwrap();
    assert!(next.is_some());

    // An owner lost while the child ran settles as Interrupted.
    let mut late = RepairLedger::default();
    let c = late
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "late-1",
            "n1".into(),
            controller(),
            |_| false,
            NOW,
        )
        .unwrap()
        .unwrap();
    assert!(
        late.finish(
            &seats,
            &c,
            &controller(),
            RepairCode::Repaired,
            true,
            false,
            NOW + 500
        )
        .unwrap()
    );
    let row = late.profiles.values().next().unwrap();
    assert_eq!(row.status, RepairStatus::Failed);
    assert_eq!(row.last_code, RepairCode::Interrupted);
    assert!(row.unverified);

    // Clock rollback & salt change refuse admission.
    assert_eq!(
        late.reserve(
            &seats,
            &other,
            "owner1",
            1,
            "rb",
            "n2".into(),
            controller(),
            |_| false,
            NOW
        ),
        Err("clock_rollback")
    );
    let other_seats = Seats::with_salt("fedcba9876543210fedcba9876543210");
    assert_eq!(
        late.reserve(
            &other_seats,
            &other,
            "owner1",
            1,
            "sc",
            "n2".into(),
            controller(),
            |_| false,
            NOW + 1000
        ),
        Err("invalid_identity_binding")
    );
}

#[test]
fn quarantine_and_independent_verification_protect_unverified_seats() {
    let seats = seats_with_salt();
    let profile = sample_profile("saved-a");
    let mut ledger = RepairLedger::default();
    let c = ledger
        .reserve(
            &seats,
            &profile,
            "owner1",
            1,
            "v-1",
            "n1".into(),
            controller(),
            |_| false,
            NOW,
        )
        .unwrap()
        .unwrap();
    assert!(
        ledger
            .finish(
                &seats,
                &c,
                &controller(),
                RepairCode::Repaired,
                true,
                true,
                NOW + 100
            )
            .unwrap()
    );

    let make_accounts = || {
        vec![
            Seat {
                alias: "active-seat".into(),
                active: true,
                remaining: Some(10),
                secondary: Some(50),
                weekly_used: None,
                blocked_models: vec![],
                scoped_remaining: Default::default(),
                degraded: false,
                overage: false,
            },
            Seat {
                alias: "saved-a".into(),
                active: false,
                remaining: Some(80),
                secondary: Some(70),
                weekly_used: None,
                blocked_models: vec![],
                scoped_remaining: Default::default(),
                degraded: false,
                overage: false,
            },
        ]
    };

    // Read-only quarantine (OFF mode) withholds unverified inactive alias without mutating ledger.
    let mut off_accounts = make_accounts();
    ledger
        .quarantine_readonly(&seats, &mut off_accounts, NOW + 200)
        .unwrap();
    assert_eq!(off_accounts[0].remaining, Some(10));
    assert_eq!(off_accounts[1].remaining, None);

    // Wrong org_uuid or stale read does NOT lift quarantine.
    let mut bad_accounts = make_accounts();
    let mut bad_payload = json!({
        "generated_at": (NOW + 500) as f64 / 1000.0,
        "accounts": [usable_row("saved-a", "saved-a@example.invalid", ORG_B)]
    });
    assert!(
        !ledger
            .verify_and_quarantine(
                &seats,
                &mut bad_accounts,
                &bad_payload,
                "Fable",
                NOW + 500,
                NOW + 600
            )
            .unwrap()
    );
    assert_eq!(bad_accounts[1].remaining, None);

    // Fresh exact identity + usable quota lifts quarantine and marks Verified.
    bad_payload["accounts"][0]["org_uuid"] = json!(ORG_A);
    let mut good_accounts = make_accounts();
    assert!(
        ledger
            .verify_and_quarantine(
                &seats,
                &mut good_accounts,
                &bad_payload,
                "Fable",
                NOW + 500,
                NOW + 600
            )
            .unwrap()
    );
    assert_eq!(good_accounts[1].remaining, Some(80));
    let row = ledger.profiles.values().next().unwrap();
    assert_eq!(row.status, RepairStatus::Repaired);
    assert_eq!(row.last_code, RepairCode::Verified);
    assert!(!row.unverified);
}
