use super::schedule::active_window_for;
use super::*;
use jiff::Timestamp;

fn temp_db(name: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!("clarp-lockdown-unit-{name}-{}", crate::ids::hex(6)))
        .join("lockdown.sqlite")
}

#[test]
fn lock_persists_across_reopen_and_cannot_be_shortened() {
    let path = temp_db("persist");
    let now = 1_700_000_000_000_i64;
    let until = now + 3_600_000;

    let desk = Desk::open(path.clone()).unwrap();
    assert!(!desk.is_active(now));

    let started = desk.start(now, until, Some("Deep work".into())).unwrap();
    assert!(started.active);
    assert_eq!(started.until_ms, Some(until));
    assert_eq!(started.remaining_seconds, 3600);
    assert_eq!(started.label, "Deep work");
    assert!(desk.is_active(now));

    // Reopen from disk (simulates Host restart)
    drop(desk);
    let reopened = Desk::open(path.clone()).unwrap();
    assert!(reopened.is_active(now + 10_000));
    let summary = reopened.summary(now + 10_000);
    assert!(summary.active);
    assert_eq!(summary.until_ms, Some(until));
    assert_eq!(summary.label, "Deep work");

    // Cannot shorten via start()
    let err = reopened
        .start(now + 10_000, until - 1_000, None)
        .unwrap_err();
    assert_eq!(err, StoreError::CannotShorten { until_ms: until });

    // Cannot keep same timestamp via start() or extend()
    let err = reopened.start(now + 10_000, until, None).unwrap_err();
    assert_eq!(err, StoreError::CannotShorten { until_ms: until });
    let err = reopened.extend(now + 10_000, until).unwrap_err();
    assert_eq!(err, StoreError::CannotShorten { until_ms: until });
    let err = reopened.extend(now + 10_000, until - 60_000).unwrap_err();
    assert_eq!(err, StoreError::CannotShorten { until_ms: until });

    // Extending strictly increases until_ms
    let extended_until = until + 1_800_000;
    let ext = reopened.extend(now + 10_000, extended_until).unwrap();
    assert!(ext.active);
    assert_eq!(ext.until_ms, Some(extended_until));
    assert!(reopened.is_active(until + 1));

    // Natural expiry at server time >= extended_until
    assert!(!reopened.is_active(extended_until));
    let expired = reopened.tick(extended_until).unwrap();
    assert!(!expired.active);
    assert_eq!(expired.until_ms, None);
    assert_eq!(expired.remaining_seconds, 0);

    // Extend when inactive fails with NotActive
    assert_eq!(
        reopened.extend(extended_until + 1000, extended_until + 60_000),
        Err(StoreError::NotActive)
    );

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn schedule_auto_triggers_including_overnight_and_editing_never_unlocks() {
    let path = temp_db("schedules");
    let desk = Desk::open(path.clone()).unwrap();

    // Monday 2026-12-21 22:30:00 UTC -> weekday = 1 (Mon)
    let mon_2230 = "2026-12-21T22:30:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .as_millisecond();
    // Tuesday 2026-12-22 02:00:00 UTC -> still inside Monday's 22:00..07:00 overnight window
    let tue_0200 = "2026-12-22T02:00:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .as_millisecond();
    // Tuesday 2026-12-22 07:00:00 UTC -> exact window end
    let tue_0700 = "2026-12-22T07:00:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .as_millisecond();

    let sched = desk
        .create_schedule(
            mon_2230 - 3_600_000,
            "Night Wind-Down".into(),
            true,
            &[1],
            "22:00",
            "07:00",
            "UTC",
        )
        .unwrap();

    // Before 22:00: not in window
    assert!(active_window_for(&sched, mon_2230 - 3_600_000).is_none());
    assert!(desk.tick(mon_2230 - 3_600_000).is_none());
    assert!(!desk.is_active(mon_2230 - 3_600_000));

    // At 22:30: schedule auto-triggers until Tuesday 07:00 UTC
    let triggered = desk.tick(mon_2230).unwrap();
    assert!(triggered.active);
    assert_eq!(triggered.until_ms, Some(tue_0700));
    assert_eq!(
        triggered.active_schedule_id.as_deref(),
        Some(sched.id.as_str())
    );

    // Verify overnight window match also works at 02:00 next morning
    let window = active_window_for(&sched, tue_0200).unwrap();
    assert_eq!(window.1, tue_0700);

    // Disabling or editing the schedule NEVER weakens or cancels the active lock!
    let disabled = desk
        .update_schedule(
            mon_2230 + 60_000,
            &sched.id,
            None,
            Some(false),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert!(!disabled.enabled);
    assert!(desk.is_active(mon_2230 + 60_000));
    assert_eq!(desk.summary(mon_2230 + 60_000).until_ms, Some(tue_0700));

    // Deleting the schedule NEVER cancels the active lock!
    desk.delete_schedule(&sched.id).unwrap();
    assert!(desk.is_active(tue_0200));
    assert_eq!(desk.summary(tue_0200).until_ms, Some(tue_0700));

    // Expires naturally at 07:00 UTC
    let expired = desk.tick(tue_0700).unwrap();
    assert!(!expired.active);

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn notes_crud_works_while_locked() {
    let path = temp_db("notes");
    let now = 1_700_000_000_000_i64;
    let desk = Desk::open(path.clone()).unwrap();
    desk.start(now, now + 3_600_000, None).unwrap();
    assert!(desk.is_active(now));

    let n1 = desk
        .create_note(now + 1000, "Remember to refactor widget cache")
        .unwrap();
    assert!(!n1.processed);
    let updated = desk
        .update_note(now + 2000, &n1.id, Some("Updated idea"), Some(true))
        .unwrap();
    assert_eq!(updated.text, "Updated idea");
    assert!(updated.processed);
    assert_eq!(desk.list_notes().unwrap().len(), 1);
    desk.delete_note(&n1.id).unwrap();
    assert!(desk.list_notes().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
