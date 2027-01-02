//! What was once the owner's alone and an agent now does in its own name (feature
//! `agent_expanded_capabilities`): end a Lockdown and plan it, pair and revoke devices, change the
//! modules, clear the proactive audit, name peers, answer a question for the user. Each needs a
//! verified turn, is written in the Host's log under the agent, and is refused where an
//! organization manages the Host. A private agent stays closed throughout.

use super::agent_capabilities::{Scene, scene, scene_with};
use super::*;

pub(super) fn logged(at: &Scene, what: &str) {
    let line = format!("clarp-host: agent request: {what} (agent:{})", at.open);
    wait_for(&line, || at.host.heard.lock().unwrap().contains(&line));
}

/// Without the proof of a turn the route is closed to an agent's token.
pub(super) fn needs_a_turn(at: &Scene, method: &str, path: &str, body: &Value) {
    let (status, refused) = at.from("", method, path, body);
    assert_eq!(status, 403, "{method} {path}: {refused}");
    assert_eq!(refused["error"], "verified_turn_required", "{path}");
}

#[test]
fn an_agent_ends_a_lockdown_that_the_owners_apps_cannot() {
    let place = Place::new("agent-ends-lockdown");
    let at = scene(&place);
    let unlock = ["pod-admin", "lockdown", "unlock"];
    let (code, _, err) = at.tool(&place, &unlock);
    assert_ne!(code, 0, "nothing is locked");
    assert!(err.contains("409"), "{err}");

    let start = ["pod-admin", "lockdown", "start", "--minutes", "30"];
    for (method, path) in [
        ("DELETE", "/lockdown"),
        ("POST", "/lockdown/cancel"),
        ("POST", "/lockdown/stop"),
        ("POST", "/lockdown/unlock"),
    ] {
        at.said(&place, &start);
        let (status, refused) = at.host.ask(method, path, None);
        assert_eq!(status, 403, "{refused}");
        assert_eq!(refused["error"], "lockdown_cannot_be_cancelled");
        needs_a_turn(&at, method, path, &json!({}));
        assert_eq!(at.host.get("/lockdown")["active"], true);
        let ended = at.done(method, path, &json!({}));
        assert_eq!(ended["active"], false, "{ended}");
        assert_eq!(ended["ended_by"], format!("agent:{}", at.open));
        assert_eq!(at.host.get("/lockdown")["active"], false);
    }
    logged(&at, "end the lockdown");
    at.said(&place, &start);
    assert_eq!(at.said(&place, &unlock)["active"], false);
    let (status, sent) = at.host.ask(
        "POST",
        "/send",
        Some(&json!({ "session": at.open, "text": "after the lock" })),
    );
    assert!((200..300).contains(&status), "{sent}");
}

#[test]
fn an_agent_plans_lockdowns_and_deletes_a_note() {
    let place = Place::new("agent-plans-lockdown");
    let at = scene(&place);
    let lock = |args: &[&str]| {
        let mut line = vec!["pod-admin", "lockdown"];
        line.extend(args);
        at.said(&place, &line)
    };
    let made = lock(&["preset-add", "--name", "Writing", "--allow", &at.open]);
    let preset = made["preset"]["id"].as_str().unwrap();
    lock(&["preset-edit", preset, "--minutes", "90"]);
    let shown = |id: &str| {
        let listed = lock(&["presets"]);
        let mut rows = listed["presets"].as_array().unwrap().clone().into_iter();
        rows.find(|row| row["id"] == id)
    };
    let row = shown(preset).unwrap();
    assert_eq!(row["default_duration_mins"], 90, "{row}");
    assert_eq!(row["allowed_sessions"], json!([at.open]));
    lock(&["preset-delete", preset]);
    assert!(shown(preset).is_none());

    // Off, so that the time of day the test runs at starts nothing.
    let made = lock(&[
        "schedule-add",
        "--name",
        "Night",
        "--days",
        "1,2,3",
        "--start",
        "22:00",
        "--end",
        "23:00",
        "--disable",
    ]);
    let schedule = made["schedule"]["id"].as_str().unwrap();
    let edited = lock(&["schedule-edit", schedule, "--end", "23:30"]);
    assert_eq!(edited["schedule"]["end_time"], "23:30");
    assert_eq!(edited["schedule"]["days"], json!([1, 2, 3]));
    lock(&["schedule-delete", schedule]);
    assert_eq!(lock(&["status"])["schedules"], json!([]));

    let note = lock(&["note-add", "call Kari"]);
    let id = note["note"]["id"].as_str().unwrap();
    needs_a_turn(&at, "DELETE", &format!("/lockdown/notes/{id}"), &json!({}));
    lock(&["note-delete", id]);
    assert_eq!(lock(&["notes"])["notes"], json!([]));
    logged(&at, "delete lockdown note");
}

#[test]
fn a_device_an_agent_pairs_says_which_agent_and_is_revoked_by_one() {
    let place = Place::new("agent-pairs");
    let at = scene(&place);
    let by = format!("agent:{}", at.open);
    let made = at.said(
        &place,
        &[
            "pod-admin",
            "pair",
            "create",
            "--json",
            "--name",
            "Tablet",
            "--url",
            "https://host.example",
        ],
    );
    assert_eq!(made["issued_by"], by, "{made}");
    let link = url::Url::parse(made["uri"].as_str().unwrap()).unwrap();
    let (_, code) = link.query_pairs().find(|(key, _)| key == "code").unwrap();
    let handed_in = json!({ "code": code, "device_name": "" });
    let (status, paired) = at
        .host
        .ask_as("", "POST", "/pairing/exchange", Some(&handed_in));
    assert_eq!(status, 201, "{paired}");
    let id = paired["device"]["device_id"].as_str().unwrap();
    let (phone, _) = pair(&at.host, "Phone", "full");

    let listed = at.said(&place, &["pod-admin", "pair", "list"]);
    let rows = listed["devices"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|row| row["name"] == name).unwrap();
    assert_eq!(row("Tablet")["issued_by"], by);
    assert!(row("Phone").get("issued_by").is_none(), "{listed}");
    // The device an agent paired has no say of the owner's over the modules.
    let device = paired["device"]["token"].as_str().unwrap();
    let report = json!({"device_id":"test-control","name":"Test","platform":"ios","settings":{},"supported_actions":["agent.prompt"]});
    assert_eq!(
        at.host
            .ask_as(&phone, "POST", "/client-control/state", Some(&report))
            .0,
        200
    );
    assert_eq!(
        at.host
            .ask_as(device, "POST", "/client-control/state", Some(&report))
            .0,
        403
    );
    let simulator = json!({"device_id":"simulator","name":"Simulator","platform":"ios","settings":{},"commands":[],"supported_actions":["agent.prompt"]});
    let (status, saved) = at
        .host
        .ask_as(device, "POST", "/client-control/state", Some(&simulator));
    assert_eq!(status, 200, "{saved}");
    let mut delta = simulator.clone();
    delta.as_object_mut().unwrap().remove("commands");
    delta["catalog_revision"] = saved["catalog_revision"].clone();
    assert_eq!(
        at.host
            .ask_as(device, "POST", "/client-control/state/delta", Some(&delta))
            .0,
        200
    );
    let sent=at.host.post("/client-control/commands",json!({"target":"simulator","action":"agent.prompt","params":{"session":at.open,"prompt":"Try it"}}));
    let queued = at
        .host
        .ask_as(
            device,
            "GET",
            "/client-control/devices/simulator/pending",
            None,
        )
        .1;
    let cmd = sent["commands"][0]["command_id"].as_str().unwrap();
    assert_eq!(queued["commands"][0]["command_id"], cmd);
    let path = format!("/client-control/commands/{cmd}/receipt");
    assert_eq!(
        at.host
            .ask_as(
                device,
                "POST",
                &path,
                Some(&json!({"device_id":"simulator","status":"applied"}))
            )
            .0,
        200
    );
    let card = at
        .host
        .ask(
            "POST",
            "/decisions",
            Some(&json!({"session":at.open,"question":"OK?"})),
        )
        .1;
    let decision = card["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let (status, reason) = at.host.ask_as(
        device,
        "POST",
        &format!("/decisions/{decision}/resolve"),
        Some(&json!({"choice":"accepted","expected_revision":1})),
    );
    assert_eq!(status, 200, "{reason}");
    assert_eq!(reason["artifact"]["decision"]["resolved_by"], "user");
    let (status, next) = at.host.ask(
        "POST",
        "/decisions",
        Some(&json!({"session":at.open,"question":"Another?"})),
    );
    assert_eq!(status, 201, "{next}");
    let decision = next["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let message = json!({"session":at.open,"text":"Try it","client_msg_id":"from-sim"});
    assert_eq!(
        at.host.ask_as(device, "POST", "/send", Some(&message)).0,
        200
    );
    wait_for("simulator message", || {
        at.host
            .turns(&at.open)
            .iter()
            .any(|r| r["id"] == "u-from-sim" && r["origin"] == "user")
    });
    let yes = json!({"choice":"accepted","expected_revision":1,"on_behalf_session":at.open,"reason":"Try it"});
    assert_eq!(
        at.ask("POST", &format!("/decisions/{decision}/resolve"), &yes)
            .0,
        403
    );
    let command = json!({"target":"test-control","action":"agent.prompt","params":{"session":at.open,"prompt":"sent by the app"}});
    let (code, sent) = at
        .host
        .ask_as(device, "POST", "/client-control/commands", Some(&command));
    assert_eq!(code, 200, "{sent}");
    let cmd = sent["commands"][0]["command_id"].as_str().unwrap();
    let receipt = format!("/client-control/commands/{cmd}/receipt");
    let ack = json!({"device_id":"test-control","status":"applied"});
    assert_eq!(at.host.ask_as(device, "POST", &receipt, Some(&ack)).0, 403);
    assert_eq!(
        at.host
            .ask_as(
                &phone,
                "GET",
                "/client-control/devices/test-control/pending",
                None
            )
            .0,
        200
    );
    assert_eq!(at.host.ask_as(&phone, "POST", &receipt, Some(&ack)).0, 200);
    let enable = "/modules/stories/enable";
    assert_eq!(at.host.ask_as(device, "POST", enable, None).0, 403);
    assert_eq!(at.host.ask_as(&phone, "POST", enable, None).0, 200);

    let (code, _, _) = at.tool(&place, &["pod-admin", "pair", "revoke", id]);
    assert_eq!(code, 0);
    assert_eq!(at.host.ask_as(device, "GET", "/server-info", None).0, 401);
    logged(&at, "pod-admin pair create");
    logged(&at, "pod-admin pair revoke");
}

#[test]
fn an_agent_changes_the_modules_and_clears_the_audit() {
    let place = Place::new("agent-modules");
    let at = scene(&place);
    needs_a_turn(&at, "POST", "/modules/stories/disable", &json!({}));
    let desired = |id: &str| at.host.get(&format!("/modules/{id}"))["desired_enabled"].clone();
    at.said(&place, &["pod-admin", "modules", "disable", "stories"]);
    assert_eq!(desired("stories"), false);
    at.said(&place, &["pod-admin", "modules", "enable", "stories"]);
    assert_eq!(desired("stories"), true);
    logged(&at, "disable module stories");

    let keeper = "/modules/goals/janitors/goal_keeper";
    let change = json!({ "interval_seconds": 45 });
    needs_a_turn(&at, "PUT", keeper, &change);
    let config = || at.host.get("/modules/goals")["janitors"][0]["current_config"].clone();
    let line = ["pod-admin", "modules", "janitor", "goals", "goal_keeper"];
    let mut set = line.to_vec();
    set.extend(["--set", r#"{"interval_seconds": 45}"#]);
    at.said(&place, &set);
    assert_eq!(config()["interval_seconds"], 45);
    let mut reset = line.to_vec();
    reset.push("--reset");
    at.said(&place, &reset);
    assert_eq!(config()["interval_seconds"], 15);

    needs_a_turn(&at, "DELETE", "/proactive-audit", &json!({}));
    let cleared = at.said(&place, &["pod-admin", "proactive", "audit", "--clear"]);
    assert_eq!(cleared["ok"], true);
    logged(&at, "DELETE /proactive-audit");
}

#[test]
fn an_agent_answers_for_the_user_in_its_own_name_only() {
    let place = Place::new("agent-answers");
    let at = scene(&place);
    let other = at.host.new_agent("Asker");
    let ask = |session: &str| {
        let asked = json!({ "session": session, "question": "Should we ship?" });
        let (status, asked) = at.host.ask("POST", "/decisions", Some(&asked));
        assert_eq!(status, 201, "{asked}");
        asked["artifact"].clone()
    };
    let id = |card: &Value| card["decision"]["decision_id"].as_str().unwrap().to_owned();
    let card = ask(&other);
    let route = format!("/decisions/{}/resolve", id(&card));
    let yes = |acting: &str| json!({ "choice": "accepted", "expected_revision": 1, "on_behalf_session": acting });
    // Not without a turn, not without saying for whom, not in another agent's name.
    let (status, refused) = at.from("", "POST", &route, &yes(&at.open));
    assert_eq!(status, 403, "{refused}");
    let unsaid = json!({ "choice": "accepted", "expected_revision": 1 });
    assert_eq!(at.ask("POST", &route, &unsaid).0, 403);
    assert_eq!(at.ask("POST", &route, &yes(&other)).0, 403);
    assert_eq!(at.host.get("/attention")["count"], 1);

    let decision_id = id(&card);
    let line = ["pod-admin", "decision", "answer", &decision_id];
    let mut accept = line.to_vec();
    accept.extend(["--revision", "1", "--accept"]);
    assert_ne!(at.tool(&place, &accept).0, 0);
    at.host.send(&at.open, "Ship it", "shipping-answer");
    wait_for("authorization in the answering chat", || {
        at.host.state(&at.open) == "done"
    });
    accept.extend(["--reason", "ship it"]);
    let done = at.said(&place, &accept);
    let decision = &done["artifact"]["decision"];
    assert_eq!(decision["status"], "accepted", "{done}");
    assert_eq!(decision["resolved_by"], format!("agent:{}", at.open));
    assert_eq!(at.host.get("/attention")["count"], 0);

    // A private agent's question is no more answered than read.
    let (private, _) = at.private(&place);
    let card = ask(&private);
    let route = format!("/decisions/{}/resolve", id(&card));
    let (status, refused) = at.ask("POST", &route, &yes(&at.open));
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "bound_conversation");

    // Nor does an agent say yes, for the owner, to being let in.
    let let_in = json!({ "session": private, "add_readers": [at.open] });
    let (status, asked) = at.ask("POST", "/agent-provider", &let_in);
    assert!((200..300).contains(&status), "{asked}");
    let inbox = at.host.get("/attention");
    let card = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["session"] == at.open)
        .unwrap_or_else(|| panic!("no card: {inbox}"));
    let route = format!(
        "/decisions/{}/resolve",
        card["decision_id"].as_str().unwrap()
    );
    let (status, refused) = at.ask("POST", &route, &yes(&at.open));
    assert_eq!(status, 403, "{refused}");
    let mut quoted = yes(&at.open);
    quoted["reason"] = json!("yes");
    assert_eq!(at.ask("POST", &route, &quoted).0, 403);
    assert_eq!(refused["error"], "owner_only");
    assert_eq!(
        at.ask("GET", &format!("/log?session={private}"), &json!({}))
            .0,
        403
    );
}

#[test]
fn the_rest_of_the_owners_routes_take_an_agents_turn() {
    let place = Place::new("agent-owner-routes");
    let at = scene(&place);
    let said = |args: &[&str]| {
        let mut line = vec!["pod-admin"];
        line.extend(args);
        at.said(&place, &line)
    };
    for path in [
        "/peers/snapshot",
        "/audio-central/status",
        "/local-bridge/status",
        "/host/activity",
        "/oracle/v2/capability",
    ] {
        needs_a_turn(&at, "GET", path, &Value::Null);
        at.done("GET", path, &Value::Null);
    }
    let there = "http://127.0.0.1:9";
    said(&["peers", "add", "laptop", there, "--token", "a-token"]);
    let listed = said(&["peers", "list"]);
    assert_eq!(listed[0]["name"], "laptop", "{listed}");
    let (code, out, err) = at.tool(&place, &["pod-admin", "peers", "remove", "laptop"]);
    assert_eq!(code, 0, "{out}{err}");
    logged(&at, r#"add peer "laptop""#);
    logged(&at, r#"remove peer "laptop""#);
    assert_eq!(said(&["peers", "list"]), json!([]));
    said(&["peers", "snapshot"]);
    said(&["audio-central", "status"]);
    said(&["bridge", "status"]);
    said(&["bridge", "disconnect"]);
    assert_eq!(said(&["host-activity"])["active_turns"], 0);
    // What is wrong with the request is said now, and not that an agent asks.
    let key = json!({ "api_key": "short" });
    needs_a_turn(&at, "PUT", "/oracle/muse-key", &key);
    assert_eq!(at.ask("PUT", "/oracle/muse-key", &key).0, 400);
    let action = json!({ "id": "line", "type": "http_post", "title": "Line", "url": "http://a.b" });
    needs_a_turn(&at, "POST", "/controller-actions", &action);
    assert_eq!(at.ask("POST", "/controller-actions", &action).0, 400);

    // The approvals of a connector: read by the owner, and by an agent in its own name.
    let approvals = "/connectors/notes/approvals";
    let (owner, _) = at.host.ask("GET", approvals, None);
    assert_eq!(at.ask("GET", approvals, &Value::Null).0, owner);
    assert_ne!(owner, 403);

    // Its write approvals and its trusted read list, which the log puts to the agent.
    let notes = |trusted: &[&str]| json!({ "id": "notes", "url": "https://notes.example/mcp", "read_only_tools": trusted });
    let shown = || at.host.get("/connectors/notes");
    at.done("PUT", "/connectors/notes", &notes(&["read"]));
    let off = json!({ "require_approval_for_writes": false });
    let policy = "/connectors/notes/policy";
    assert_eq!(at.from("", "POST", policy, &off).0, 403);
    at.done("POST", policy, &off);
    assert_eq!(shown()["require_approval_for_writes"], false);
    let catalog = json!({ "connectors": [notes(&["read", "write"])] });
    at.done("POST", "/connectors/apply", &catalog);
    assert_eq!(shown()["read_only_tools"], json!(["read", "write"]));
    at.done("DELETE", "/connectors/notes", &json!({}));
    for what in [
        "PUT /connectors/notes",
        "POST /connectors/notes/policy",
        "POST /connectors/apply",
        "DELETE /connectors/notes",
    ] {
        logged(&at, what);
    }

    // A file where an agent works, and never where a private one does.
    let file = |session: &str| json!({ "session": session, "path": "agents-note.txt", "content": "kept", "create": true });
    needs_a_turn(&at, "POST", "/agent-file", &file(&at.open));
    at.done("POST", "/agent-file", &file(&at.open));

    // The id a file keeps when it comes from another Host.
    let moved = |turn: &str| {
        let mut said = vec![
            ("x-session", at.open.as_str()),
            ("x-asset-id", "asset_moved"),
        ];
        said.extend([("x-file-name", "note.png"), ("content-type", "image/png")]);
        if !turn.is_empty() {
            said.push(("x-clarp-turn", turn));
        }
        let answered = fetch(
            &at.host,
            &at.tools,
            "POST",
            "/media",
            &said,
            b"\x89PNG\r\n\x1a\nmoved",
        );
        (answered.status, answered.text())
    };
    assert_eq!(moved("").0, 403);
    let (status, kept) = moved(&at.turn);
    assert_eq!(status, 200, "{kept}");
    assert!(kept.contains("asset_moved"), "{kept}");
    logged(&at, "name a file's id");

    let backup = place.root.join("a-backup");
    let create = ["pod-admin", "backup", "create", backup.to_str().unwrap()];
    let (code, out, err) = at.tool(&place, &create);
    assert_eq!(code, 0, "{out}{err}");
    let (private, _) = at.private(&place);
    assert_eq!(at.ask("POST", "/agent-file", &file(&private)).0, 403);
    let second = place.root.join("another-backup");
    let create = ["pod-admin", "backup", "create", second.to_str().unwrap()];
    let (code, _, err) = at.tool(&place, &create);
    assert_eq!(code, 1);
    assert!(err.contains("private agent"), "{err}");
    assert!(!second.exists());
    logged(&at, "GET /host/activity");
}

#[test]
fn playback_an_agent_reports_is_kept_under_its_name() {
    let place = Place::new("agent-playback");
    let at = scene(&place);
    super::audio_playback_progress::published(&at.host, &at.open);
    let progress = "/artifacts/book/playback-progress";
    needs_a_turn(&at, "PUT", progress, &json!({ "position_sec": 5 }));
    let set = r#"{"position_sec": 90}"#;
    at.said(
        &place,
        &["pod-admin", "playback-report", "--set", set, "book"],
    );
    assert_eq!(
        at.host.get(progress)["playback_progress"]["position_sec"],
        90.0
    );

    let now = now_ms();
    let stretch = json!({ "sessions": [{
        "session_id": "one", "started_at_ms": now - 60_000, "ended_at_ms": now,
        "position_start_ms": 0, "position_end_ms": 60_000, "listened_ms": 60_000,
    }] });
    at.done("PUT", "/artifacts/book/playback-history", &stretch);
    let kept = at.host.get("/artifacts/playback-history");
    assert_eq!(
        kept["sessions"][0]["device_id"],
        format!("agent:{}", at.open),
        "{kept}"
    );
}

#[test]
fn where_an_organization_manages_the_host_its_owner_routes_stay_closed_to_agents() {
    let place = Place::new("agent-managed-host");
    let at = scene_with(&place, &[("POD_HOST_MODE", "managed")]);
    let minutes = json!({ "duration_minutes": 5 });
    assert_eq!(
        at.host.ask("POST", "/lockdown/start", Some(&minutes)).0,
        200
    );
    for (method, path) in [
        ("POST", "/lockdown/unlock"),
        ("POST", "/modules/stories/disable"),
        ("DELETE", "/proactive-audit"),
        ("GET", "/peers/snapshot"),
        ("GET", "/host/activity"),
    ] {
        let (status, refused) = at.ask(method, path, &json!({}));
        assert_eq!(status, 403, "{method} {path}: {refused}");
        assert_eq!(refused["error"], "organization_managed", "{path}");
    }
    assert_eq!(at.host.get("/lockdown")["active"], true);
    let (code, _, err) = at.tool(&place, &["pod-admin", "pair", "create", "--json"]);
    assert_eq!(code, 1);
    assert!(err.contains("organization_managed"), "{err}");
    let asked = json!({ "session": at.open, "question": "Should we ship?" });
    let (_, asked) = at.host.ask("POST", "/decisions", Some(&asked));
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let yes = json!({ "choice": "accepted", "expected_revision": 1, "on_behalf_session": at.open });
    let (status, refused) = at.ask("POST", &format!("/decisions/{id}/resolve"), &yes);
    assert_eq!(status, 403, "{refused}");
}
