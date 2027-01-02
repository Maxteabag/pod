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
    assert_eq!(history[0]["result"], json!({"message": "say more"}));
    // Nor are they on the disk.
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
        let mut uses = |words: &[&str], told: &[(&str, Value)]| {
            std::thread::scope(|scope| {
                let used = scope.spawn(|| tool_as(&host, &place.root, turn, words));
                for (action, params) in told {
                    let answer = json!({"result": {"ui": page(&ada)}});
                    let command = answers(&host, &key, &mut events, answer);
                    assert_eq!(command["action"], *action);
                    assert_eq!(command["params"], *params);
                }
                let (exit, out, err) = used.join().unwrap();
                assert_eq!(exit, 0, "{out}{err}");
                assert!(
                    out.starts_with(if reads { "Chats > " } else { PRIVATE }),
                    "{out}"
                );
                assert_eq!(out.contains(ON_PAGE), reads, "{out}");
                assert_eq!(out.contains("\"Send\" button"), reads, "{out}");
            });
        };
        let shows = ("state.refresh", json!({}));
        uses(&["pod-app", "ui", "show"], std::slice::from_ref(&shows));
        // Without a list it is the one in front, which the app is asked for first.
        let press = ["pod-app", "ui", "press", "Send"];
        uses(
            &press,
            &[
                shows,
                ("ui.row_open", json!({"surface": "chat", "row": "Send"})),
            ],
        );
    }
}
