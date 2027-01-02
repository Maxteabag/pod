use super::*;

pub(super) const APP: &str = "device_test_app";
pub(super) const PENDING: &str = "/client-control/devices/device_test_app/pending";
pub(super) const COMMANDS: &str = "/client-control/commands";
pub(super) fn phone(host: &Host) -> String {
    let (token, paired) = pair(host, "Test phone", "full");
    assert_ne!(paired, APP);
    let mut body = state(APP, "ios", "plain");
    body["supported_actions"] = json!(["composer.send", "agent.prompt", "window.pointer"]);
    assert_eq!(
        host.ask_as(&token, "POST", "/client-control/state", Some(&body))
            .0,
        200
    );
    token
}
fn dispatch(host: &Host, token: &str, action: &str, chat: &str) -> String {
    let body = json!({"target":APP,"action":action,"actor":"user","params":{"session":chat,"prompt":"quoted","text":"quoted"}});
    let (status, sent) = host.ask_as(token, "POST", COMMANDS, Some(&body));
    assert_eq!(status, 200, "{sent}");
    sent["commands"][0]["command_id"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn fetch_pending(host: &Host, token: &str) {
    assert_eq!(host.ask_as(token, "GET", PENDING, None).0, 200);
}
pub(super) fn receipt(host: &Host, token: &str, id: &str) -> u16 {
    let body = json!({"device_id":APP,"status":"applied"});
    host.ask_as(
        token,
        "POST",
        &format!("{COMMANDS}/{id}/receipt"),
        Some(&body),
    )
    .0
}
fn send_as_phone(host: &Host, phone: &str, chat: &str, id: &str, text: &str) -> Value {
    let body = json!({"session":chat,"client_msg_id":id,"text":text,"force_session":true});
    let (status, answer) = host.ask_as(phone, "POST", "/send", Some(&body));
    assert_eq!(status, 200, "{answer}");
    let row = || {
        host.turns(chat)
            .into_iter()
            .find(|v| v["id"] == format!("u-{id}"))
    };
    wait_for("message in the chat", || row().is_some());
    row().unwrap()
}
fn card(host: &Host, chat: &str) -> String {
    let body = json!({"session":chat,"question":"Proceed?"});
    let (status, asked) = host.ask("POST", "/decisions", Some(&body));
    assert_eq!(status, 201);
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    format!("/decisions/{id}/resolve")
}
fn answer(host: &Host, key: &str, path: &str) -> u16 {
    host.ask_as(
        key,
        "POST",
        path,
        Some(&json!({"expected_revision":1,"choice":"accepted"})),
    )
    .0
}

#[test]
fn command_delivery_waits_for_the_app_and_survives_restart() {
    let place = Place::new("device-delivery");
    let mut host = place.start_with_token(OWNER);
    let key = phone(&host);
    let tool = clarp_host::tool_token(OWNER);
    let chat = host.new_agent("Aster");
    let other = host.new_agent("Cedar");
    let route = card(&host, &chat);
    let cmd = dispatch(&host, &tool, "agent.prompt", &chat);
    let state = state(APP, "ios", "forged");
    assert_eq!(
        host.ask_as(&tool, "POST", "/client-control/state", Some(&state))
            .0,
        403
    );
    fetch_pending(&host, &tool);
    assert_eq!(
        send_as_phone(&host, &key, &chat, "offline", "hello")["origin"],
        "user"
    );
    fetch_pending(&host, &key);
    assert_eq!(answer(&host, &key, &route), 403);
    assert_eq!(receipt(&host, &tool, &cmd), 403);
    host.kill();
    host = place.start_with_token(OWNER);
    assert_eq!(answer(&host, &key, &route), 403);
    fetch_pending(&host, &key);
    assert_eq!(
        send_as_phone(&host, &key, &other, "elsewhere", "other words")["origin"],
        "user"
    );
    assert_eq!(
        send_as_phone(&host, &key, &chat, "same", "quoted")["origin"],
        "user"
    );
    assert_eq!(receipt(&host, &key, &cmd), 200);
    assert_eq!(
        send_as_phone(&host, &key, &chat, "after", "my words")["origin"],
        "user"
    );
    assert_eq!(answer(&host, &key, &route), 200);
}
#[test]
fn event_delivery_precedes_the_first_send_and_each_receipt_ends_just_one_command() {
    let place = Place::new("device-events");
    let host = place.start_with_token(OWNER);
    let key = phone(&host);
    let tool = clarp_host::tool_token(OWNER);
    let chat = host.new_agent("Aster");
    let route = card(&host, &chat);
    let mut events = stream(&host, &key);
    let first = dispatch(&host, &tool, "agent.prompt", &chat);
    assert_eq!(event(&mut events)["command_id"], first);
    assert_eq!(
        send_as_phone(&host, &key, &chat, "live", "quoted")["origin"],
        "user"
    );
    assert_eq!(answer(&host, &key, &route), 403);
    let second = dispatch(&host, &tool, "composer.send", &chat);
    assert_eq!(event(&mut events)["command_id"], second);
    assert_eq!(receipt(&host, &key, &first), 200);
    assert_eq!(answer(&host, &key, &route), 403);
    // The event went unheard. Its next wake is the first execution.
    fetch_pending(&host, &key);
    assert_eq!(answer(&host, &key, &route), 403);
    assert_eq!(
        send_as_phone(&host, &key, &chat, "later", "quoted")["origin"],
        "user"
    );
    assert_eq!(receipt(&host, &key, &second), 200);
    assert_eq!(answer(&host, &key, &route), 200);
    let human = dispatch(&host, OWNER, "agent.prompt", &chat);
    assert_eq!(event(&mut events)["command_id"], human);
    assert_eq!(
        send_as_phone(&host, &key, &chat, "mine", "quoted")["origin"],
        "user"
    );
}

#[test]
fn a_marked_outbox_send_after_a_receipt_cannot_supply_user_words() {
    let place = Place::new("device-delayed");
    let host = place.start_with_token(OWNER);
    let key = phone(&host);
    let chat = host.new_agent("Aster");
    let headers = [
        ("Content-Type", "application/json"),
        ("X-Pod-Agent-Action", "1"),
    ];
    let body = json!({"session":chat,"text":"From the outbox","client_msg_id":"late"});
    assert_eq!(
        fetch(
            &host,
            &key,
            "POST",
            "/send",
            &headers,
            body.to_string().as_bytes()
        )
        .status,
        200
    );
    wait_for("marked row", || {
        host.turns(&chat)
            .iter()
            .any(|v| v["id"] == "u-late" && v["origin"] == "user")
    });
    let route = card(&host, &chat);
    let answer_data = json!({"expected_revision":1,"choice":"accepted"});
    assert_eq!(
        fetch(
            &host,
            &key,
            "POST",
            &route,
            &headers,
            answer_data.to_string().as_bytes()
        )
        .status,
        403
    );
    assert_eq!(answer(&host, &key, &route), 200);
}

#[test]
fn an_owner_can_pair_an_installation_again_and_take_its_delivered_work_with_it() {
    for desktop in [false, true] {
        let place = Place::new(if desktop {
            "desktop-paired"
        } else {
            "paired-again"
        });
        let host = place.start_with_token(OWNER);
        let previous = if desktop {
            OWNER.to_owned()
        } else {
            pair(&host, "Old pairing", "full").0
        };
        let platform = if desktop { "desktop" } else { "ios" };
        let mut body = state(APP, platform, "old");
        body["supported_actions"] = json!(["window.pointer"]);
        let report = |key: &str| {
            host.ask_as(key, "POST", "/client-control/state", Some(&body))
                .0
        };
        assert_eq!(report(&previous), 200);
        let session = host.new_agent("Aster");
        let route = card(&host, &session);
        // Establish the replacement pairing while the owner still controls
        // Desktop. Register it only after the old app takes the command.
        let (new, _) = pair(&host, "New pairing", "full");
        let command = dispatch(
            &host,
            &clarp_host::tool_token(OWNER),
            "window.pointer",
            &session,
        );
        fetch_pending(&host, &previous);
        assert_eq!(answer(&host, &previous, &route), 403);
        // Issuing a code from the controlled app cannot create another
        // owner pairing, even when Desktop uses the computer’s sign-in.
        let (status,issued)=host.ask_as(&previous,"POST","/pairing/issue",
            Some(&json!({"device_name":"During command","scope":"full","url":"https://host.example:7690"})));
        assert_eq!(status, 200);
        assert!(issued["issued_by"].is_string());
        let (status, paired) = host.ask_as(
            "",
            "POST",
            "/pairing/exchange",
            Some(&json!({"code":issued["code"],"device_name":""})),
        );
        assert_eq!(status, 201);
        assert_eq!(report(paired["device"]["token"].as_str().unwrap()), 403);
        assert_eq!(report(&new), 200);
        // Authority must already be restricted before the new app wakes.
        assert_eq!(answer(&host, &new, &route), 403);
        let (status, waiting) = host.ask_as(&new, "GET", PENDING, None);
        assert_eq!(status, 200);
        assert_eq!(waiting["commands"][0]["command_id"], command);
        assert_eq!(receipt(&host, &previous, &command), 403);
        assert_eq!(receipt(&host, &new, &command), 200);
        assert_eq!(answer(&host, &new, &route), 200);
        // Once the command is over the app is the user's again, and so is what it pairs: it can say
        // of what was paired during the command that it is theirs too.
        let code = json!({"device_name":"Afterwards","scope":"full"});
        let (status, issued) = host.ask_as(&new, "POST", "/pairing/issue", Some(&code));
        assert_eq!((status, issued.get("issued_by")), (200, None), "{issued}");
        let code = json!({"code":issued["code"],"device_name":""});
        let (status, after) = host.ask_as("", "POST", "/pairing/exchange", Some(&code));
        assert_eq!(status, 201, "{after}");
        let after = after["device"]["token"].as_str().unwrap();
        let during = &paired["device"];
        assert_eq!(during["unconfirmed"], true, "{during}");
        let during = json!({"device_id":during["device_id"]});
        let confirm = "/paired-devices/confirm";
        let (status, confirmed) = host.ask_as(after, "POST", confirm, Some(&during));
        assert_eq!(status, 200, "{confirmed}");
        assert!(confirmed["device"].get("unconfirmed").is_none());
    }
}

#[test]
fn only_the_bound_app_gets_the_event_and_only_its_fetch_includes_connection_details() {
    let place = Place::new("control-audiences");
    let host = place.start_with_token(OWNER);
    let a = phone(&host);
    let (b, _) = pair(&host, "Second", "full");
    let mut state = state("second", "ios", "plain");
    state["supported_actions"] = json!(["host.edit"]);
    assert_eq!(
        host.ask_as(&b, "POST", "/client-control/state", Some(&state))
            .0,
        200
    );
    let mut first_stream = stream(&host, &a);
    let mut second_stream = stream(&host, &b);
    let params = json!({"host_id":"fixture","token":"sample-only","pairing_code":"fake-only"});
    let request = json!({"target":"second","action":"host.edit","params":params});
    let issued = host.post(COMMANDS, request);
    let first = dispatch(&host, OWNER, "agent.prompt", "test");
    // A sentinel on the first stream lets us check this without a timeout.
    assert_eq!(event(&mut first_stream)["command_id"], first);
    assert_eq!(event(&mut second_stream)["params"], params);
    let path = "/client-control/devices/second/pending";
    let (_, inspect) = host.ask_as(&clarp_host::tool_token(OWNER), "GET", path, None);
    for output in [inspect, issued] {
        assert_eq!(
            output["commands"][0]["params"],
            json!({"host_id":"fixture"})
        );
    }
    assert_eq!(
        host.ask_as(&b, "GET", path, None).1["commands"][0]["params"],
        params
    );
}

#[test]
fn an_agent_can_pair_a_phone_again_only_after_its_previous_owner_pairing_is_gone() {
    use super::super::agent_capabilities::scene;
    let place = Place::new("simulator-registrations");
    let at = scene(&place);
    let simulator = |name: &str| {
        let made = at.said(
            &place,
            &[
                "pod-admin",
                "pair",
                "create",
                "--json",
                "--name",
                name,
                "--url",
                "https://host.example",
            ],
        );
        let uri = url::Url::parse(made["uri"].as_str().unwrap()).unwrap();
        let (_, code) = uri.query_pairs().find(|(k, _)| k == "code").unwrap();
        let (status, paired) = at.host.ask_as(
            "",
            "POST",
            "/pairing/exchange",
            Some(&json!({"code":code,"device_name":""})),
        );
        assert_eq!(status, 201);
        paired["device"]["token"].as_str().unwrap().to_owned()
    };
    let a = simulator("Emulator one");
    let b = simulator("Emulator two");
    let report = |key: &str| {
        at.host
            .ask_as(
                key,
                "POST",
                "/client-control/state",
                Some(&state(APP, "android", "plain")),
            )
            .0
    };
    // An empty sign-in identifies the computer itself, not a revoked device.
    let desktop = state("computer", "desktop", "plain");
    at.host.post("/client-control/state", desktop.clone());
    assert_eq!(
        at.host
            .ask_as(&a, "POST", "/client-control/state", Some(&desktop))
            .0,
        403
    );
    assert_eq!(report(&a), 200);
    assert_eq!(report(&b), 200);
    let (key, id) = pair(&at.host, "Phone", "full");
    assert_eq!(report(&key), 200);
    assert_eq!(report(&b), 403);
    // The command is already waiting when the old user pairing is revoked.
    let change=at.host.post(COMMANDS,json!({"target":APP,"action":"host.edit","params":{"host_id":"test","token":"fixture-only"}}));
    let held = change["commands"][0]["command_id"].as_str().unwrap();
    assert_eq!(at.tool(&place, &["pod-admin", "pair", "revoke", &id]).0, 0);
    assert_eq!(report(&b), 200);
    let cmd = dispatch(&at.host, &at.tools, "nav.open", &at.open);
    let (status, waiting) = at.host.ask_as(&b, "GET", PENDING, None);
    assert_eq!(status, 200);
    assert_eq!(waiting["commands"].as_array().unwrap().len(), 1);
    assert_eq!(waiting["commands"][0]["command_id"], cmd);
    assert_eq!(receipt(&at.host, &b, &cmd), 200);
    assert_eq!(receipt(&at.host, &b, held), 403);
    // Without credentials the user's own command reaches the phone as any other.
    let plain = at.host.post(
        COMMANDS,
        json!({"target":APP,"action":"host.edit","params":{"host_id":"test"}}),
    );
    let plain = plain["commands"][0]["command_id"].as_str().unwrap();
    let waiting = at.host.ask_as(&b, "GET", PENDING, None).1;
    assert_eq!(waiting["commands"][0]["command_id"], plain);
    assert_eq!(receipt(&at.host, &b, plain), 200);
    let released = |key: &str| {
        let waiting = at.host.ask_as(key, "GET", PENDING, None).1;
        waiting["commands"][0]["params"]["token"].clone()
    };
    assert_eq!(released(&b), Value::Null);
    // Once its user says that it is theirs, what they gave to it waits no longer.
    let devices = at.host.get("/paired-devices")["devices"].take();
    let mut devices = devices.as_array().unwrap().iter();
    let b_itself = devices.find(|it| it["name"] == "Emulator two").unwrap();
    let theirs = json!({"device_id":b_itself["device_id"]});
    at.host.post("/paired-devices/confirm", theirs);
    assert_eq!(released(&b), "fixture-only");
    let (trusted, _) = pair(&at.host, "Phone again", "full");
    assert_eq!(report(&trusted), 200);
    assert_eq!(released(&trusted), "fixture-only");
}

#[test]
fn older_devices_receive_navigation_but_configuration_waits_for_a_report() {
    let place = Place::new("control-before-registration");
    let host = place.start_with_token(OWNER);
    let (key, _) = pair(&host, "Phone", "full");
    host.kill();
    let snapshot = state(APP, "ios", "legacy");
    keep_record(
        &place,
        "client-control-devices",
        APP,
        &json!({"revision":1,"last_seen_ms":1,"state":snapshot}),
    );
    let host = place.start_with_token(OWNER);
    let mut stream = stream(&host, &key);
    let params = json!({"host_id":"destination","token":"example-only"});
    let saved = host.post(
        COMMANDS,
        json!({"target":APP,"action":"host.edit","params":params}),
    );
    let id = saved["commands"][0]["command_id"].as_str().unwrap();
    let cmd = host.post(
        COMMANDS,
        json!({"target":APP,"action":"nav.open","params":{"route":"chats"}}),
    );
    assert_eq!(
        event(&mut stream)["command_id"],
        cmd["commands"][0]["command_id"]
    );
    let first = host.ask_as(&key, "GET", PENDING, None).1;
    assert_eq!(first["commands"].as_array().unwrap().len(), 1);
    assert_eq!(
        host.ask_as(&key, "POST", "/client-control/state", Some(&snapshot))
            .0,
        200
    );
    let work = host.ask_as(&key, "GET", PENDING, None).1;
    assert_eq!(work["commands"][0]["params"], params);
    assert_eq!(receipt(&host, &key, id), 200);
    let inspection = host.get(&format!("{COMMANDS}/{id}"));
    assert!(!inspection.to_string().contains("example-only"));
}

#[test]
fn a_composer_receipt_names_the_chat_opened_immediately_before_it() {
    use super::super::agent_capabilities::scene;
    for (previous, action) in [
        (true, "composer.set"),
        (false, "composer.append"),
        (false, "composer.send"),
    ] {
        let place = Place::new(&format!("draft-receipt-{action}"));
        let at = scene(&place);
        let (key, _) = pair(&at.host, "Phone", "full");
        let a = at.host.new_agent("Aster");
        let b = at.host.new_agent("Birch");
        let mut report = state(APP, "ios", "plain");
        report["supported_actions"] = json!(["chat.open", action]);
        if previous {
            report["active_chat"] = json!(a);
        }
        assert_eq!(
            at.host
                .ask_as(&key, "POST", "/client-control/state", Some(&report))
                .0,
            200
        );
        let issue = |name: &str, params: Value| {
            let sent = at.done(
                "POST",
                COMMANDS,
                &json!({"target":APP,"action":name,"params":params}),
            );
            sent["commands"][0]["command_id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let open = issue("chat.open", json!({"session":b}));
        let edit = issue(action, json!({"text":"Travel plans"}));
        fetch_pending(&at.host, &key);
        if previous {
            report["active_chat"] = json!(b);
        } else {
            report["active_route"] = json!(format!("chats/{b}"));
        }
        for id in [open, edit] {
            let ack = json!({"device_id":APP,"status":"applied","state":report});
            assert_eq!(
                at.host
                    .ask_as(
                        &key,
                        "POST",
                        &format!("{COMMANDS}/{id}/receipt"),
                        Some(&ack)
                    )
                    .0,
                200
            );
        }
        assert_eq!(
            send_as_phone(&at.host, &key, &a, "a", "Travel plans")["origin"],
            "user"
        );
        let from = send_as_phone(&at.host, &key, &b, "b", "Travel plans");
        assert_eq!(from["origin"], "agent", "{from}");
        assert_eq!(from["sender_session"], at.open);
    }
}

#[test]
fn only_the_receiving_app_gets_the_invitation_and_the_terminal_row_no_longer_needs_it() {
    let place = Place::new("invite-command");
    let host = place.start_with_token(OWNER);
    let (key, _) = pair(&host, "Phone", "full");
    let mut state = state(APP, "ios", "plain");
    state["supported_actions"] = json!(["org.join"]);
    assert_eq!(
        host.ask_as(&key, "POST", "/client-control/state", Some(&state))
            .0,
        200
    );
    let fields = json!({"link":"https://host.example/join/sample-invite","code":"sample-code"});
    let sent = host.post(
        COMMANDS,
        json!({"target":APP,"action":"org.join","params":fields}),
    );
    let id = sent["commands"][0]["command_id"].as_str().unwrap();
    let (status, delivery) = host.ask_as(&key, "GET", PENDING, None);
    assert_eq!(status, 200);
    assert_eq!(delivery["commands"][0]["params"], fields);
    let tool = clarp_host::tool_token(OWNER);
    let ack = json!({"device_id":APP,"status":"applied","result":fields});
    let (status, done) = host.ask_as(
        &key,
        "POST",
        &format!("{COMMANDS}/{id}/receipt"),
        Some(&ack),
    );
    assert_eq!(status, 200);
    let absent = |answer: &Value| {
        let message = answer.to_string();
        assert!(!message.contains("sample-invite") && !message.contains("sample-code"));
    };
    absent(&sent);
    absent(&done);
    absent(
        &host
            .ask_as(&tool, "GET", &format!("{COMMANDS}/{id}"), None)
            .1,
    );
    absent(&host.get("/client-control/history"));
    host.kill();
    absent(&kept_records(&place, "client-control-commands")[id]);
}

#[test]
fn an_unacknowledged_prompt_after_a_wake_only_affects_its_own_chat() {
    use super::super::agent_capabilities::scene;
    let place = Place::new("app-chat-proof");
    let at = scene(&place);
    let host = &at.host;
    let key = phone(host);
    let other = host.new_agent("Birch");
    let here = card(host, &at.open);
    let there = card(host, &other);
    let _id = dispatch(host, &at.tools, "agent.prompt", &at.open);
    fetch_pending(host, &key);
    fetch_pending(host, &key);
    send_as_phone(host, &key, &at.open, "held", "One answer");
    send_as_phone(host, &key, &other, "free", "Another answer");
    let check = |path: &str, words: &str| {
        at.ask("POST",path,&json!({"on_behalf_session":at.open,"expected_revision":1,"choice":"accepted","reason":words})).0
    };
    assert_eq!(check(&here, "One answer"), 403);
    assert_eq!(check(&there, "Another answer"), 200);
}

#[test]
fn a_limited_device_still_gets_the_lockdown_answer_for_an_ordinary_message() {
    let place = Place::new("lockdown-limited-send");
    let host = place.start_with_token(OWNER);
    let chat = host.new_agent("Aster");
    let (key, _) = pair(&host, "Watch", "limited");
    host.post(
        "/lockdown/start",
        json!({"duration_seconds":1800,"label":"Focus"}),
    );
    let (status, reply) = host.ask_as(
        &key,
        "POST",
        "/send",
        Some(&json!({"session":chat,"client_msg_id":"watch","text":"Hello"})),
    );
    assert_eq!(status, 423, "{reply}");
    assert_eq!(reply["error"], "lockdown_active");
}

#[test]
fn task_plan_waive_and_unwaive_require_a_direct_owner_request() {
    use super::super::agent_capabilities::scene;

    let place = Place::new("plan-waive-guard");
    let at = scene(&place);
    let host = &at.host;
    let key = phone(host);
    let (private, _) = at.private(&place);

    let plan = goal(
        host,
        &place.root,
        &[
            "create",
            &at.open,
            "ship",
            "Ship",
            "[]",
            r#"{"outcome":"Ship","limits":"Local","criteria":["Verified"]}"#,
        ],
    );
    let plan_id = plan["plan_id"].as_str().unwrap();
    let private_plan = goal(
        host,
        &place.root,
        &[
            "create",
            &private,
            "secret",
            "Secret",
            "[]",
            r#"{"outcome":"Keep","limits":"Local","criteria":["Private"]}"#,
        ],
    );
    let private_plan_id = private_plan["plan_id"].as_str().unwrap();

    let post_action = |token: &str, extra: &[(&str, &str)], body: &Value| -> (u16, Value) {
        let mut headers = vec![("Content-Type", "application/json")];
        headers.extend_from_slice(extra);
        let bytes = body.to_string().into_bytes();
        let reply = fetch(host, token, "POST", "/task-plan/action", &headers, &bytes);
        let parsed = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        (reply.status, parsed)
    };
    let waive = |id: &str, rev: i64| {
        json!({
            "plan_id": id,
            "revision": rev,
            "action": "waive",
            "data": { "criterion_id": "criterion-1", "reason": "No longer needed" },
        })
    };
    let unwaive = |id: &str, rev: i64| {
        json!({
            "plan_id": id,
            "revision": rev,
            "action": "unwaive",
            "data": { "criterion_id": "criterion-1" },
        })
    };

    let marked = [("X-Pod-Agent-Action", "1")];

    // Paired device carrying X-Pod-Agent-Action is refused for waive.
    let (status, reply) = post_action(&key, &marked, &waive(plan_id, 0));
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "verified turn identity required");

    // Local administrator carrying X-Pod-Agent-Action is refused for waive.
    let (status, reply) = post_action(&host.token, &marked, &waive(plan_id, 0));
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "verified turn identity required");

    // Paired device during an active delivered agent command (without header) is refused.
    let cmd = dispatch(host, &at.tools, "window.pointer", &at.open);
    fetch_pending(host, &key);
    let (status, reply) = post_action(&key, &[], &waive(plan_id, 0));
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "verified turn identity required");
    assert_eq!(receipt(host, &key, &cmd), 200);

    // Direct agent requests that lack authority are refused.
    let (status, reply) = post_action(&key, &[("X-Clarp-Turn", &at.turn)], &waive(plan_id, 0));
    assert_eq!(status, 403, "{reply}");
    let (status, reply) = post_action(
        &at.tools,
        &[("X-Clarp-Turn", &at.turn)],
        &waive(private_plan_id, 0),
    );
    assert_eq!(status, 403, "{reply}");
    let (status, reply) = post_action(
        &at.tools,
        &[("X-Clarp-Turn", "invalid-turn")],
        &waive(plan_id, 0),
    );
    assert_eq!(status, 403, "{reply}");
    assert_ne!(
        tool(
            host,
            &place.root,
            None,
            &[
                "pod-goal",
                "act",
                plan_id,
                "0",
                "waive",
                r#"{"criterion_id":"criterion-1","reason":"skip"}"#,
            ],
        )
        .0,
        0
    );

    // Agent-driven non-waive action cannot touch a bound private agent's plan.
    let pause_private = json!({
        "plan_id": private_plan_id,
        "revision": 0,
        "action": "pause",
        "data": { "reason": "pause private" },
    });
    let (status, reply) = post_action(&key, &marked, &pause_private);
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "bound_conversation");
    assert_eq!(
        goal(host, &place.root, &["get", private_plan_id])["status"],
        "active"
    );

    // An unconfirmed agent-paired device cannot waive until confirmed by the user.
    let issued = at.done(
        "POST",
        "/pairing/issue",
        &json!({
            "device_name": "Agent phone",
            "scope": "full",
            "url": "https://host.example:7690",
        }),
    );
    let (status, exchanged) = host.ask_as(
        "",
        "POST",
        "/pairing/exchange",
        Some(&json!({ "code": issued["code"], "device_name": "" })),
    );
    assert_eq!(status, 201, "{exchanged}");
    let agent_device_token = exchanged["device"]["token"].as_str().unwrap().to_owned();
    let agent_device_id = exchanged["device"]["device_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, reply) = post_action(&agent_device_token, &[], &waive(plan_id, 0));
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "device_unconfirmed");

    // Criterion is still untouched after all refused attempts.
    let untouched = goal(host, &place.root, &["get", plan_id]);
    assert_eq!(untouched["revision"], 0);
    assert!(untouched["goal"]["criteria"][0]["waived"].is_null());

    // Genuine owner request from the user-paired device succeeds for waive.
    let (status, waived) = post_action(&key, &[], &waive(plan_id, 0));
    assert_eq!(status, 200, "{waived}");
    assert_eq!(waived["plan"]["revision"], 1);
    assert_eq!(
        waived["plan"]["goal"]["criteria"][0]["waived"]["by"],
        "user"
    );

    // Paired device with X-Pod-Agent-Action or active command is refused for unwaive.
    let (status, reply) = post_action(&key, &marked, &unwaive(plan_id, 1));
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "verified turn identity required");
    let (status, reply) = post_action(&host.token, &marked, &unwaive(plan_id, 1));
    assert_eq!(status, 403, "{reply}");
    let cmd = dispatch(host, &at.tools, "window.pointer", &at.open);
    fetch_pending(host, &key);
    let (status, reply) = post_action(&key, &[], &unwaive(plan_id, 1));
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["error"], "verified turn identity required");
    assert_eq!(receipt(host, &key, &cmd), 200);
    assert_eq!(
        goal(host, &place.root, &["get", plan_id])["goal"]["criteria"][0]["waived"]["by"],
        "user"
    );

    // Genuine owner requests succeed for unwaive (paired device) and waive (administrator).
    let (status, restored) = post_action(&key, &[], &unwaive(plan_id, 1));
    assert_eq!(status, 200, "{restored}");
    assert_eq!(restored["plan"]["revision"], 2);
    assert!(restored["plan"]["goal"]["criteria"][0]["waived"].is_null());

    let (status, waived_again) = post_action(&host.token, &[], &waive(plan_id, 2));
    assert_eq!(status, 200, "{waived_again}");
    assert_eq!(waived_again["plan"]["revision"], 3);
    assert_eq!(
        waived_again["plan"]["goal"]["criteria"][0]["waived"]["by"],
        "user"
    );

    // Confirming the agent-paired device allows direct owner unwaive from it.
    host.post(
        "/paired-devices/confirm",
        json!({ "device_id": agent_device_id }),
    );
    let (status, confirmed_unwaive) = post_action(&agent_device_token, &[], &unwaive(plan_id, 3));
    assert_eq!(status, 200, "{confirmed_unwaive}");
    assert_eq!(confirmed_unwaive["plan"]["revision"], 4);
    assert!(confirmed_unwaive["plan"]["goal"]["criteria"][0]["waived"].is_null());
}
