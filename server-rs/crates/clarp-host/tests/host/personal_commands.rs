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

#[test]
fn a_personal_agent_records_the_chat_answer_when_resolving_its_own_card() {
    let place = Place::new("chat-answer");
    let at = scene(&place);
    let (status, asked) = at.host.ask(
        "POST",
        "/decisions",
        Some(&json!({"session":at.open,"question":"Use the blue one?"})),
    );
    assert_eq!(status, 201);
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    assert_eq!(
        at.from(
            "",
            "POST",
            &format!("/decisions/{id}/resolve"),
            &json!({"choice":"accepted","expected_revision":1})
        )
        .0,
        403
    );
    let answer = [
        "pod-admin",
        "decision",
        "answer",
        id,
        "--revision",
        "1",
        "--accept",
    ];
    assert_ne!(at.tool(&place, &answer).0, 0);
    let quote = "yes, use the blue one.";
    let with_quote = [&answer[..], &["--reason", quote]].concat();
    let (code, _, refusal) = at.tool(&place, &with_quote);
    assert_ne!(code, 0);
    assert!(refusal.contains("card stays open"), "{refusal}");
    assert_eq!(at.host.get("/attention")["count"], 1);
    at.host
        .send(&at.open, "YES, use\nthe blue one.", "chat-yes");
    wait_for("user reply", || at.host.state(&at.open) == "done");
    let done = at.said(&place, &[&answer[..], &["--reason", quote]].concat());
    let decision = &done["artifact"]["decision"];
    assert_eq!(decision["chat_answer"]["message_id"], "u-chat-yes");
    assert_eq!(decision["chat_answer"]["quote"], "YES, use\nthe blue one.");
    assert!(
        decision["question"]
            .as_str()
            .unwrap()
            .contains("Answered in chat")
    );
    assert!(done["artifact"]["payload"]["answer_reason"].is_null());
    assert_eq!(
        done["artifact"]["decision"]["resolved_by"],
        format!("agent:{}", at.open)
    );
    let history = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(history["actions"][0]["action"], "decision answer");
    assert!(!history.to_string().contains(quote));
}

#[test]
fn a_connector_question_needs_fresh_user_words_in_the_asking_agents_chat() {
    let place = Place::new("connector-chat-quote");
    let at = scene(&place);
    let words = "Allow this lookup once";
    at.host.send(&at.open, words, "before");
    wait_for("previous words", || at.host.state(&at.open) == "done");
    let (status,asked)=at.host.ask("POST","/decisions",Some(&json!({
        "session":at.open,"title":"Connector approval","question":"Allow notes to run lookup once?",
        "payload":{"oauth_connector":"notes","tool":"lookup","answer_reason":words},
        "yes_label":"Allow once","no_label":"Deny"
    })));
    assert_eq!(status, 201, "{asked}");
    assert!(asked["artifact"]["decision"]["chat_answer"].is_null());
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let answer = |revision: i32| {
        at.ask("POST",&format!("/decisions/{id}/resolve"),&json!({
        "expected_revision":revision,"on_behalf_session":at.open,"choice":"accepted","reason":words
    }))
    };
    assert_eq!(answer(1).0, 403);
    let other = at.host.new_agent("Somebody");
    at.host.send(&other, words, "elsewhere");
    at.host.post("/send",json!({"session":at.open,"client_msg_id":"from-agent","text":words,"origin":"agent","sender":{"session":other}}));
    wait_for("agent message", || at.host.state(&at.open) == "done");
    assert_eq!(answer(1).0, 403);
    at.host.send(&at.open, words, "too-soon");
    wait_for("first answer", || at.host.state(&at.open) == "done");
    at.said(
        &place,
        &["pod-admin", "decision", "snooze", id, "--minutes", "1"],
    );
    assert_eq!(answer(2).0, 403);
    at.host.send(&at.open, words, "confirmed");
    wait_for("fresh answer", || at.host.state(&at.open) == "done");
    let (status, done) = answer(2);
    assert_eq!(status, 200, "{done}");
    assert_eq!(
        done["artifact"]["decision"]["chat_answer"]["message_id"],
        "u-confirmed"
    );
}

#[test]
fn managed_hosts_keep_approval_policy_for_personal_and_other_agents_cards() {
    let place = Place::new("managed-chat-quote");
    let at = scene_with(&place, &[("POD_HOST_MODE", "managed")]);
    for session in [&at.open, &at.host.new_agent("Other")] {
        let (status, card) = at.host.ask(
            "POST",
            "/decisions",
            Some(&json!({"session":session,"question":"Ready?"})),
        );
        assert_eq!(status, 201);
        let id = card["artifact"]["decision"]["decision_id"]
            .as_str()
            .unwrap();
        at.host.send(session, "Proceed", "ready");
        assert_eq!(at.ask("POST",&format!("/decisions/{id}/resolve"),&json!({
            "choice":"accepted","expected_revision":1,"on_behalf_session":at.open,"reason":"Proceed"
        })).0,403);
    }
}

#[test]
fn an_agent_command_on_a_paired_app_cannot_supply_the_users_own_answer() {
    let place = Place::new("through-app-quote");
    let at = scene(&place);
    let (phone, _) = pair(&at.host, "Phone", "full");
    let device = "ios-independent-id";
    let state = json!({"device_id":device,"name":"Phone","platform":"ios","settings":{},"supported_actions":["agent.prompt","composer.send","window.pointer","decision.resolve","decision.dismiss"]});
    assert_eq!(
        at.host
            .ask_as(&phone, "POST", "/client-control/state", Some(&state))
            .0,
        200
    );
    let command = |action: &str, params: Value| {
        at.ask(
            "POST",
            "/client-control/commands",
            &json!({"target":device,"action":action,"params":params}),
        )
    };
    let send = |text: &str, id: &str| {
        let (status, answer) = at.host.ask_as(
            &phone,
            "POST",
            "/send",
            Some(&json!({"session":at.open,"text":text,"client_msg_id":id})),
        );
        assert_eq!(status, 200, "{answer}");
    };
    let (status, question) = at.host.ask(
        "POST",
        "/decisions",
        Some(&json!({"session":at.open,"question":"Proceed?"})),
    );
    assert_eq!(status, 201);
    let id = question["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let resolve = |words: &str| {
        command(
            "decision.resolve",
            json!({"id":id,"option_id":"accepted","reason":words}),
        )
    };
    let pending = format!("/client-control/devices/{device}/pending");
    let fetch_commands = || {
        let (status, body) = at.host.ask_as(&phone, "GET", &pending, None);
        assert_eq!(status, 200, "{body}");
        body["commands"].as_array().unwrap().clone()
    };
    let route = format!("/decisions/{id}/resolve");
    let press = || {
        at.host
            .ask_as(
                &phone,
                "POST",
                &route,
                Some(&json!({"choice":"accepted","expected_revision":1})),
            )
            .0
    };
    assert_eq!(resolve("made up").0, 403);
    for (i, action) in ["agent.prompt", "composer.send", "window.pointer"]
        .into_iter()
        .enumerate()
    {
        let words = format!("Through device {i}");
        let (status, queued) = command(
            action,
            json!({"text":words,"prompt":words,"session":at.open}),
        );
        assert_eq!(status, 200, "{queued}");
        let cmd = queued["commands"][0]["command_id"].as_str().unwrap();
        // The first fetch delivers the command. A second fetch is a new
        // wake, which narrows only a targeted prompt to its named chat.
        let delivered = fetch_commands();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0]["command_id"], cmd);
        let message_id = format!("app-{i}");
        send(&words, &message_id);
        assert_eq!(press(), 403, "{action} before its receipt");
        if action != "agent.prompt" {
            assert_eq!(fetch_commands()[0]["command_id"], cmd);
            assert_eq!(press(), 403, "{action} after a second wake");
        }
        wait_for("the phone's message reaches the chat", || {
            at.host
                .turns(&at.open)
                .iter()
                .any(|r| r["id"] == format!("u-{message_id}"))
        });
        if action == "agent.prompt" {
            // A later run can only send to this chat. It still cannot supply
            // evidence, but the phone may answer a separate card here.
            let (status, card) = at.host.ask(
                "POST",
                "/decisions",
                Some(&json!({"session":at.open,"question":"Use the second option?"})),
            );
            assert_eq!(status, 201, "{card}");
            let second = card["artifact"]["decision"]["decision_id"]
                .as_str()
                .unwrap();
            assert_eq!(fetch_commands()[0]["command_id"], cmd);
            send(&words, "prompt-after-wake");
            wait_for("the repeated prompt reaches the same chat", || {
                at.host
                    .turns(&at.open)
                    .iter()
                    .any(|row| row["id"] == "u-prompt-after-wake")
            });
            let (status, refused) = command(
                "decision.resolve",
                json!({"id":second,"option_id":"accepted","reason":words}),
            );
            assert_eq!(status, 403, "{refused}");
            assert!(refused.to_string().contains("card stays open"), "{refused}");
            let (status, answered) = at.host.ask_as(
                &phone,
                "POST",
                &format!("/decisions/{second}/resolve"),
                Some(&json!({"choice":"accepted","expected_revision":1})),
            );
            assert_eq!(status, 200, "{answered}");
            assert_eq!(answered["artifact"]["decision"]["resolved_by"], "user");
        }
        let receipt = format!("/client-control/commands/{cmd}/receipt");
        assert_eq!(
            at.host
                .ask_as(
                    &phone,
                    "POST",
                    &receipt,
                    Some(&json!({"device_id":device,"status":"applied"}))
                )
                .0,
            200
        );
        assert_eq!(resolve(&words).0, 403);
    }
    send("Please proceed", "my-words");
    wait_for("the paired user's own message", || {
        at.host
            .get(&format!("/log?session={}", at.open))
            .to_string()
            .contains("my-words")
    });
    let (status, answer) = resolve("please PROCEED");
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["commands"][0]["status"], "applied");
    assert!(
        fetch_commands().is_empty(),
        "an agent's answer must not be forwarded to the app"
    );
    let artifact = question["artifact"]["artifact_id"].as_str().unwrap();
    let saved = at.host.get(&format!("/artifacts/{artifact}"));
    let decision = &saved["artifact"]["decision"];
    assert_eq!(decision["resolved_by"], format!("agent:{}", at.open));
    assert_eq!(decision["chat_answer"]["message_id"], "u-my-words");
    let actions = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(
        actions["actions"][0]["action"],
        "decision answer through app"
    );
}

#[test]
fn a_private_agents_own_quote_cannot_be_written_to_another_agents_public_card() {
    let place = Place::new("private-quote");
    let at = scene(&place);
    let (private, turn) = at.private(&place);
    let (status, card) = at.host.ask(
        "POST",
        "/decisions",
        Some(&json!({"session":at.open,"question":"Proceed?"})),
    );
    assert_eq!(status, 201);
    let id = card["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let words = "Personal confirmation";
    at.host.send(&private, words, "private-quote");
    wait_for("private user message", || at.host.state(&private) == "done");
    let action = json!({"on_behalf_session":private,"expected_revision":1,"choice":"accepted","reason":words});
    assert_eq!(
        at.from(&turn, "POST", &format!("/decisions/{id}/resolve"), &action)
            .0,
        403
    );
    assert!(!at.host.get("/attention").to_string().contains(words));
    assert_eq!(
        at.ask(
            "POST",
            "/client-control/commands",
            &json!({
                "target":"all","action":"decision.dismiss","params":{"id":id}
            })
        )
        .0,
        200
    );
}

#[test]
fn a_draft_waits_for_its_own_words_in_its_own_chat() {
    let place = Place::new("draft-origin");
    let at = scene(&place);
    let (key, _) = pair(&at.host, "Phone", "full");
    let a = at.host.new_agent("Aster");
    let b = at.host.new_agent("Birch");
    let state = json!({"device_id":"app-test","platform":"desktop","name":"App","settings":{},"active_chat":a,"supported_actions":["composer.set"]});
    assert_eq!(
        at.host
            .ask_as(&key, "POST", "/client-control/state", Some(&state))
            .0,
        200
    );
    let cmd =
        json!({"target":"app-test","action":"composer.set","params":{"text":"Original draft"}});
    let (status, sent) = at.ask("POST", "/client-control/commands", &cmd);
    assert_eq!(status, 200, "{sent}");
    let id = sent["commands"][0]["command_id"].as_str().unwrap();
    assert_eq!(
        at.host
            .ask_as(
                &key,
                "GET",
                "/client-control/devices/app-test/pending",
                None
            )
            .0,
        200
    );
    let ack = json!({"device_id":"app-test","status":"applied"});
    assert_eq!(
        at.host
            .ask_as(
                &key,
                "POST",
                &format!("/client-control/commands/{id}/receipt"),
                Some(&ack)
            )
            .0,
        200
    );
    let send = |chat: &str, text: &str, id: &str| {
        let body = json!({"session":chat,"text":text,"client_msg_id":id});
        let (status, answer) = at.host.ask_as(&key, "POST", "/send", Some(&body));
        assert_eq!(status, 200, "{answer}");
        let row = || {
            at.host
                .turns(chat)
                .into_iter()
                .find(|r| r["id"] == format!("u-{id}"))
        };
        wait_for("message in the right chat", || row().is_some());
        row().unwrap()
    };
    assert_eq!(send(&b, "Original draft", "elsewhere")["origin"], "user");
    assert_eq!(send(&a, "My replacement", "replacement")["origin"], "user");
    let matched = send(&a, "Original draft", "draft");
    assert_eq!(matched["origin"], "agent", "{matched}");
    assert_eq!(matched["sender_session"], at.open);
    assert_eq!(send(&a, "Original draft", "after")["origin"], "user");
}

#[test]
fn a_composed_draft_is_not_a_quote_or_an_exact_attribution() {
    let place = Place::new("draft-pieces");
    let at = scene(&place);
    let (phone, _) = pair(&at.host, "Phone", "full");
    let report = json!({"device_id":"compose","platform":"ios","name":"Phone","settings":{},"active_chat":at.open,"supported_actions":["composer.set","composer.append"]});
    assert_eq!(
        at.host
            .ask_as(&phone, "POST", "/client-control/state", Some(&report))
            .0,
        200
    );
    let question = at
        .host
        .ask(
            "POST",
            "/decisions",
            Some(&json!({"session":at.open,"question":"Send?"})),
        )
        .1;
    let id = question["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    for (action, text) in [("composer.set", "Please "), ("composer.append", "go ahead")] {
        let cmd = at.done(
            "POST",
            "/client-control/commands",
            &json!({"target":"compose","action":action,"params":{"text":text}}),
        );
        let key = cmd["commands"][0]["command_id"].as_str().unwrap();
        assert_eq!(
            at.host
                .ask_as(
                    &phone,
                    "GET",
                    "/client-control/devices/compose/pending",
                    None
                )
                .0,
            200
        );
        assert_eq!(
            at.host
                .ask_as(
                    &phone,
                    "POST",
                    &format!("/client-control/commands/{key}/receipt"),
                    Some(&json!({"device_id":"compose","status":"applied"}))
                )
                .0,
            200
        );
    }
    let words = "Please go ahead";
    let send = |key: &str| {
        let body = json!({"session":at.open,"text":words,"client_msg_id":key});
        assert_eq!(at.host.ask_as(&phone, "POST", "/send", Some(&body)).0, 200);
        wait_for("the displayed message", || {
            at.host
                .turns(&at.open)
                .iter()
                .any(|r| r["id"] == format!("u-{key}") && r["origin"] == "user")
        });
    };
    let resolve = || {
        at.ask("POST",&format!("/decisions/{id}/resolve"),&json!({"on_behalf_session":at.open,"choice":"accepted","expected_revision":1,"reason":words})).0
    };
    send("from-composer");
    assert_eq!(resolve(), 403);
    send("new-user-message");
    assert_eq!(resolve(), 200);
}
