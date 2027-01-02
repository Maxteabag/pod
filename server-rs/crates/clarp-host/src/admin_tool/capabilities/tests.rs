use super::*;

fn read(line: &[&str]) -> Result<Ask, String> {
    let argv: Vec<String> = line.iter().map(ToString::to_string).collect();
    let command = commands()
        .find(|command| line.join(" ").starts_with(command))
        .unwrap();
    asked(command, &argv[command.split(' ').count()..], "me", 1_000)
}

#[test]
fn every_command_has_its_usage() {
    for command in commands().chain(GROUPS).chain(org::GROUPS) {
        let (_, usage) = usage_of(command).unwrap_or_else(|| panic!("no usage: {command}"));
        assert!(usage.starts_with(&format!("usage: pod-admin {command}")));
    }
}

#[test]
fn a_name_in_a_path_stays_one_segment() {
    let ask = read(&["chats", "show", "a/../b", "--session", "x y"]).unwrap();
    assert_eq!(ask, Ask::get("/agents/x%20y/sessions/a%2F..%2Fb"));
}

#[test]
fn ones_own_chat_is_switched_when_the_turn_ends() {
    let own = read(&["chats", "new", "--compacted"]).unwrap();
    assert_eq!(own.path, "/agents/me/sessions/new");
    assert_eq!(
        own.body.unwrap(),
        json!({ "when": "turn_end", "mode": "compacted" })
    );
    let other = read(&["chats", "restore", "c1", "--session", "iris"]).unwrap();
    assert_eq!(other.path, "/agents/iris/sessions/c1/restore");
    assert_eq!(other.body.unwrap(), json!({ "when": "now" }));
}

#[test]
fn coordination_is_set_for_every_chat_or_for_one() {
    let set = |line: &[&str]| read(&[&["coordination", "set"], line].concat());
    assert_eq!(
        set(&["show"]).unwrap(),
        Ask::post(
            "/coordination-settings",
            json!({ "coordination_visibility": "show" })
        )
    );
    for said in ["show", "hide", "default"] {
        assert_eq!(
            set(&[said, "--session", "iris"]).unwrap(),
            Ask::post(
                "/agent-coordination",
                json!({ "session": "iris", "visibility": said })
            )
        );
    }
    assert!(set(&["default"]).unwrap_err().contains("--session"));
    assert!(set(&["on"]).unwrap_err().contains("invalid choice"));
    assert!(set(&["hide", "--session", " "]).is_err());
    assert_eq!(
        read(&["coordination", "show"]).unwrap(),
        Ask::get("/coordination-settings")
    );
    assert_eq!(
        read(&["coordination", "show", "--session", "iris"]).unwrap(),
        Ask::get("/agents/iris")
    );
}

#[test]
fn a_snooze_needs_exactly_one_end() {
    let until = |line: &[&str]| read(line).map(|ask| ask.body.unwrap());
    assert_eq!(
        until(&["agent", "snooze", "iris", "--minutes", "2"]).unwrap(),
        json!({ "session": "iris", "snoozed_until": 121_000 })
    );
    assert_eq!(
        until(&["agent", "snooze", "iris", "--clear"]).unwrap(),
        json!({ "session": "iris", "snoozed_until": null })
    );
    assert!(until(&["agent", "snooze", "iris"]).is_err());
    assert!(until(&["agent", "snooze", "iris", "--clear", "--minutes", "2"]).is_err());
    assert!(until(&["decision", "snooze", "d", "--minutes", "0"]).is_err());
}

#[test]
fn a_lockdown_is_ended_planned_and_its_notes_deleted() {
    let unlock = read(&["lockdown", "unlock"]).unwrap();
    assert_eq!(unlock, Ask::post("/lockdown/unlock", json!({})));
    let schedule = [
        "lockdown",
        "schedule-add",
        "--days",
        "1,5",
        "--start",
        "22:00",
    ];
    assert!(read(&schedule).unwrap_err().contains("--end"));
    let mut whole = schedule.to_vec();
    whole.extend(["--end", "07:00"]);
    assert_eq!(
        read(&whole).unwrap(),
        Ask::post(
            "/lockdown/schedules",
            json!({ "days": [1, 5], "start_time": "22:00", "end_time": "07:00" })
        )
    );
    let preset = read(&["lockdown", "preset-edit", "p1", "--allow", "iris, theo"]).unwrap();
    assert_eq!(preset.path, "/lockdown/presets/p1");
    assert_eq!(
        preset.body.unwrap(),
        json!({ "allowed_sessions": ["iris", "theo"] })
    );
    assert!(read(&["lockdown", "schedule-edit", "s1"]).is_err());
    let note = read(&["lockdown", "note-delete", "n1"]).unwrap();
    assert_eq!(note, Ask::delete("/lockdown/notes/n1"));
}

#[test]
fn an_answer_for_the_user_names_who_gives_it() {
    let ask = read(&["decision", "answer", "d1", "--revision", "2", "--accept"]).unwrap();
    assert_eq!(ask.path, "/decisions/d1/resolve");
    assert_eq!(
        ask.body.unwrap(),
        json!({ "choice": "accepted", "expected_revision": 2, "on_behalf_session": "me" })
    );
    assert!(read(&["decision", "answer", "d1", "--accept"]).is_err());
    assert!(read(&["decision", "answer", "d1", "--revision", "2"]).is_err());
}

#[test]
fn account_commands_use_the_desk_and_exclude_pending_login_material() {
    let status = host::sign_ins(
        &json!({"backends":[{"id":"codex","logged_in":true,"link":"omit"}],
        "tasks":{"codex":{"code":"omit"}}}),
    );
    assert_eq!(
        status,
        json!({"backends":[{"id":"codex","logged_in":true}]})
    );
    assert_eq!(
        read(&["accounts", "desk"]).unwrap(),
        Ask::get("/hotseat/desk")
    );
    assert_eq!(
        read(&["accounts", "usage"]).unwrap(),
        Ask::get("/backend-usage")
    );
    assert_eq!(
        read(&["accounts", "switch", "codex", "work"]).unwrap(),
        Ask::post(
            "/hotseat/switch",
            json!({"provider":"codex","alias":"work"})
        )
    );
    assert!(read(&["accounts", "switch", "codex"]).is_err());
}

#[test]
fn queue_actions_use_item_ids_and_never_interpret_text_as_a_path() {
    let edit = read(&["queue", "edit", "a/b", "--text", "?session=someone"]).unwrap();
    assert_eq!(
        edit,
        Ask::with(
            Method::PUT,
            "/turn-queue/a%2Fb",
            json!({"text":"?session=someone"})
        )
    );
    for verb in ["send", "steer", "take-over"] {
        assert_eq!(
            read(&["queue", verb, "A?B"]).unwrap(),
            Ask::post(format!("/turn-queue/A%3FB/{verb}"), json!({}))
        );
    }
    assert_eq!(
        read(&["queue", "resume", "test"]).unwrap(),
        Ask::post("/turn-queue/resume", json!({"session":"test"}))
    );
    assert!(read(&["queue", "edit", "id"]).is_err());
}
