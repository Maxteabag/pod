use super::*;

const APP: &str = "device_test_app";
const PENDING: &str = "/client-control/devices/device_test_app/pending";
const COMMANDS: &str = "/client-control/commands";
fn phone(host: &Host) -> String {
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
fn receipt(host: &Host, token: &str, id: &str) -> u16 {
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
        let command = dispatch(
            &host,
            &clarp_host::tool_token(OWNER),
            "window.pointer",
            &session,
        );
        fetch_pending(&host, &previous);
        assert_eq!(answer(&host, &previous, &route), 403);
        let (new, _) = pair(&host, "New pairing", "full");
        assert_eq!(report(&new), 200);
        // Authority must already be restricted before the new app wakes.
        assert_eq!(answer(&host, &new, &route), 403);
        let (status, waiting) = host.ask_as(&new, "GET", PENDING, None);
        assert_eq!(status, 200);
        assert_eq!(waiting["commands"][0]["command_id"], command);
        assert_eq!(receipt(&host, &previous, &command), 403);
        assert_eq!(receipt(&host, &new, &command), 200);
        assert_eq!(answer(&host, &new, &route), 200);
    }
}
