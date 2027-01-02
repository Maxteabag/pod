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

    let started = desk
        .start(
            now,
            until,
            Some("Deep work".into()),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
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
        .start(
            now + 10_000,
            until - 1_000,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(err, StoreError::CannotShorten { until_ms: until });

    // Cannot keep same timestamp via start() or extend()
    let err = reopened
        .start(now + 10_000, until, None, None, None, None, None, None)
        .unwrap_err();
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
fn the_ticker_sleeps_until_something_can_happen() {
    let desk = Desk::open(temp_db("sleep")).unwrap();
    // Ten seconds into a minute.
    let now = 1_700_000_050_000_i64;
    assert_eq!(now.rem_euclid(60_000), 10_000);
    // No lock and no schedule: nothing to wake for, where it looked every five seconds.
    assert!(desk.tick(now).is_none());
    assert_eq!(desk.next_sleep(now), None);

    // A schedule: the next whole minute, where one may begin.
    let days = [1, 2, 3, 4, 5, 6, 7];
    let made = desk
        .create_schedule(now, "Night".into(), true, &days, "02:00", "03:00", "UTC")
        .unwrap();
    assert_eq!(desk.next_sleep(now), Some(Duration::from_secs(50)));
    assert_eq!(
        desk.next_sleep(now + 49_999),
        Some(Duration::from_millis(1))
    );
    let off = Some(false);
    desk.update_schedule(now, &made.id, None, off, None, None, None, None)
        .unwrap();
    assert_eq!(desk.next_sleep(now), None);

    // A lock: its end, and a minute at most while that is far off.
    let until = now + 3_600_000;
    desk.start(now, until, None, None, None, None, None, None)
        .unwrap();
    assert_eq!(desk.next_sleep(now), Some(Duration::from_secs(60)));
    assert_eq!(desk.next_sleep(until - 7_000), Some(Duration::from_secs(7)));
    // Over and not cleared yet: tried again, and not without a pause.
    assert_eq!(desk.next_sleep(until), Some(Duration::from_secs(5)));
    assert!(desk.tick(until).is_some());
    assert_eq!(desk.next_sleep(until), None);
}

#[test]
fn presets_frozen_whitelist_security_gate_and_cross_agent_bypass() {
    let path = temp_db("presets-v2");
    let now = 1_700_000_000_000_i64;
    let until = now + 3_600_000;
    let desk = Desk::open(path.clone()).unwrap();

    // Built-in Full Lockdown preset exists and cannot be deleted or given whitelisted agents.
    let initial = desk.list_presets().unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].id, BUILTIN_FULL_PRESET_ID);
    assert!(initial[0].allowed_sessions.is_empty());
    assert!(desk.delete_preset(BUILTIN_FULL_PRESET_ID).is_err());
    assert!(
        desk.update_preset(
            now,
            BUILTIN_FULL_PRESET_ID,
            None,
            None,
            Some(vec!["writer".into()]),
            None,
        )
        .is_err()
    );

    // Create custom preset "Writing Mode" with one whitelisted agent.
    let writing = desk
        .create_preset(
            now,
            "Writing Mode".into(),
            "Only writing assistant stays reachable".into(),
            &["writer".into(), "WRITER".into()],
            90,
        )
        .unwrap();
    assert_eq!(writing.allowed_sessions, vec!["writer"]);
    assert_eq!(writing.default_duration_mins, 90);

    // Activate Lockdown with the Writing Mode preset.
    let active = desk
        .start(
            now,
            until,
            None,
            Some(writing.id.clone()),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert!(active.active);
    assert_eq!(
        active.active_preset_id.as_deref(),
        Some(writing.id.as_str())
    );
    assert_eq!(active.active_preset_name, "Writing Mode");
    assert_eq!(active.allowed_sessions, vec!["writer"]);

    // Whitelisted agent is allowed; non-whitelisted agent is blocked.
    assert!(desk.blocked_for_session(now + 1000, "writer").is_none());
    assert!(desk.blocked_for_session(now + 1000, "neon-fixer").is_some());

    // Security gate instruction is injected ONLY for whitelisted agents.
    let gate = desk
        .security_gate_for_session(now + 1000, "writer")
        .unwrap();
    assert!(gate.contains("[LOCKDOWN SECURITY GATE]"));
    assert!(gate.contains("Writing Mode"));
    assert!(
        desk.security_gate_for_session(now + 1000, "neon-fixer")
            .is_none()
    );

    // Cross-agent anti-bypass gate:
    // - whitelisted -> non-whitelisted: BLOCKED
    assert!(
        desk.blocked_cross_agent_bypass(now + 1000, "writer", Some("neon-fixer"))
            .is_some()
    );
    // - whitelisted -> remote peer (None): BLOCKED
    assert!(
        desk.blocked_cross_agent_bypass(now + 1000, "writer", None)
            .is_some()
    );
    // - whitelisted -> self: ALLOWED
    assert!(
        desk.blocked_cross_agent_bypass(now + 1000, "writer", Some("writer"))
            .is_none()
    );
    // - non-whitelisted background agent -> any agent: ALLOWED (never breaks autonomous fleets)
    assert!(
        desk.blocked_cross_agent_bypass(now + 1000, "neon-fixer", Some("helper-1"))
            .is_none()
    );

    // ANTI-BYPASS: Editing the preset while locked NEVER expands the frozen active whitelist!
    let updated_preset = desk
        .update_preset(
            now + 2000,
            &writing.id,
            None,
            None,
            Some(vec!["writer".into(), "neon-fixer".into()]),
            None,
        )
        .unwrap();
    assert_eq!(
        updated_preset.allowed_sessions,
        vec!["writer", "neon-fixer"]
    );
    assert_eq!(desk.summary(now + 2000).allowed_sessions, vec!["writer"]);
    assert!(desk.blocked_for_session(now + 2000, "neon-fixer").is_some());

    // ANTI-BYPASS: Attempting to expand active whitelist via start() is rejected with CannotModifyWhitelist.
    let err = desk
        .start(
            now + 3000,
            until + 600_000,
            None,
            None,
            Some(vec!["writer".into(), "neon-fixer".into()]),
            None,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(err, StoreError::CannotModifyWhitelist);

    // Natural expiry clears active preset & whitelist.
    let expired = desk.tick(until).unwrap();
    assert!(!expired.active);
    assert!(expired.allowed_sessions.is_empty());
    assert!(expired.active_preset_id.is_none());

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn notes_and_attachments_crud_works_while_locked() {
    let path = temp_db("notes");
    let now = 1_700_000_000_000_i64;
    let desk = Desk::open(path.clone()).unwrap();
    desk.start(now, now + 3_600_000, None, None, None, None, None, None)
        .unwrap();
    assert!(desk.is_active(now));

    let att = LockdownAttachment {
        upload_id: "u-abc123".into(),
        filename: "whiteboard.jpg".into(),
        url: "/uploads/u-abc123/content".into(),
        mime_type: "image/jpeg".into(),
        kind: "image".into(),
        size_bytes: 42_000,
    };

    // Photo-only note (empty text + attachment) is allowed.
    let photo_only = desk.create_note(now + 500, "", vec![att.clone()]).unwrap();
    assert_eq!(photo_only.attachments.len(), 1);
    assert_eq!(photo_only.attachments[0].filename, "whiteboard.jpg");

    let n1 = desk
        .create_note(now + 1000, "Remember to refactor widget cache", vec![])
        .unwrap();
    assert!(!n1.processed);
    let (with_att, added) = desk
        .add_note_attachment(now + 1500, &n1.id, att.clone())
        .unwrap();
    assert!(added);
    assert_eq!(with_att.attachments.len(), 1);
    let (_, repeated) = desk
        .add_note_attachment(now + 1600, &n1.id, att.clone())
        .unwrap();
    assert!(!repeated);

    let (updated, added) = desk
        .update_note(now + 2000, &n1.id, Some("Updated idea"), Some(true), None)
        .unwrap();
    assert!(!added);
    assert_eq!(updated.text, "Updated idea");
    assert!(updated.processed);
    assert_eq!(updated.attachments.len(), 1);
    assert_eq!(desk.list_notes().unwrap().len(), 2);
    desk.delete_note(&n1.id).unwrap();
    desk.delete_note(&photo_only.id).unwrap();
    assert!(desk.list_notes().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn device_only_scope_binds_single_device_and_cannot_be_weakened() {
    let path = temp_db("device-scope");
    let now = 1_700_000_000_000_i64;
    let until = now + 3_600_000;
    let desk = Desk::open(path.clone()).unwrap();

    // Missing device_id when scope == Device is rejected.
    let err = desk
        .start(
            now,
            until,
            None,
            None,
            None,
            Some(LockdownScope::Device),
            None,
            None,
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::BadInput(_)));

    // Start device-only lockdown bound to "phone-a" with whitelist ["writer"].
    let started = desk
        .start(
            now,
            until,
            Some("Phone Focus".into()),
            None,
            Some(vec!["writer".into()]),
            Some(LockdownScope::Device),
            Some("phone-a".into()),
            Some("Peter's iPhone".into()),
        )
        .unwrap();
    assert!(started.active);
    assert_eq!(started.scope, LockdownScope::Device);
    assert_eq!(started.locked_device_id.as_deref(), Some("phone-a"));
    assert_eq!(
        started.locked_device_name.as_deref(),
        Some("Peter's iPhone")
    );
    assert!(started.active_for_caller);

    // Caller evaluation: phone-a is locked; phone-b and Desktop (None) are NOT locked.
    assert!(
        desk.summary_for_caller(now + 1000, Some("phone-a"))
            .active_for_caller
    );
    assert!(
        !desk
            .summary_for_caller(now + 1000, Some("phone-b"))
            .active_for_caller
    );
    assert!(!desk.summary_for_caller(now + 1000, None).active_for_caller);

    // Enforcement gates respect caller_device_id.
    assert!(
        desk.blocked_for_session_for_caller(now + 1000, "neon-fixer", Some("phone-a"))
            .is_some()
    );
    assert!(
        desk.blocked_for_session_for_caller(now + 1000, "writer", Some("phone-a"))
            .is_none()
    );
    assert!(
        desk.blocked_for_session_for_caller(now + 1000, "neon-fixer", Some("phone-b"))
            .is_none()
    );
    assert!(
        desk.blocked_for_session_for_caller(now + 1000, "neon-fixer", None)
            .is_none()
    );

    // Security gate only applies to the locked device.
    assert!(
        desk.security_gate_for_session_for_caller(now + 1000, "writer", Some("phone-a"))
            .is_some()
    );
    assert!(
        desk.security_gate_for_session_for_caller(now + 1000, "writer", Some("phone-b"))
            .is_none()
    );

    // Cannot change scope or drop/swap locked_device_id while active.
    assert_eq!(
        desk.start(
            now + 2000,
            until + 600_000,
            None,
            None,
            None,
            Some(LockdownScope::AllDevices),
            None,
            None,
        )
        .unwrap_err(),
        StoreError::CannotModifyScope
    );
    assert_eq!(
        desk.start(
            now + 2000,
            until + 600_000,
            None,
            None,
            None,
            Some(LockdownScope::Device),
            Some("phone-b".into()),
            None,
        )
        .unwrap_err(),
        StoreError::CannotModifyScope
    );
    // Omitting scope from another device (or with no device_id) is also refused and leaves until_ms unchanged.
    assert_eq!(
        desk.start(
            now + 2000,
            until + 600_000,
            None,
            None,
            None,
            None,
            Some("phone-b".into()),
            None,
        )
        .unwrap_err(),
        StoreError::CannotModifyScope
    );
    assert_eq!(
        desk.start(
            now + 2000,
            until + 600_000,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap_err(),
        StoreError::CannotModifyScope
    );
    assert_eq!(desk.summary(now + 2000).until_ms, Some(until));

    // Extending with the same device_id succeeds (both with explicit scope and omitted scope).
    let extended = desk
        .start(
            now + 3000,
            until + 600_000,
            None,
            None,
            None,
            Some(LockdownScope::Device),
            Some("phone-a".into()),
            Some("Peter's iPhone".into()),
        )
        .unwrap();
    assert_eq!(extended.scope, LockdownScope::Device);
    assert_eq!(extended.locked_device_id.as_deref(), Some("phone-a"));
    assert_eq!(extended.until_ms, Some(until + 600_000));

    let extended_omitted_scope = desk
        .start(
            now + 4000,
            until + 900_000,
            None,
            None,
            None,
            None,
            Some("phone-a".into()),
            Some("Peter's iPhone".into()),
        )
        .unwrap();
    assert_eq!(extended_omitted_scope.scope, LockdownScope::Device);
    assert_eq!(
        extended_omitted_scope.locked_device_id.as_deref(),
        Some("phone-a")
    );
    assert_eq!(extended_omitted_scope.until_ms, Some(until + 900_000));

    // Natural expiry resets scope back to all_devices and clears locked_device_id.
    let expired = desk.tick(until + 900_000).unwrap();
    assert!(!expired.active);
    assert_eq!(expired.scope, LockdownScope::AllDevices);
    assert!(expired.locked_device_id.is_none());
    assert!(expired.locked_device_name.is_none());
    assert!(!expired.active_for_caller);

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn preset_default_duration_allows_up_to_seven_days_and_clamps_bounds() {
    let path = temp_db("preset-duration-7d");
    let now = 1_700_000_000_000_i64;
    let desk = Desk::open(path.clone()).unwrap();

    // 48h (2880 min) and 7d (10080 min) persist without being clamped down to 24h (1440 min).
    let two_days = desk
        .create_preset(now, "Weekend Deep Work".into(), String::new(), &[], 48 * 60)
        .unwrap();
    assert_eq!(two_days.default_duration_mins, 2880);

    let seven_days = desk
        .create_preset(
            now,
            "Week-Long Sprint".into(),
            String::new(),
            &[],
            7 * 24 * 60,
        )
        .unwrap();
    assert_eq!(seven_days.default_duration_mins, 10_080);

    // Above 7 days clamps cleanly to 10080; below 5 minutes clamps cleanly to 5.
    let over_cap = desk
        .create_preset(now, "Over Cap".into(), String::new(), &[], 20_000)
        .unwrap();
    assert_eq!(over_cap.default_duration_mins, 10_080);

    let under_min = desk
        .create_preset(now, "Under Min".into(), String::new(), &[], 1)
        .unwrap();
    assert_eq!(under_min.default_duration_mins, 5);

    // Updating a preset applies the same 5..=10080 clamp and persists to SQLite.
    let updated_48h = desk
        .update_preset(now + 1000, &under_min.id, None, None, None, Some(2880))
        .unwrap();
    assert_eq!(updated_48h.default_duration_mins, 2880);

    let updated_7d = desk
        .update_preset(now + 2000, &under_min.id, None, None, None, Some(10_080))
        .unwrap();
    assert_eq!(updated_7d.default_duration_mins, 10_080);

    let updated_over = desk
        .update_preset(now + 3000, &under_min.id, None, None, None, Some(15_000))
        .unwrap();
    assert_eq!(updated_over.default_duration_mins, 10_080);

    let reloaded = desk.list_presets().unwrap();
    let find = |id: &str| {
        reloaded
            .iter()
            .find(|p| p.id == id)
            .expect("preset should persist")
            .default_duration_mins
    };
    assert_eq!(find(&two_days.id), 2880);
    assert_eq!(find(&seven_days.id), 10_080);
    assert_eq!(find(&over_cap.id), 10_080);
    assert_eq!(find(&under_min.id), 10_080);

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn a_lock_keeps_every_session_it_allows_and_every_word_of_its_names() {
    let now = 1_700_000_000_000_i64;
    let desk = Desk::open(temp_db("many-sessions")).unwrap();
    let mut wanted: Vec<String> = (0..200).map(|n| format!("agent-{n}")).collect();
    // Two that differ only after their 128th character.
    let long = "s".repeat(150);
    wanted.extend([format!("{long}-one"), format!("{long}-two")]);
    let mut asked = wanted.clone();
    asked.push(" AGENT-3 ".to_string());
    let name = format!("{} north", "Focus ".repeat(40));
    let preset = desk
        .create_preset(now, name.clone(), "d".repeat(900), &asked, 60)
        .unwrap();
    assert_eq!(preset.allowed_sessions, wanted);
    assert_eq!((&preset.name, preset.description.len()), (&name, 900));
    let locked = desk
        .start(
            now,
            now + 3_600_000,
            None,
            Some(preset.id),
            None,
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(locked.allowed_sessions, wanted);
    assert_eq!(locked.label, name);
    // The list is still frozen: one that is not in it is not let in.
    let more = desk.start(
        now + 1,
        now + 7_200_000,
        None,
        None,
        Some(vec!["agent-200".to_string()]),
        None,
        None,
        None,
    );
    assert_eq!(more.unwrap_err(), StoreError::CannotModifyWhitelist);
}

#[test]
fn a_note_keeps_every_attachment_and_tells_long_ids_apart() {
    let now = 1_700_000_000_000_i64;
    let desk = Desk::open(temp_db("many-attachments")).unwrap();
    let attachment = |id: String| LockdownAttachment {
        filename: format!("{}.txt", "f".repeat(300)),
        url: format!("/uploads/{}/content?{}", id, "q".repeat(600)),
        upload_id: id,
        mime_type: "text/plain".to_string(),
        kind: "file".to_string(),
        size_bytes: 1,
    };
    let ids = (0..40).map(|n| format!("{}{n}", "u".repeat(130)));
    let wanted: Vec<LockdownAttachment> = ids.map(attachment).collect();
    let mut sent = wanted.clone();
    sent.push(wanted[0].clone());
    let note = desk.create_note(now, "", sent).unwrap();
    assert_eq!(note.attachments, wanted);
}

#[test]
fn the_reader_skips_a_completed_lock_even_across_restarts() {
    let path = temp_db("review-lock");
    let now = 1_700_000_000_000i64;
    let end = now + 3_600_000;
    let desk = Desk::open(path.clone()).unwrap();
    desk.start(now, end, None, None, None, None, None, None)
        .unwrap();
    desk.tick(end + 1);
    drop(desk);
    let reopened = Desk::open(path.clone()).unwrap();
    let periods = reopened.review_periods(now - 1).unwrap();
    assert!(periods.iter().any(|w| w.blocks("chat", now + 1)));
    assert!(!periods.iter().any(|w| w.blocks("chat", end + 1)));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
