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
    app["supported_actions"] = json!([
        "state.refresh",
        "ui.row_open",
        "ui.row_write",
        "keyboard.perform"
    ]);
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

/// A chat that only its own agent may read, and a plain one, with a turn of each.
fn private_and_plain(name: &str) -> (Place, Host, [String; 2], [String; 2]) {
    two_chats(name, true)
}

fn two_chats(name: &str, is_private: bool) -> (Place, Host, [String; 2], [String; 2]) {
    let place = Place::new(name);
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let codex = [("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())];
    let host = place.start_in(OWNER, &[], &codex);
    let ada = if is_private {
        bound_agent(&host, "Ada", &own_home(&place, "home-a"))
    } else {
        host.new_agent("Ada")
    };
    let chats = [ada, host.new_agent("Ben")];
    for (session, id) in chats.iter().zip(["u-1", "u-2"]) {
        host.send(session, "hello", id);
    }
    for session in &chats {
        wait_for("each first turn", || host.state(session) == "done");
    }
    let turns = [0, 1].map(|at: usize| first_turn_token(&place, &agent_id(&host, &chats[at])));
    (place, host, chats, turns)
}

/// An agent has the app do something, in its turn. Answers the command.
fn has_it_do(host: &Host, turn: &str, asks: &Value) -> Value {
    let as_it = [("X-Clarp-Turn", turn), ("Content-Type", "application/json")];
    let body = asks.to_string();
    let said = fetch(host, &host.token, "POST", COMMANDS, &as_it, body.as_bytes());
    assert_eq!(said.status, 200);
    serde_json::from_slice::<Value>(&said.body).unwrap()["commands"][0].clone()
}

/// An agent presses on the page, and the app answers that. What the app was told to keep from it,
/// and what it heard.
fn presses(
    host: &Host,
    key: &str,
    events: &mut BufReader<TcpStream>,
    turn: &str,
    answer: Value,
) -> (Value, Value) {
    let asks = json!({"target": APP, "action": "ui.row_open", "wait_ms": 15000,
        "params": {"surface": "chat", "row": "what"}});
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| has_it_do(host, turn, &asks));
        let told = answers(host, key, events, answer);
        (told["withheld"].clone(), sent.join().unwrap())
    })
}

fn failed(error: &str, result: Value) -> Value {
    json!({"status": "failed", "error": error, "result": result})
}

#[test]
fn what_the_page_says_and_what_was_typed_reach_who_asked_and_are_not_kept() {
    let place = Place::new("app-page-words");
    let host = place.start_with_token(OWNER);
    let features = host.get("/server-info")["contract"]["features"].clone();
    assert_eq!(features["client_control_page_words"], 400);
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
    let (place, host, [ada, ben], [ada_turn, ben_turn]) = private_and_plain("app-page-private");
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
    let mut pressed = |turn: &str, answer: Value| presses(&host, &key, &mut events, turn, answer);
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
    let (place, host, _, [_, turn]) = private_and_plain("app-page-list");
    let (key, _) = pair(&host, "Test phone", "full");
    let mut app = state(APP, "android", "plain");
    app["supported_actions"] = json!(["state.refresh"]);
    app["ui"] = json!({"route": "chats", "visible_tabs": ["chats"]});
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    let mut events = stream(&host, &key);
    let words = ["pod-app", "ui", "show"];
    std::thread::scope(|scope| {
        let used = scope.spawn(|| tool_as(&host, &place.root, &turn, &words));
        let list = json!({"surfaces": [{"id": "chats", "rows": ["Ada", ON_PAGE]}]});
        answers(&host, &key, &mut events, json!({"result": {"ui": list}}));
        let (exit, out, err) = used.join().unwrap();
        assert_eq!(exit, 0, "{out}{err}");
        assert!(!out.contains(ON_PAGE) && out.contains(PRIVATE), "{out}");
    });
}

#[test]
fn a_page_that_is_of_no_chat_is_told_to_everybody_and_one_that_nobody_says_it_of_is_not() {
    let (_place, host, [ada, _], [_, turn]) = private_and_plain("app-page-of-none");
    let key = phone(&host, &ada);
    let mut events = stream(&host, &key);
    for (session, reads) in [(json!(""), true), (json!(" "), true), (Value::Null, false)] {
        let mut ui = page("");
        ui["surfaces"][0]["session"] = session;
        let asks = json!({"target": APP, "action": "state.refresh", "wait_ms": 15000});
        let shown = std::thread::scope(|scope| {
            let sent = scope.spawn(|| has_it_do(&host, &turn, &asks));
            answers(&host, &key, &mut events, json!({"result": {"ui": ui}}));
            sent.join().unwrap()
        });
        assert_eq!(shown["result"]["ui"] == ui, reads, "{shown}");
        assert_eq!(shown.to_string().contains(ON_PAGE), reads, "{shown}");
        let result = json!({"ui": ui, "message": ON_PAGE});
        let (_, answer) = presses(&host, &key, &mut events, &turn, failed("off", result));
        assert_eq!(answer.to_string().contains(ON_PAGE), reads, "{answer}");
        let error = if reads { "off" } else { "private_chat" };
        assert_eq!(answer["error"], error);
    }
}

#[test]
fn what_was_written_for_a_chat_is_told_only_to_who_may_read_it() {
    let (place, host, [ada, ben], [ada_turn, ben_turn]) = private_and_plain("app-page-written");
    let (key, _) = pair(&host, "Test phone", "full");
    let mut app = state(APP, "android", "plain");
    app["supported_actions"] = json!([
        "composer.set",
        "composer.append",
        "composer.send",
        "agent.prompt",
        "later.command"
    ]);
    // By what the app last said the plain chat is in front. Nobody knows whether it still is.
    app["ui"] = json!({"route": "chats", "visible_tabs": ["chats"], "active_chat": ben});
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    let (for_ben, bens_own) = ("written-for-ben", "written-by-ben");
    let sent = [
        (&ada_turn, "composer.set", json!({"text": TYPED})),
        (&ada_turn, "composer.append", json!({"text": TYPED})),
        (&ada_turn, "composer.send", json!({"text": TYPED})),
        (
            &ada_turn,
            "agent.prompt",
            json!({"session": ada, "prompt": TYPED}),
        ),
        (
            &ada_turn,
            "agent.prompt",
            json!({"session": ben, "prompt": for_ben}),
        ),
        (
            &ada_turn,
            "later.command",
            json!({"id": "a-thing", "on": true, "words": [TYPED]}),
        ),
        (&ben_turn, "composer.append", json!({"text": bens_own})),
    ]
    .map(|(turn, action, params)| {
        let asks = json!({"target": APP, "action": action, "params": params});
        let command = has_it_do(&host, turn, &asks);
        // Who wrote it hears what it wrote.
        assert_eq!(command["params"], params);
        command["command_id"].as_str().unwrap().to_owned()
    });

    let looks = |path: &str| {
        for (turn, reads) in [(&ada_turn, true), (&ben_turn, false)] {
            let (status, all) = read_as(&host, &[("X-Clarp-Turn", turn.as_str())], path);
            assert_eq!(status, 200, "{all}");
            let all = all["commands"].to_string();
            assert_eq!(
                all.matches(TYPED).count(),
                if reads { 5 } else { 0 },
                "{all}"
            );
            assert!(all.contains(for_ben), "{all}");
            if !reads {
                assert_eq!(all.matches(PRIVATE).count(), 5, "{all}");
                assert!(all.contains("a-thing"), "{all}");
                assert!(all.contains(bens_own), "{all}");
            }
        }
        let as_ben = [("X-Clarp-Turn", ben_turn.as_str())];
        for (at, id) in sent.iter().enumerate() {
            let (status, one) = read_as(&host, &as_ben, &format!("{COMMANDS}/{id}"));
            assert_eq!(status, 200, "{one}");
            let withheld = at != 4 && at != 6;
            assert_eq!(one.to_string().contains(PRIVATE), withheld, "{one}");
            assert!(!one.to_string().contains(TYPED), "{one}");
        }
        let words = ["pod-app", "history", "--json"];
        let (exit, out, err) = tool_as(&host, &place.root, &ben_turn, &words);
        assert_eq!(exit, 0, "{out}{err}");
        assert!(!out.contains(TYPED) && out.contains(for_ben), "{out}");
    };
    looks(PENDING);
    looks("/client-control/history");
    // The app is told the whole of it, and what it did is told as before.
    let (_, waits) = host.ask_as(&key, "GET", PENDING, None);
    assert_eq!(waits.to_string().matches(TYPED).count(), 5, "{waits}");
    for id in &sent {
        // An app can repeat what it was told, where it worked and where it did not.
        let mut done = failed("no such thing", json!({"message": "not for everybody"}));
        done["device_id"] = json!(APP);
        let path = format!("{COMMANDS}/{id}/receipt");
        assert_eq!(host.ask_as(&key, "POST", &path, Some(&done)).0, 200);
    }
    looks("/client-control/history");
    let as_ben = [("X-Clarp-Turn", ben_turn.as_str())];
    let (_, one) = read_as(&host, &as_ben, &format!("{COMMANDS}/{}", sent[0]));
    assert_eq!(one["status"], "failed");
    assert_eq!(
        (&one["result"], &one["error"]),
        (&json!({}), &json!("private_chat"))
    );
}

#[test]
fn what_is_written_to_a_person_is_told_to_who_sent_it_and_to_the_user() {
    let (_place, host, _, [ada_turn, ben_turn]) = two_chats("app-page-person", false);
    let (key, _) = pair(&host, "Test phone", "full");
    let mut app = state(APP, "ios", "plain");
    app["supported_actions"] = json!(["org.dm.send", "composer.set"]);
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    let sends = json!({"target": APP, "action": "org.dm.send",
        "params": {"user_id": "usr_bob", "text": TYPED}});
    let sent = has_it_do(&host, &ada_turn, &sends);
    assert_eq!(sent["params"], sends["params"]);
    // No chat is private here, and so what is for a chat is told to every agent as before.
    let drafts = json!({"target": APP, "action": "composer.set", "params": {"text": ON_PAGE}});
    has_it_do(&host, &ada_turn, &drafts);
    let id = sent["command_id"].as_str().unwrap();
    let one = format!("{COMMANDS}/{id}");
    let looks = |path: &str| {
        for (turn, reads) in [
            (Some(&ada_turn), true),
            (Some(&ben_turn), false),
            (None, true),
        ] {
            let as_it = turn.map(|turn| ("X-Clarp-Turn", turn.as_str()));
            let (status, said) = read_as(&host, as_it.as_slice(), path);
            assert_eq!(status, 200, "{said}");
            let said = said.to_string();
            assert_eq!(said.contains(TYPED), reads, "{path}: {said}");
            assert_eq!(said.contains(ON_PAGE), path != one, "{path}: {said}");
        }
    };
    for path in [PENDING, "/client-control/history", &one] {
        looks(path);
    }
    assert_eq!(super::attribution::receipt(&host, &key, id), 200);
    for path in ["/client-control/history", &one] {
        looks(path);
    }
}

#[test]
fn what_plays_and_what_is_searched_for_have_no_words_for_who_may_not_read_every_chat() {
    let (_place, host, [ada, _], [ada_turn, ben_turn]) = private_and_plain("app-page-plays");
    let key = phone(&host, &ada);
    let plays =
        json!({"state": "playing", "title": ON_PAGE, "artifact_id": "aud-1", "position_sec": 12.5});
    let mut app = state(APP, "android", "plain");
    app["supported_actions"] = json!(["audio.status"]);
    app["ui"] = json!({"route": "chats", "visible_tabs": ["chats"],
        "search_query": TYPED, "audio_playback": plays});
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    let mut hidden = plays.clone();
    hidden["title"] = json!(PRIVATE);
    let mut events = stream(&host, &key);
    let asks = json!({"target": APP, "action": "audio.status", "wait_ms": 15000});
    for (turn, reads) in [(&ada_turn, true), (&ben_turn, false)] {
        let told = if reads { &plays } else { &hidden };
        let as_it = [("X-Clarp-Turn", turn.as_str())];
        let (_, said) = read_as(&host, &as_it, &format!("/client-control/devices/{APP}/ui"));
        assert_eq!(&said["ui"]["audio_playback"], told);
        let query = if reads { TYPED } else { PRIVATE };
        assert_eq!(said["ui"]["search_query"], query);
        for path in ["devices", &format!("devices/{APP}/state"), "schema"] {
            let (_, said) = read_as(&host, &as_it, &format!("/client-control/{path}"));
            let said = said.to_string();
            assert_eq!(said.contains(ON_PAGE), reads, "{path}: {said}");
            assert_eq!(said.contains(TYPED), reads, "{path}: {said}");
        }
        let answer = std::thread::scope(|scope| {
            let sent = scope.spawn(|| has_it_do(&host, turn, &asks));
            answers(&host, &key, &mut events, json!({"result": plays}));
            sent.join().unwrap()
        });
        assert_eq!(&answer["result"], told);
        // Later too, also of what it had asked itself.
        let (_, said) = read_as(&host, &as_it, "/client-control/history");
        for command in said["commands"].as_array().unwrap() {
            assert_eq!(&command["result"], told);
        }
    }
    let history = host.get("/client-control/history");
    assert_eq!(history["commands"][0]["result"], plays);
}

#[test]
fn a_key_has_the_chats_that_its_agent_may_not_read_and_another_command_has_not() {
    let (_place, host, [ada, _], [_, ben_turn]) = private_and_plain("app-page-keys");
    let key = phone(&host, &ada);
    let mut events = stream(&host, &key);
    let mut told = |turn: &str, action: &str, params: Value| {
        let asks = json!({"target": APP, "action": action, "params": params});
        let answer = has_it_do(&host, turn, &asks);
        (event(&mut events), answer)
    };

    let (press, answer) = told(
        &ben_turn,
        "keyboard.perform",
        json!({"id": "composer.send"}),
    );
    assert_eq!(press["withheld"], json!([ada]));
    // It is not over when a page is: a key waits for the app as it always did.
    assert_eq!(press["expires_at_ms"], Value::Null);
    // The app that fetches it later is told too. Who asked is not, now or afterwards.
    let (_, waits) = host.ask_as(&key, "GET", PENDING, None);
    assert_eq!(waits["commands"][0]["withheld"], json!([ada]), "{waits}");
    let as_ben = [("X-Clarp-Turn", ben_turn.as_str())];
    let (_, kept) = read_as(&host, &as_ben, "/client-control/history");
    assert_eq!(kept["commands"][0]["action"], "keyboard.perform", "{kept}");
    assert!(!answer.to_string().contains(&ada), "{answer}");
    assert!(!kept.to_string().contains(&ada), "{kept}");
    let (asks, _) = told(&ben_turn, "state.refresh", json!({}));
    assert_eq!(asks["withheld"], Value::Null);
}

#[test]
fn an_expired_delivered_press_keeps_marking_its_phone_until_its_receipt() {
    let (_place, host, [ada, _], [_, ben_turn]) = private_and_plain("app-page-expired-tail");
    let key = phone(&host, &ada);
    let mut events = stream(&host, &key);
    let (status, asked) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({"session": ada, "question": "Proceed?"})),
    );
    assert_eq!(status, 201, "{asked}");
    let decision_id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let resolve = format!("/decisions/{decision_id}/resolve");

    let asks = json!({
        "target": APP,
        "action": "ui.row_open",
        "params": {"row": "Accept"},
        "wait_ms": 300,
    });
    let answer = has_it_do(&host, &ben_turn, &asks);
    let delivered = event(&mut events);
    let id = delivered["command_id"].as_str().unwrap();
    assert_eq!(answer["command_id"], id);
    assert_eq!(answer["status"], "failed", "{answer}");
    assert_eq!(answer["error"], "expired", "{answer}");

    // Past the short wait (400 ms+) with no receipt, an unmarked card answer is still treated as
    // coming during the command and refused.
    std::thread::sleep(std::time::Duration::from_millis(150));
    let (status, refused) = host.ask_as(
        &key,
        "POST",
        &resolve,
        Some(&json!({"expected_revision": 1, "choice": "accepted"})),
    );
    assert_eq!(status, 403, "{refused}");

    // The late receipt still answers 409, and clears the expired mark so the owner's own answer
    // succeeds afterwards.
    assert_eq!(super::attribution::receipt(&host, &key, id), 409);
    let (status, ok) = host.ask_as(
        &key,
        "POST",
        &resolve,
        Some(&json!({"expected_revision": 1, "choice": "accepted"})),
    );
    assert_eq!(status, 200, "{ok}");
}
