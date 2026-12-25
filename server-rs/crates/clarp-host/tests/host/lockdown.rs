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

#[test]
fn lockdown_v2_presets_whitelist_anti_bypass_and_note_attachments() {
    let place = Place::new("lockdown-v2");
    let host = place.start_with_token(OWNER);

    // Contract feature advertised.
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["lockdown_mode_v2"], 292);

    let writer = host.new_agent("Writer");
    let blocked_agent = host.new_agent("NeonFixer");

    // Built-in Full Lockdown preset exists by default.
    let initial_presets = host.get("/lockdown/presets");
    assert_eq!(
        initial_presets["presets"].as_array().unwrap().len(),
        1,
        "{initial_presets}"
    );
    assert_eq!(initial_presets["presets"][0]["id"], "lkp-full");

    // Create a custom preset whitelisting only `writer`.
    let (status, created_preset) = host.ask(
        "POST",
        "/lockdown/presets",
        Some(&json!({
            "name": "Writing Mode",
            "description": "Only Writer is reachable",
            "allowed_sessions": [writer],
            "default_duration_mins": 90
        })),
    );
    assert_eq!(status, 201, "{created_preset}");
    let preset_id = created_preset["preset"]["id"].as_str().unwrap().to_string();

    // Activate Lockdown with the Writing Mode preset via /lockdown/activate.
    let (status, activated) = host.ask(
        "POST",
        "/lockdown/activate",
        Some(&json!({
            "duration_minutes": 30,
            "preset_id": preset_id
        })),
    );
    assert_eq!(status, 200, "{activated}");
    assert_eq!(activated["active"], true);
    assert_eq!(activated["active_preset_id"], preset_id);
    assert_eq!(activated["active_preset_name"], "Writing Mode");
    assert_eq!(activated["allowed_sessions"], json!([writer]));

    // Non-whitelisted agent is strictly blocked with 423 Locked.
    let (status, denied) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": blocked_agent, "text": "hey blocked agent" })),
    );
    assert_eq!(status, 423, "{denied}");
    assert_eq!(denied["error"], "lockdown_active");

    // Whitelisted agent accepts user sends!
    let (status, allowed_send) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": writer, "text": "help me draft chapter 3" })),
    );
    assert!(
        status == 200 || status == 202,
        "whitelisted send failed {status}: {allowed_send}"
    );
    wait_for("whitelisted agent reply during lockdown", || {
        let log = host.get(&format!("/log?session={writer}"));
        log["turns"]
            .as_array()
            .is_some_and(|turns| turns.iter().any(|t| t["role"] == "assistant"))
    });

    // ANTI-BYPASS: Editing the preset while locked does NOT expand the frozen active whitelist!
    let (status, edited_preset) = host.ask(
        "PUT",
        &format!("/lockdown/presets/{preset_id}"),
        Some(&json!({
            "allowed_sessions": [writer, blocked_agent]
        })),
    );
    assert_eq!(status, 200, "{edited_preset}");
    assert_eq!(
        host.get("/lockdown")["allowed_sessions"],
        json!([writer]),
        "active whitelist must remain frozen"
    );
    let (status, still_denied) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": blocked_agent, "text": "still blocked" })),
    );
    assert_eq!(status, 423, "{still_denied}");

    // ANTI-BYPASS: Attempting to expand active whitelist via /lockdown/start returns 409.
    let (status, expand_err) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({
            "duration_minutes": 120,
            "allowed_sessions": [writer, blocked_agent]
        })),
    );
    assert_eq!(status, 409, "{expand_err}");
    assert_eq!(expand_err["error"], "cannot_modify_active_whitelist");

    // ANTI-BYPASS: Whitelisted agent trying to message non-whitelisted agent is blocked with 423.
    let (status, relay_blocked) = host.ask(
        "POST",
        "/send",
        Some(&json!({
            "session": blocked_agent,
            "text": "relay attempt",
            "sender": writer,
            "origin": "agent"
        })),
    );
    assert_eq!(status, 423, "{relay_blocked}");
    assert_eq!(relay_blocked["error"], "lockdown_bypass_blocked");

    // Upload an image during active Lockdown and attach it to a Lockdown Quick Note.
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-image-payload";
    let up = fetch(
        &host,
        OWNER,
        "POST",
        "/upload",
        &[
            ("Content-Type", "image/png"),
            ("X-Session", "lockdown"),
            ("X-File-Name", "sketch.png"),
            ("X-Upload-Source", "lockdown"),
        ],
        png_bytes,
    );
    assert_eq!(up.status, 200, "{}", up.text());
    let up_json: Value = serde_json::from_str(&up.text()).unwrap();
    let upload_id = up_json["upload"]["id"].as_str().unwrap().to_string();
    let upload_url = up_json["upload"]["url"].as_str().unwrap().to_string();

    // Uploads library is readable while locked.
    let uploads_list = host.get("/uploads");
    assert!(
        uploads_list["uploads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["id"] == upload_id),
        "{uploads_list}"
    );

    // Create a Lockdown Note with the uploaded image attached.
    let (status, note_res) = host.ask(
        "POST",
        "/lockdown/notes",
        Some(&json!({
            "text": "Sketch from whiteboard",
            "attachments": [{
                "upload_id": upload_id,
                "filename": "sketch.png",
                "url": upload_url,
                "mime_type": "image/png",
                "kind": "image",
                "size_bytes": png_bytes.len()
            }]
        })),
    );
    assert_eq!(status, 201, "{note_res}");
    assert_eq!(note_res["note"]["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(note_res["note"]["attachments"][0]["upload_id"], upload_id);

    // Delete custom preset works; deleting built-in Full Lockdown fails with 400.
    let (status, _) = host.ask("DELETE", &format!("/lockdown/presets/{preset_id}"), None);
    assert_eq!(status, 200);
    let (status, _) = host.ask("DELETE", "/lockdown/presets/lkp-full", None);
    assert_eq!(status, 400);
}

#[test]
fn lockdown_device_only_scope_locks_only_calling_device_and_keeps_other_devices_unlocked() {
    let place = Place::new("lockdown-device-scope");
    let host = place.start_with_token(OWNER);

    // Feature advertised in /server-info.
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["lockdown_device_scope"], 293);

    let (phone_a_token, phone_a_id) = pair(&host, "Peter iPhone", "full");
    let (phone_b_token, phone_b_id) = pair(&host, "Peter iPad", "full");
    let writer = host.new_agent("Writer");
    let blocked_agent = host.new_agent("NeonFixer");
    let events = host.listen_at(&format!("/events?token={OWNER}"));
    wait_for("event stream open", || {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|ev| ev["type"] == "agent-roster")
    });

    // Owner token without explicit device_id is rejected with 400.
    let (status, missing_id) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 1800, "device_only": true })),
    );
    assert_eq!(status, 400, "{missing_id}");

    // Paired device A cannot lock paired device B (403 Forbidden).
    let (status, cross_lock) = host.ask_as(
        &phone_a_token,
        "POST",
        "/lockdown/start",
        Some(&json!({
            "duration_seconds": 1800,
            "device_only": true,
            "device_id": phone_b_id
        })),
    );
    assert_eq!(status, 403, "{cross_lock}");

    // Paired device A starts device-only Lockdown with `writer` whitelisted.
    let (status, started) = host.ask_as(
        &phone_a_token,
        "POST",
        "/lockdown/start",
        Some(&json!({
            "duration_seconds": 1800,
            "device_only": true,
            "allowed_sessions": [writer],
            "label": "Phone Focus"
        })),
    );
    assert_eq!(status, 200, "{started}");
    assert_eq!(started["active"], true);
    assert_eq!(started["scope"], "device");
    assert_eq!(started["locked_device_id"], phone_a_id);
    assert_eq!(started["locked_device_name"], "Peter iPhone");
    assert_eq!(started["active_for_caller"], true);

    // Shared `lockdown-changed` SSE carries scope + locked device metadata (no per-caller active_for_caller).
    wait_for("device-scoped lockdown-changed SSE event", || {
        events.lock().unwrap().iter().any(|ev| {
            ev["type"] == "lockdown-changed"
                && ev["active"] == true
                && ev["scope"] == "device"
                && ev["locked_device_id"] == phone_a_id
                && ev["locked_device_name"] == "Peter iPhone"
                && ev.get("active_for_caller").is_none()
        })
    });

    // Phone A sees active_for_caller == true across /lockdown, /status, /server-info, /agents/snapshot.
    let (_, a_lockdown) = host.ask_as(&phone_a_token, "GET", "/lockdown", None);
    assert_eq!(a_lockdown["active"], true);
    assert_eq!(a_lockdown["active_for_caller"], true);
    let (_, a_status) = host.ask_as(&phone_a_token, "GET", "/status", None);
    assert_eq!(a_status["lockdown"]["active_for_caller"], true);
    let (_, a_info) = host.ask_as(&phone_a_token, "GET", "/server-info", None);
    assert_eq!(a_info["lockdown"]["active_for_caller"], true);
    let (_, a_snap) = host.ask_as(&phone_a_token, "GET", "/agents/snapshot", None);
    assert_eq!(a_snap["lockdown"]["active_for_caller"], true);

    // Phone B and Desktop (owner token) see active == true, scope == "device", active_for_caller == false!
    let (_, b_lockdown) = host.ask_as(&phone_b_token, "GET", "/lockdown", None);
    assert_eq!(b_lockdown["active"], true);
    assert_eq!(b_lockdown["scope"], "device");
    assert_eq!(b_lockdown["locked_device_id"], phone_a_id);
    assert_eq!(b_lockdown["locked_device_name"], "Peter iPhone");
    assert_eq!(b_lockdown["active_for_caller"], false);
    let (_, b_snap) = host.ask_as(&phone_b_token, "GET", "/agents/snapshot", None);
    assert_eq!(b_snap["lockdown"]["active_for_caller"], false);
    let desktop_lockdown = host.get("/lockdown");
    assert_eq!(desktop_lockdown["active"], true);
    assert_eq!(desktop_lockdown["active_for_caller"], false);
    assert_eq!(host.get("/status")["lockdown"]["active_for_caller"], false);
    assert_eq!(
        host.get("/agents/snapshot")["lockdown"]["active_for_caller"],
        false
    );

    // Phone A is blocked from messaging non-whitelisted agent (423 Locked).
    let (status, a_denied) = host.ask_as(
        &phone_a_token,
        "POST",
        "/send",
        Some(&json!({ "session": blocked_agent, "text": "sneak past lockdown" })),
    );
    assert_eq!(status, 423, "{a_denied}");
    assert_eq!(a_denied["error"], "lockdown_active");
    assert_eq!(a_denied["scope"], "device");

    // Phone A still CANNOT cancel or drop its own device lock.
    let initial_until = started["until_ms"].as_i64().unwrap();
    let (status, a_cancel) = host.ask_as(&phone_a_token, "POST", "/lockdown/cancel", None);
    assert_eq!(status, 403, "{a_cancel}");
    let (status, a_drop_scope) = host.ask_as(
        &phone_a_token,
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 3600, "scope": "all_devices" })),
    );
    assert_eq!(status, 409, "{a_drop_scope}");
    assert_eq!(a_drop_scope["error"], "cannot_modify_active_scope");

    // Phone B MUST NOT be able to start or lengthen Phone A's active device-scoped lock
    // regardless of whether scope is omitted, "device", or "all_devices" (on /start or /activate).
    for (path, payload) in [
        ("/lockdown/start", json!({ "duration_seconds": 7200 })),
        ("/lockdown/activate", json!({ "duration_seconds": 7200 })),
        (
            "/lockdown/start",
            json!({ "duration_seconds": 7200, "scope": "device" }),
        ),
        (
            "/lockdown/start",
            json!({ "duration_seconds": 7200, "scope": "all_devices" }),
        ),
    ] {
        let (status, body) = host.ask_as(&phone_b_token, "POST", path, Some(&payload));
        assert_eq!(status, 409, "Phone B {path} {payload}: {body}");
        assert_eq!(body["error"], "cannot_modify_active_scope");
    }

    // Owner token without explicit matching device_id is also refused with 409.
    let (status, owner_omitted) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 7200 })),
    );
    assert_eq!(status, 409, "{owner_omitted}");
    assert_eq!(owner_omitted["error"], "cannot_modify_active_scope");

    // Verify Phone A's until_ms was completely unchanged by all refused calls.
    let (_, a_unchanged) = host.ask_as(&phone_a_token, "GET", "/lockdown", None);
    assert_eq!(a_unchanged["until_ms"], initial_until);
    assert_eq!(a_unchanged["locked_device_id"], phone_a_id);

    // Phone A CAN extend its own device-scoped lock (even omitting scope).
    let (status, a_extended) = host.ask_as(
        &phone_a_token,
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 3600 })),
    );
    assert_eq!(status, 200, "{a_extended}");
    let extended_until = a_extended["until_ms"].as_i64().unwrap();
    assert!(extended_until > initial_until);
    assert_eq!(a_extended["scope"], "device");
    assert_eq!(a_extended["locked_device_id"], phone_a_id);

    // Owner token WITH explicit matching device_id CAN extend Phone A's device-scoped lock.
    let (status, owner_extended) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({
            "duration_seconds": 5400,
            "scope": "device",
            "device_id": phone_a_id
        })),
    );
    assert_eq!(status, 200, "{owner_extended}");
    assert!(owner_extended["until_ms"].as_i64().unwrap() > extended_until);
    assert_eq!(owner_extended["locked_device_id"], phone_a_id);

    // Phone A CAN still use Quick Notes while locked.
    let (status, a_note) = host.ask_as(
        &phone_a_token,
        "POST",
        "/lockdown/notes",
        Some(&json!({ "text": "Idea captured on locked phone" })),
    );
    assert_eq!(status, 201, "{a_note}");

    // Phone B (unlocked device) CAN send to the non-whitelisted agent!
    let (status, b_sent) = host.ask_as(
        &phone_b_token,
        "POST",
        "/send",
        Some(&json!({ "session": blocked_agent, "text": "hello from unlocked iPad" })),
    );
    assert!(
        status == 200 || status == 202,
        "expected unlocked phone B send to succeed, got {status}: {b_sent}"
    );

    // Desktop (owner token) CAN also send to the non-whitelisted agent!
    let (status, desktop_sent) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": blocked_agent, "text": "hello from unlocked Desktop" })),
    );
    assert!(
        status == 200 || status == 202,
        "expected unlocked Desktop send to succeed, got {status}: {desktop_sent}"
    );
}

#[test]
fn lockdown_allowed_chat_loads_sends_and_takes_attachments_while_blocked_chat_stays_closed() {
    let place = Place::new("lockdown-allowed-chat");
    let host = place.start_with_token(OWNER);
    let writer = host.new_agent("Writer");
    let blocked_agent = host.new_agent("NeonFixer");

    let (status, activated) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_minutes": 30, "allowed_sessions": [writer] })),
    );
    assert_eq!(status, 200, "{activated}");
    assert_eq!(activated["allowed_sessions"], json!([writer]));

    // What an app reads to open the allowed chat stays readable while locked.
    let snapshot = host.get("/agents/snapshot");
    assert_eq!(snapshot["lockdown"]["active"], true);
    assert_eq!(snapshot["lockdown"]["allowed_sessions"], json!([writer]));
    assert!(
        snapshot["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["session"] == writer.as_str()),
        "{snapshot}"
    );
    let (status, log) = host.ask("GET", &format!("/log?session={writer}"), None);
    assert_eq!(status, 200, "{log}");

    // An attachment uploaded into the allowed chat, then sent with the message.
    let png_bytes = b"\x89PNG\r\n\x1a\nallowed-chat-image";
    let up = fetch(
        &host,
        OWNER,
        "POST",
        "/upload",
        &[
            ("Content-Type", "image/png"),
            ("X-Session", writer.as_str()),
            ("X-File-Name", "page.png"),
        ],
        png_bytes,
    );
    assert_eq!(up.status, 200, "{}", up.text());
    let up_json: Value = serde_json::from_str(&up.text()).unwrap();
    let upload_url = up_json["upload"]["url"].as_str().unwrap().to_string();
    let text = format!("look at this page {upload_url}");
    let (status, sent) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": writer, "text": text, "client_msg_id": "lockdown-attach-1" })),
    );
    assert!(
        status == 200 || status == 202,
        "allowed send {status}: {sent}"
    );
    wait_for("allowed chat reply with attachment", || {
        let log = host.get(&format!("/log?session={writer}"));
        let turns = log["turns"].as_array().cloned().unwrap_or_default();
        turns.iter().any(|t| {
            t["role"] == "user" && t["text"].as_str().is_some_and(|s| s.contains(&upload_url))
        }) && turns.iter().any(|t| t["role"] == "assistant")
    });

    // The same attachment cannot reach an agent the lock does not allow.
    let (status, denied) = host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": blocked_agent, "text": text })),
    );
    assert_eq!(status, 423, "{denied}");
    assert_eq!(denied["error"], "lockdown_active");
    let blocked_log = host.get(&format!("/log?session={blocked_agent}"));
    assert!(
        !blocked_log["turns"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .any(|t| t["text"].as_str().is_some_and(|s| s.contains(&upload_url))),
        "{blocked_log}"
    );
}
