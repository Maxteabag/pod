use super::*;
use jiff::Timestamp;

const OWNER: &str = "lockdown-owner-token";

#[test]
fn lockdown_lifecycle_cannot_shorten_or_cancel_blocks_sends_and_keeps_recordings_and_notes_open() {
    let place = Place::new("lockdown-lifecycle");
    let host = place.start_with_token(OWNER);

    // Feature advertised in /server-info and inactive by default.
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["lockdown_mode"], 286);
    assert!(
        info["capabilities"]["features"]
            .as_array()
            .unwrap()
            .contains(&json!("lockdown_mode"))
    );
    assert_eq!(info["lockdown"]["active"], false);
    assert_eq!(host.get("/status")["lockdown"]["active"], false);
    assert_eq!(host.get("/agents/snapshot")["lockdown"]["active"], false);
    let initial = host.get("/lockdown");
    assert_eq!(initial["active"], false);
    assert_eq!(initial["remaining_seconds"], 0);

    // Extending when inactive fails with 409.
    let (status, body) = host.ask(
        "POST",
        "/lockdown/extend",
        Some(&json!({ "add_seconds": 600 })),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"], "lockdown_not_active");

    // Start lockdown for 30 minutes.
    let (status, started) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 1800, "label": "Deep focus" })),
    );
    assert_eq!(status, 200, "{started}");
    assert_eq!(started["active"], true);
    assert_eq!(started["label"], "Deep focus");
    let until_ms = started["until_ms"].as_i64().unwrap();
    assert!(started["remaining_seconds"].as_i64().unwrap() > 1700);

    // Status, server-info, and snapshot immediately reflect active lockdown.
    assert_eq!(host.get("/status")["lockdown"]["active"], true);
    assert_eq!(host.get("/status")["lockdown"]["until_ms"], until_ms);
    assert_eq!(host.get("/server-info")["lockdown"]["active"], true);
    assert_eq!(host.get("/agents/snapshot")["lockdown"]["active"], true);
    assert_eq!(
        host.get("/agents/snapshot")["lockdown"]["until_ms"],
        until_ms
    );

    // Cannot shorten via /lockdown/start or /lockdown/extend.
    let (status, shorter) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 300 })),
    );
    assert_eq!(status, 409, "{shorter}");
    assert_eq!(shorter["error"], "cannot_shorten_lockdown");

    let (status, same_until) = host.ask(
        "POST",
        "/lockdown/extend",
        Some(&json!({ "until_ms": until_ms })),
    );
    assert_eq!(status, 409, "{same_until}");
    assert_eq!(same_until["error"], "cannot_shorten_lockdown");

    let (status, earlier_until) = host.ask(
        "POST",
        "/lockdown/extend",
        Some(&json!({ "until_ms": until_ms - 60_000 })),
    );
    assert_eq!(status, 409, "{earlier_until}");
    assert_eq!(earlier_until["error"], "cannot_shorten_lockdown");

    // Cannot cancel, stop, or unlock via any API route.
    for (method, path) in [
        ("DELETE", "/lockdown"),
        ("POST", "/lockdown/cancel"),
        ("POST", "/lockdown/stop"),
        ("POST", "/lockdown/unlock"),
    ] {
        let (status, body) = host.ask(method, path, None);
        assert_eq!(status, 403, "{method} {path}: {body}");
        assert_eq!(body["error"], "lockdown_cannot_be_cancelled");
    }

    // Extend strictly increases until_ms.
    let (status, extended) = host.ask(
        "POST",
        "/lockdown/extend",
        Some(&json!({ "add_seconds": 900 })),
    );
    assert_eq!(status, 200, "{extended}");
    let extended_until = extended["until_ms"].as_i64().unwrap();
    assert_eq!(extended_until, until_ms + 900_000);

    // User chat/prompt/retry sends are blocked with HTTP 423 Locked.
    let (status, blocked) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": "default", "text": "hello agent" })),
    );
    assert_eq!(status, 423, "{blocked}");
    assert_eq!(blocked["error"], "lockdown_active");
    assert_eq!(blocked["until_ms"], extended_until);
    assert!(blocked["remaining_seconds"].as_i64().unwrap() > 0);

    let (status, blocked_route) = host.ask(
        "POST",
        "/orchestrator/route-delegation",
        Some(&json!({ "session": "default", "text": "route this" })),
    );
    assert_eq!(status, 423, "{blocked_route}");
    assert_eq!(blocked_route["error"], "lockdown_active");

    let (status, blocked_retry) = host.ask(
        "POST",
        "/turn-retry",
        Some(&json!({ "session": "default", "message_id": "m-1" })),
    );
    assert_eq!(status, 423, "{blocked_retry}");
    assert_eq!(blocked_retry["error"], "lockdown_active");

    // Recordings stay 100% open during Lockdown.
    let headers = [
        ("Content-Type", "audio/mp4"),
        ("X-Recording-Filename", "lockdown-memo.m4a"),
        ("X-Recording-Title", "Lockdown%20Voice%20Idea"),
    ];
    let rec = fetch(&host, OWNER, "POST", "/recordings", &headers, b"0123456789");
    assert_eq!(rec.status, 201, "{}", rec.text());
    let rec_list = host.get("/recordings");
    assert_eq!(rec_list["total"], 1);

    // Lockdown Notes CRUD stays 100% open during Lockdown.
    let (status, created_note) = host.ask(
        "POST",
        "/lockdown/notes",
        Some(&json!({ "text": "Follow up on PR after lockdown" })),
    );
    assert_eq!(status, 201, "{created_note}");
    let note_id = created_note["note"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        host.get("/lockdown/notes")["notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let (status, patched_note) = host.ask(
        "PATCH",
        &format!("/lockdown/notes/{note_id}"),
        Some(&json!({ "text": "Updated idea", "processed": true })),
    );
    assert_eq!(status, 200, "{patched_note}");
    assert_eq!(patched_note["note"]["processed"], true);

    // Survives Host restart cleanly.
    drop(host);
    let restarted = place.start_with_token(OWNER);
    let after_restart = restarted.get("/lockdown");
    assert_eq!(after_restart["active"], true);
    assert_eq!(after_restart["until_ms"], extended_until);
    assert_eq!(after_restart["notes"].as_array().unwrap().len(), 1);
    let (status, still_blocked) = restarted.ask(
        "POST",
        "/send",
        Some(&json!({ "session": "default", "text": "try after restart" })),
    );
    assert_eq!(status, 423, "{still_blocked}");
    assert_eq!(still_blocked["error"], "lockdown_active");

    // Delete note still works.
    let (status, deleted) = restarted.ask("DELETE", &format!("/lockdown/notes/{note_id}"), None);
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(restarted.get("/lockdown/notes")["notes"], json!([]));
}

#[test]
fn lockdown_suppresses_all_pushes_while_background_agents_keep_running() {
    let relay = StandInRelay::start();
    let place = Place::new("lockdown-pushes");
    let host = place.start_with(
        OWNER,
        &["--push-relay", &format!("http://{}", relay.address)],
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    let registered = host.ask_as(
        &phone,
        "POST",
        "/devices",
        Some(&json!({ "token": "a4".repeat(32), "push_grant": grant })),
    );
    assert_eq!(registered, (200, json!({ "ok": true })));

    let session = host.new_agent("Worker");

    // Activate Lockdown.
    let (status, started) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 1800 })),
    );
    assert_eq!(status, 200, "{started}");

    // Background agent-to-agent send still executes quietly during Lockdown.
    let (status, sent) = host.ask(
        "POST",
        "/send",
        Some(&json!({
            "session": session,
            "text": "background coordination work",
            "sender": "peer-agent",
            "origin": "agent"
        })),
    );
    assert!(
        status == 200 || status == 202,
        "unexpected status {status}: {sent}"
    );

    // Wait for the agent turn to settle.
    wait_for("background agent reply while locked", || {
        let log = host.get(&format!("/log?session={session}&include_automated=1"));
        log["turns"]
            .as_array()
            .is_some_and(|turns| turns.iter().any(|t| t["role"] == "assistant"))
    });

    // Give the pusher a moment; zero pushes or badge wakes must reach the relay.
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        relay.taken().is_empty(),
        "expected 0 pushes during lockdown, got: {:?}",
        relay.taken()
    );

    drop(host);
}

#[test]
fn lockdown_schedule_auto_triggers_sse_and_editing_schedule_never_unlocks() {
    let place = Place::new("lockdown-schedule");
    let host = place.start_with_token(OWNER);
    let events = host.listen_at(&format!("/events?token={OWNER}"));
    wait_for("event stream open", || {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|ev| ev["type"] == "agent-roster")
    });

    // Compute a UTC window that strictly contains "now" (now - 1h .. now + 1h).
    let now = Timestamp::now();
    let start_zoned = (now - jiff::SignedDuration::from_hours(1)).to_zoned(jiff::tz::TimeZone::UTC);
    let end_zoned = (now + jiff::SignedDuration::from_hours(1)).to_zoned(jiff::tz::TimeZone::UTC);
    let start_time = format!("{:02}:{:02}", start_zoned.hour(), start_zoned.minute());
    let end_time = format!("{:02}:{:02}", end_zoned.hour(), end_zoned.minute());

    let (status, created) = host.ask(
        "POST",
        "/lockdown/schedules",
        Some(&json!({
            "name": "Active Window",
            "enabled": true,
            "days": [1, 2, 3, 4, 5, 6, 7],
            "start_time": start_time,
            "end_time": end_time,
            "timezone": "UTC"
        })),
    );
    assert_eq!(status, 201, "{created}");
    let sched_id = created["schedule"]["id"].as_str().unwrap().to_string();

    // Schedule auto-triggered immediately and broadcasted SSE lockdown-changed.
    let state = host.get("/lockdown");
    assert_eq!(state["active"], true, "{state}");
    assert_eq!(state["active_schedule_id"], sched_id);
    let locked_until = state["until_ms"].as_i64().unwrap();

    wait_for("lockdown-changed SSE event", || {
        events.lock().unwrap().iter().any(|ev| {
            ev["type"] == "lockdown-changed"
                && ev["active"] == true
                && ev["active_schedule_id"] == sched_id
                && ev["until_ms"] == locked_until
        })
    });

    // Editing / disabling the schedule NEVER weakens or cancels the active lock.
    let (status, patched) = host.ask(
        "PATCH",
        &format!("/lockdown/schedules/{sched_id}"),
        Some(&json!({ "enabled": false, "name": "Renamed" })),
    );
    assert_eq!(status, 200, "{patched}");
    assert_eq!(patched["schedule"]["enabled"], false);
    assert_eq!(host.get("/lockdown")["active"], true);
    assert_eq!(host.get("/lockdown")["until_ms"], locked_until);

    // Deleting the schedule NEVER weakens or cancels the active lock.
    let (status, deleted) = host.ask("DELETE", &format!("/lockdown/schedules/{sched_id}"), None);
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(host.get("/lockdown")["active"], true);
    assert_eq!(host.get("/lockdown")["until_ms"], locked_until);
    assert_eq!(host.get("/lockdown")["schedules"], json!([]));
}
