//! An agent uses an app's page by what stands there (feature `client_control_page_words`). The
//! words of the page reach the one who asked, in the app's answer. What the Host keeps has none
//! of them, and who may not read a chat is told only that it is one.
use super::super::bound_privacy::{
    CODEX, agent_id, bound_agent, first_turn_token, own_home, read_as, tool_as,
};
use super::attribution::{APP, COMMANDS, PENDING};
use super::*;

const PRIVATE: &str = "private chat, not shown";
const TYPED: &str = "typed-for-the-field";
const ON_PAGE: &str = "what-the-page-says";

/// A phone whose app shows the chat `chat`, with a draft in it.
fn phone(host: &Host, chat: &str) -> String {
    let (key, _) = pair(host, "Test phone", "full");
    let mut app = state(APP, "android", "plain");
    app["supported_actions"] = json!(["state.refresh", "ui.row_open", "ui.row_write"]);
    app["ui"] = json!({
        "route": format!("chats/{chat}"), "visible_tabs": ["chats"],
        "active_chat": chat, "composer_text": ON_PAGE,
    });
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    key
}

/// The page as the app tells it, over the chat `chat`.
fn page(chat: &str) -> Value {
    json!({"surfaces": [{
        "id": "chat", "session": chat, "page": ["Chats", ON_PAGE], "rows": [ON_PAGE, "Send"],
        "about": {"Send": {"kind": "button"}, ON_PAGE: {"kind": "text"}},
    }]})
}

/// The app answers the next command that it is told of, and gives back what it was told.
fn answers(host: &Host, key: &str, events: &mut BufReader<TcpStream>, answer: Value) -> Value {
    let told = event(events);
    let id = told["command_id"].as_str().unwrap();
    let mut body = json!({"device_id": APP, "status": "applied"});
    body.as_object_mut()
        .unwrap()
        .extend(answer.as_object().unwrap().clone());
    let path = format!("{COMMANDS}/{id}/receipt");
    let (status, kept) = host.ask_as(key, "POST", &path, Some(&body));
    assert_eq!(status, 200, "{kept}");
    told
}

#[test]
fn what_the_page_says_and_what_was_typed_reach_who_asked_and_are_not_kept() {
    let place = Place::new("app-page-words");
    let host = place.start_with_token(OWNER);
    let features = host.get("/server-info")["contract"]["features"].clone();
    assert_eq!(features["client_control_page_words"], 401);
    let chat = host.new_agent("Ada");
    let key = phone(&host, &chat);
    let tools = clarp_host::tool_token(OWNER);
    let mut events = stream(&host, &key);
    let asks = json!({"target": APP, "action": "ui.row_write", "wait_ms": 15000,
        "params": {"surface": "chat", "row": ON_PAGE, "text": TYPED}});
    let asked = |answer: Value, events: &mut BufReader<TcpStream>| {
        std::thread::scope(|scope| {
            let sent = scope.spawn(|| host.ask_as(&tools, "POST", COMMANDS, Some(&asks)));
            wait_for("the command to wait", || {
                host.ask_as(&tools, "GET", PENDING, None).1["commands"] != json!([])
            });
            // Another agent sees that something waits, and not what is to be typed.
            let waits = host.ask_as(&tools, "GET", PENDING, None).1;
            assert_eq!(waits["commands"][0]["params"], json!({"surface": "chat"}));
            let told = answers(&host, &key, events, answer);
            assert_eq!(told["params"], asks["params"]);
            let (status, answered) = sent.join().unwrap();
            assert_eq!(status, 200, "{answered}");
            answered["commands"][0].clone()
        })
    };

    let done = asked(json!({"result": {"ui": page(&chat)}}), &mut events);
    assert_eq!(done["result"]["ui"], page(&chat));
    // One that failed is told of the page too, and what it can have meant.
    let refused = json!({"status": "failed", "error": "ambiguous",
        "result": {"ui": page(&chat), "fits": [ON_PAGE], "message": "say more"}});
    let failed = asked(refused, &mut events);
    assert_eq!(failed["result"]["fits"], json!([ON_PAGE]));
    assert_eq!(failed["result"]["ui"], page(&chat));

    let kept = |path: String| {
        let (status, said) = host.ask_as(&tools, "GET", &path, None);
        assert_eq!(status, 200, "{said}");
        let all = said.to_string();
        assert!(!all.contains(ON_PAGE) && !all.contains(TYPED), "{all}");
        said
    };
    let history = kept("/client-control/history".into());
    let history = history["commands"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    for (told, answered) in history.iter().zip([&failed, &done]) {
        let id = answered["command_id"].as_str().unwrap();
        let one = kept(format!("{COMMANDS}/{id}"));
        assert_eq!(&one, told);
        for same in ["command_id", "action", "status", "error", "by_agent"] {
            assert_eq!(one[same], answered[same]);
        }
        assert_eq!(one["params"], json!({"surface": "chat"}));
    }
    assert_eq!(history[0]["result"], json!({}));
    // An app that says the words of its page in its state too has them kept no more than these.
    let mut said = state(APP, "android", "plain");
    said["ui"] = json!({"route": "chats", "visible_tabs": ["chats"]});
    said["ui"]["surfaces"] = page(&chat)["surfaces"].clone();
    said["ui"]["surfaces"][0]["rows"] = json!(["send"]);
    let (status, _) = host.ask_as(&key, "POST", "/client-control/state", Some(&said));
    assert_eq!(status, 200);
    let shown = kept(format!("/client-control/devices/{APP}/state"));
    assert_eq!(
        shown["ui"]["surfaces"],
        json!([{"id": "chat", "session": chat, "rows": ["send"]}])
    );
    // What is no state is refused, and one that says nothing of its page is kept so.
    let of_other = "/client-control/devices/other-app/state";
    assert_eq!(host.ask("PUT", of_other, Some(&json!([]))).0, 400);
    let mut bare = state("other-app", "android", "plain");
    bare.as_object_mut().unwrap().remove("ui");
    assert_eq!(host.ask("PUT", of_other, Some(&bare)).0, 200);
    assert!(kept(of_other.into()).get("ui").is_none());
    // Nor are they on the disk.
    host.kill();
    for kind in ["client-control-commands", "client-control-devices"] {
        let rows = format!("{:?}", kept_records(&place, kind));
        assert!(!rows.contains(ON_PAGE) && !rows.contains(TYPED), "{rows}");
    }
}

#[test]
fn a_press_that_no_app_did_in_time_is_over() {
    let place = Place::new("app-page-late");
    let host = place.start_with_token(OWNER);
    let chat = host.new_agent("Ada");
    let key = phone(&host, &chat);
    let tools = clarp_host::tool_token(OWNER);
    let types = json!({"target": APP, "action": "ui.row_write", "wait_ms": 300,
        "params": {"surface": "chat", "row": ON_PAGE, "text": TYPED}});
    let (status, sent) = host.ask_as(&tools, "POST", COMMANDS, Some(&types));
    assert_eq!(status, 200, "{sent}");
    let ended = &sent["commands"][0];
    assert_eq!(
        (&ended["status"], &ended["error"]),
        (&json!("failed"), &json!("expired"))
    );
    // The app that comes back has another page in front. It is told of nothing to press there.
    let (_, waits) = host.ask_as(&key, "GET", PENDING, None);
    assert_eq!(waits["commands"], json!([]));
    let id = ended["command_id"].as_str().unwrap();
    assert_eq!(super::attribution::receipt(&host, &key, id), 409);
    let failed = json!({"device_id": APP, "status": "failed", "error": "off"});
    let path = format!("{COMMANDS}/{id}/receipt");
    assert_eq!(host.ask_as(&key, "POST", &path, Some(&failed)).0, 409);
    // Anything else waits for it as before.
    let looks = json!({"target": APP, "action": "state.refresh"});
    assert_eq!(host.ask_as(&tools, "POST", COMMANDS, Some(&looks)).0, 200);
    let (_, waits) = host.ask_as(&key, "GET", PENDING, None);
    assert_eq!(waits["commands"][0]["action"], "state.refresh");
    host.kill();
    let rows = format!("{:?}", kept_records(&place, "client-control-commands"));
    assert!(!rows.contains(ON_PAGE) && !rows.contains(TYPED), "{rows}");
}

#[test]
fn a_chat_that_an_agent_may_not_read_is_told_to_it_only_as_one() {
    let place = Place::new("app-page-private");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let codex = [("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())];
    let host = place.start_in(OWNER, &[], &codex);
    let ada = bound_agent(&host, "Ada", &own_home(&place, "home-a"));
    let ben = host.new_agent("Ben");
    for (session, id) in [(&ada, "u-1"), (&ben, "u-2")] {
        host.send(session, "hello", id);
    }
    for session in [&ada, &ben] {
        wait_for("each first turn", || host.state(session) == "done");
    }
    let turn = |session: &str| first_turn_token(&place, &agent_id(&host, session));
    let (ada_turn, ben_turn) = (turn(&ada), turn(&ben));
    let key = phone(&host, &ada);
    let mut events = stream(&host, &key);

    for (turn, reads) in [(&ada_turn, true), (&ben_turn, false)] {
        let as_it = [("X-Clarp-Turn", turn.as_str())];
        for path in ["devices", &format!("devices/{APP}/ui"), "schema"] {
            let (status, said) = read_as(&host, &as_it, &format!("/client-control/{path}"));
            assert_eq!(status, 200, "{said}");
            let all = said.to_string();
            assert_eq!(all.contains(ON_PAGE), reads, "{path}: {all}");
            assert_eq!(all.contains(PRIVATE), !reads, "{path}: {all}");
        }
        let mut uses = |words: &[&str], told: &[(&str, Value)], ends: i32| {
            std::thread::scope(|scope| {
                let used = scope.spawn(|| tool_as(&host, &place.root, turn, words));
                for (action, params) in told {
                    let answer = json!({"result": {"ui": page(&ada)}});
                    let command = answers(&host, &key, &mut events, answer);
                    assert_eq!(command["action"], *action);
                    assert_eq!(command["params"], *params);
                }
                let (exit, out, err) = used.join().unwrap();
                assert_eq!(exit, ends, "{out}{err}");
                if ends != 0 {
                    assert!(out.is_empty() && err.contains("private_chat"), "{out}{err}");
                    return;
                }
                assert!(
                    out.starts_with(if reads { "Chats > " } else { PRIVATE }),
                    "{out}"
                );
                assert_eq!(out.contains(ON_PAGE), reads, "{out}");
                assert_eq!(out.contains("\"Send\" button"), reads, "{out}");
            });
        };
        let shows = ("state.refresh", json!({}));
        uses(&["pod-app", "ui", "show"], std::slice::from_ref(&shows), 0);
        // Without a list it is the one in front, which the app is asked for first. On a page that
        // is not the agent's to see nothing is pressed.
        let press = ("ui.row_open", json!({"surface": "chat", "row": "Send"}));
        let told = [shows, press];
        uses(
            &["pod-app", "ui", "press", "Send"],
            if reads { &told } else { &told[..1] },
            if reads { 0 } else { 2 },
        );
    }

    // One that says which list it means gets there. The app is told whose chats to keep from it,
    // and whatever the app says to it, it hears one and the same.
    let presses = json!({"target": APP, "action": "ui.row_open", "wait_ms": 15000,
        "params": {"surface": "chat", "row": "what"}});
    let mut pressed = |turn: &str, answer: Value| {
        std::thread::scope(|scope| {
            let sent = scope.spawn(|| {
                let as_it = [("X-Clarp-Turn", turn), ("Content-Type", "application/json")];
                let body = presses.to_string();
                let said = fetch(
                    &host,
                    &host.token,
                    "POST",
                    COMMANDS,
                    &as_it,
                    body.as_bytes(),
                );
                serde_json::from_slice::<Value>(&said.body).unwrap()["commands"][0].clone()
            });
            let told = answers(&host, &key, &mut events, answer);
            (told["withheld"].clone(), sent.join().unwrap())
        })
    };
    let failed =
        |error: &str, result: Value| json!({"status": "failed", "error": error, "result": result});
    let mut unsaid = page(&ada);
    unsaid["surfaces"][0]["session"] = Value::Null;
    for (error, result) in [
        ("not_found", json!({"ui": page(&ada)})),
        (
            "ambiguous",
            json!({"ui": page(&ada), "fits": [ON_PAGE], "message": ON_PAGE}),
        ),
        // Where the app does not say whose the page is, or tells of none, it may be any.
        ("off", json!({"ui": unsaid, "message": ON_PAGE})),
        ("ambiguous", json!({"fits": [ON_PAGE]})),
    ] {
        let (withheld, answer) = pressed(&ben_turn, failed(error, result));
        assert_eq!(withheld, json!([ada]));
        assert_eq!(answer["error"], "private_chat");
        assert!(!answer.to_string().contains(ON_PAGE), "{answer}");
        assert_eq!(answer["withheld"], Value::Null);
    }
    // A page that is of no chat is told, when the app says that it is of none.
    let mut of_none = page("");
    of_none["surfaces"][0]["page"] = json!(["Settings"]);
    let (_, answer) = pressed(&ben_turn, failed("off", json!({"ui": of_none})));
    assert_eq!(
        (&answer["error"], &answer["result"]["ui"]),
        (&json!("off"), &of_none)
    );
    // Its own chat is told too, with its draft, while a list beside it stays out. What came of the
    // press is told by the list that it named, and by the front one where that is not there.
    let beside = |own: &str, other: &str| {
        let mut ui = page(&ben);
        ui["active_chat"] = json!(ben);
        ui["composer_text"] = json!("a draft");
        ui["surfaces"][0]["id"] = json!(own);
        let list = json!({"id": other, "rows": ["Ada, what was said last"]});
        ui["surfaces"].as_array_mut().unwrap().push(list);
        json!({"ui": ui, "message": "say more"})
    };
    for own in ["chat", "front"] {
        let all = beside(own, "chats");
        let (_, answer) = pressed(&ben_turn, failed("not_found", all.clone()));
        assert_eq!(answer["error"], "not_found", "{answer}");
        assert_eq!(answer["result"]["message"], "say more");
        let (told, ui) = (&answer["result"]["ui"], &all["ui"]);
        assert_eq!(told["composer_text"], ui["composer_text"]);
        assert_eq!(told["surfaces"][0], ui["surfaces"][0]);
        assert_eq!(told["surfaces"][1]["rows"], json!([PRIVATE]));
    }
    let (_, answer) = pressed(&ben_turn, failed("not_found", beside("front", "chat")));
    assert_eq!(answer["error"], "private_chat");
    assert_eq!(answer["result"]["message"], Value::Null);
    // Who may read every chat is told of everything, and the app of nobody to keep it from.
    let all = json!({"ui": page(&ada), "fits": [ON_PAGE]});
    let (withheld, answer) = pressed(&ada_turn, failed("ambiguous", all.clone()));
    assert!(!withheld.to_string().contains(&ada), "{withheld}");
    assert_eq!(
        (&answer["error"], &answer["result"]),
        (&json!("ambiguous"), &all)
    );

    // An app can say beside `ui` whose chat is in front, or in its route alone.
    for (name, chat) in [
        ("active_chat", ada.clone()),
        ("active_route", format!("chats/{ada}")),
    ] {
        let mut app = state(APP, "android", "plain");
        app["ui"] = json!({"route": "chats", "visible_tabs": ["chats"], "composer_text": ON_PAGE});
        app["active_route"] = json!("chats");
        app[name] = json!(chat);
        let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
        assert_eq!(status, 200, "{said}");
        for (turn, reads) in [(&ada_turn, true), (&ben_turn, false)] {
            let as_it = [("X-Clarp-Turn", turn.as_str())];
            let (_, said) = read_as(&host, &as_it, "/client-control/schema");
            let draft = if reads { ON_PAGE } else { PRIVATE };
            assert_eq!(said["ui"]["composer_text"], draft, "{name}");
        }
    }
}

#[test]
fn a_list_of_chats_with_a_private_one_is_not_told_while_nobody_says_whose_it_is() {
    let place = Place::new("app-page-list");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let codex = [("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())];
    let host = place.start_in(OWNER, &[], &codex);
    let ada = bound_agent(&host, "Ada", &own_home(&place, "home-a"));
    let ben = host.new_agent("Ben");
    for (session, id) in [(&ada, "u-1"), (&ben, "u-2")] {
        host.send(session, "hello", id);
        wait_for("the first turn", || host.state(session) == "done");
    }
    let turn = first_turn_token(&place, &agent_id(&host, &ben));
    let (key, _) = pair(&host, "Test phone", "full");
    let mut app = state(APP, "android", "plain");
    app["supported_actions"] = json!(["state.refresh"]);
    app["ui"] = json!({"route": "chats", "visible_tabs": ["chats"]});
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    let mut events = stream(&host, &key);
    std::thread::scope(|scope| {
        let words = ["pod-app", "ui", "show"];
        let used = scope.spawn(|| tool_as(&host, &place.root, &turn, &words));
        let list = json!({"surfaces": [{"id": "chats", "rows": ["Ada", ON_PAGE]}]});
        answers(&host, &key, &mut events, json!({"result": {"ui": list}}));
        let (exit, out, err) = used.join().unwrap();
        assert_eq!(exit, 0, "{out}{err}");
        assert!(!out.contains(ON_PAGE) && out.contains(PRIVATE), "{out}");
    });
}
