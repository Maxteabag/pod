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
fn a_command_and_the_same_http_change_require_the_same_personal_turn() {
    let place = Place::new("personal-http");
    let at = scene(&place);
    for (method, route) in [
        ("POST", "/hotseat/switch"),
        ("POST", "/hotseat/resume"),
        ("POST", "/hotseat/switching"),
        ("POST", "/heartbeat/settings"),
        ("POST", "/agent-heartbeat"),
        ("POST", "/send-settings"),
        ("POST", "/tts/providers"),
        ("POST", "/managed-skills"),
        ("POST", "/vocab/packs"),
        ("POST", "/vocab/terms"),
        ("POST", "/vocab/assign"),
        ("PATCH", "/janitors/defaults"),
        ("GET", "/turn-queue?session=open"),
        ("POST", "/turn-queue/resume"),
        ("POST", "/turn-queue/nonexistent/send"),
        ("DELETE", "/turn-queue/nonexistent"),
        ("PUT", "/turn-queue/nonexistent"),
        ("POST", "/turn-queue/nonexistent/steer"),
        ("POST", "/turn-queue/nonexistent/take-over"),
    ] {
        assert_eq!(
            at.from("", method, route, &json!({})).0,
            403,
            "{method} {route}"
        );
    }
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
