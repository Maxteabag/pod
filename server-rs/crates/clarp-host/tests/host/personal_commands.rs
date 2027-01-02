use super::*;

#[test]
fn the_profile_commands_edit_one_agent_and_leave_a_private_agent_alone() {
    let place = Place::new("profile-commands");
    let at = scene(&place);
    let target = at.host.new_agent("Guide");
    let say = |args: &[&str]| at.said(&place, &[&["pod-admin"][..], args].concat());
    say(&["agent", "personality", &target, "Use short sentences."]);
    assert_eq!(
        say(&["agent", "profile", &target])["personality"],
        "Use short sentences."
    );
    assert_eq!(say(&["voice", "providers"]), at.host.get("/tts/providers"));
    assert_eq!(
        say(&["agent", "voice", &target, "cartesia", "example-voice"])["ok"],
        true
    );
    assert_eq!(say(&["actions"])["actions"][0]["action"], "agent voice");
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(
            &place,
            &["pod-admin", "agent", "personality", &private, "Other"]
        )
        .0,
        0
    );
}

#[test]
fn vocabulary_commands_assign_a_profile_to_the_requested_readable_agent() {
    let place = Place::new("dictation-commands");
    let at = scene(&place);
    let target = at.host.new_agent("Guide");
    let vocab = |args: &[&str]| at.said(&place, &[&["pod-admin", "vocab"][..], args].concat());
    let pack = vocab(&["new-pack", "Locations"]);
    let pk = pack["pack_id"].as_str().unwrap();
    vocab(&["add", pk, "Wrenfield"]);
    assert_eq!(vocab(&["terms", pk])["terms"][0]["text"], "Wrenfield");
    let profile = vocab(&["new-profile", "Trips"]);
    let id = profile["profile_id"].as_str().unwrap();
    vocab(&["attach", id, pk, "--position", "2"]);
    vocab(&["assign", &target, id]);
    let actual = vocab(&["profile", id]);
    assert_eq!(
        actual["assignments"][0]["agent_id"],
        agent_id(&at.host, &target)
    );
    assert_eq!(actual["packs"][0]["position"], 2);
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(&place, &["pod-admin", "vocab", "assign", &private, id])
            .0,
        0
    );
    vocab(&["unassign", &target]);
    assert_eq!(vocab(&["assignments"])["assignments"], json!([]));
}

#[test]
fn send_and_check_in_settings_round_trip_without_altering_other_fields() {
    let place = Place::new("settings-commands");
    let at = scene(&place);
    let send = |args: &[&str]| at.said(&place, &[&["pod-admin"][..], args].concat());
    send(&["settings", "send", "after_turn"]);
    assert_eq!(send(&["settings", "send"])["while_busy"], "after_turn");
    let prior = send(&["settings", "heartbeat"]);
    send(&["settings", "heartbeat", "--interval", "600"]);
    let changed = send(&["settings", "heartbeat"]);
    assert_eq!(changed["settings"]["heartbeat_interval_sec"], 600);
    assert_eq!(
        prior["settings"]["heartbeat_backoff_cap_sec"],
        changed["settings"]["heartbeat_backoff_cap_sec"]
    );
    let target = at.host.new_agent("Monitor");
    assert_eq!(
        send(&["agent", "heartbeat", &target, "on"])["heartbeat_enabled"],
        true
    );
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(&place, &["pod-admin", "agent", "heartbeat", &private, "on"])
            .0,
        0
    );
}

#[test]
fn the_named_commands_change_one_default_and_preview_a_trigger_without_saving() {
    let place = Place::new("maintenance-commands");
    let at = scene(&place);
    let run = |args: &[&str]| at.said(&place, &[&["pod-admin"][..], args].concat());
    let prior = run(&["janitor", "defaults"]);
    run(&[
        "janitor",
        "defaults",
        "--json",
        r#"{"fast":{"backend":"codex"}}"#,
    ]);
    let now = run(&["janitor", "defaults"]);
    assert_eq!(now["fast"]["backend"], "codex");
    assert_eq!(now["deep"], prior["deep"]);
    let times = run(&[
        "trigger",
        "preview",
        "30 8 * * 1-5",
        "Europe/London",
        "--count",
        "2",
    ]);
    assert_eq!(times["next_runs"].as_array().unwrap().len(), 2);
    assert_eq!(times["timezone"], "Europe/London");
}

#[test]
fn a_personal_agent_on_a_managed_host_gets_no_personal_command_privileges() {
    let place = Place::new("managed-commands");
    let at = scene_with(&place, &[("POD_HOST_MODE", "managed")]);
    for path in [
        "/send-settings",
        "/hotseat/switch",
        "/transcription-settings",
        "/transcription-providers",
    ] {
        for turn in ["", at.turn.as_str()] {
            assert_eq!(at.from(turn, "POST", path, &json!({})).0, 403, "{path}");
        }
    }
    for line in [
        &["jobs", "list"][..],
        &["actions"],
        &["queue", "list", &at.open],
        &["accounts", "enable-switching"],
        &["agent", "warm", &at.open],
        &["settings", "send", "after_turn"],
        &["vocab", "new-pack", "Names"],
    ] {
        assert_ne!(
            at.tool(&place, &[&["pod-admin"][..], line].concat()).0,
            0,
            "{line:?}"
        );
    }
    assert_eq!(
        at.ask("POST", "/hotseat/switching", &json!({"enabled":true}))
            .0,
        403
    );
    let plan = goal(
        &at.host,
        &place.root,
        &[
            "create",
            &at.open,
            "export",
            "Export",
            "[]",
            r#"{"outcome":"Export","limits":"Local","criteria":["File"]}"#,
        ],
    );
    let id = plan["plan_id"].as_str().unwrap();
    let change = json!({"criterion_id":"criterion-1","reason":"Different destination"});
    assert_eq!(
        at.ask(
            "POST",
            "/task-plan/action",
            &json!({"plan_id":id,"revision":0,"action":"waive","data":change})
        )
        .0,
        403
    );
    assert_ne!(
        at.tool(
            &place,
            &["pod-goal", "act", id, "0", "waive", &change.to_string()]
        )
        .0,
        0
    );
    assert_eq!(goal(&at.host, &place.root, &["get", id])["revision"], 0);
}

#[test]
fn legacy_personal_scripts_keep_their_scope_and_are_named_in_the_history() {
    let place = Place::new("personal-http");
    let at = scene(&place);
    assert_eq!(
        at.from("", "POST", "/hotseat/switching", &json!({"enabled":true}))
            .0,
        403
    );
    let label = "a script or tool without a turn";
    let target = at.host.new_agent("Busy");
    at.host.send(&target, "sleep 60", "start");
    wait_for("working", || at.host.state(&target) == "thinking");
    at.host.send(&target, "first words", "waiting");
    assert_eq!(
        at.from("", "PUT", "/turn-queue/waiting", &json!({"text":"changed"}))
            .0,
        200
    );
    let (status, list) = at.from(
        "",
        "GET",
        &format!("/turn-queue?session={target}"),
        &Value::Null,
    );
    assert_eq!(status, 200);
    let item = &list["items"][0];
    assert_eq!(item["origin"], "agent");
    assert!(
        item["text"]
            .as_str()
            .unwrap()
            .starts_with(&format!("Reworded by {label}"))
    );
    assert_eq!(
        at.from(
            "",
            "POST",
            "/send-settings",
            &json!({"while_busy":"after_turn"})
        )
        .0,
        200
    );
    let history = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(history["actions"][0]["session"], label);
    assert_eq!(history["actions"][1]["session"], label);
    assert!(history["actions"][1]["agent_id"].is_null());
    assert_eq!(history["actions"][1]["item_id"], "waiting");
}

#[test]
fn a_command_and_the_same_http_change_are_recorded_once_per_action() {
    let place = Place::new("personal-history");
    let at = scene(&place);
    let (private, _) = at.private(&place);
    assert_eq!(
        at.ask(
            "POST",
            "/agent-heartbeat",
            &json!({"session":private,"heartbeat_enabled":true})
        )
        .0,
        403
    );
    assert_eq!(
        at.ask(
            "POST",
            "/vocab/assign",
            &json!({"agent_id":agent_id(&at.host,&private),"profile_id":"missing"})
        )
        .0,
        403
    );
    at.done(
        "POST",
        "/send-settings",
        &json!({"while_busy":"after_turn"}),
    );
    at.said(&place, &["pod-admin", "settings", "send", "steer"]);
    let activity = at.said(&place, &["pod-admin", "actions"]);
    let entries = activity["actions"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|e| e["session"] == at.open && e["action"] == "settings send")
    );
}

#[test]
fn a_legacy_http_waiver_keeps_the_script_identity_and_does_not_enable_the_cli() {
    let place = Place::new("script-waiver");
    let at = scene(&place);
    let plan = goal(
        &at.host,
        &place.root,
        &[
            "create",
            &at.open,
            "ship",
            "Ship",
            "[]",
            r#"{"outcome":"Ship","limits":"Local","criteria":["File"]}"#,
        ],
    );
    let id = plan["plan_id"].as_str().unwrap();
    let data = json!({"criterion_id":"criterion-1","reason":"Out of scope","by":"user"});
    assert_ne!(
        tool(
            &at.host,
            &place.root,
            None,
            &["pod-goal", "act", id, "0", "waive", &data.to_string()]
        )
        .0,
        0
    );
    let (code, saved) = at.from(
        "",
        "POST",
        "/task-plan/action",
        &json!({
            "plan_id":id,"revision":0,"action":"waive","data":data
        }),
    );
    assert_eq!(code, 200, "{saved}");
    let waiver = &saved["plan"]["goal"]["criteria"][0]["waived"];
    assert_eq!(waiver["by"], "script");
    assert_eq!(waiver["by_name"], "a script or tool without a turn");
    let actions = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(actions["actions"][0]["session"], waiver["by_name"]);
    let closed = goal(&at.host, &place.root, &["complete", id, "1"]);
    assert_eq!(closed["completion_verified"], false);
    assert!(
        closed["goal"]["continuation"]["reason"]
            .as_str()
            .unwrap()
            .contains("waived by a script or tool without a turn: Out of scope")
    );
}
