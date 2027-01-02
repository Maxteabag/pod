//! Whose doing a request is. What an agent has the app do says so, however
//! long it waits before it goes; what the person does goes without the mark,
//! also while an agent's command is carried out.
mod common;

use std::time::Duration;

use clarp_core::chat_key::{ChatKey, Session};
use clarp_core::turn_error::TurnError;
use clarp_engine::Engine;
use clarp_net::by_agent::acting;
use common::{Driver, Host};
use serde_json::{Value, json};

const AGENT: &str = "from the agent";
const PERSON: &str = "from the person";

fn rachel() -> Session {
    Session::new("rachel")
}

fn is_marked(request: &Value) -> bool {
    match &request["agent_action"] {
        Value::Null => false,
        mark => {
            assert_eq!(mark, "1");
            true
        }
    }
}

/// Of each request of this kind, whether it said that an agent had it done.
fn marks(host: &Host, method: &str, path: &str) -> Vec<bool> {
    host.requests(method, path).iter().map(is_marked).collect()
}

fn sent(host: &Host) -> Vec<(String, bool)> {
    let text = |request: &Value| request["body"]["text"].as_str().unwrap_or_default().to_owned();
    host.requests("POST", "/send").iter().map(|request| (text(request), is_marked(request))).collect()
}

fn failed(engine: &Engine) -> Vec<(String, String)> {
    let rows = engine.conversation("rachel").map(|c| c.rows()).unwrap_or_default();
    rows.iter().filter(|r| r.delivery_failed).map(|r| (r.id.clone(), r.text.clone())).collect()
}

fn open(host: &Host) -> Driver {
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("the chat is open", |e| e.conversation("rachel").is_some_and(|c| c.rows().len() == 2));
    d
}

#[test]
fn messages_that_wait_for_each_other_stay_whose_they_are() {
    let host = Host::start("by-agent-send");
    let mut d = open(&host);
    acting(true, || d.engine.send_to(&rachel(), AGENT, false));
    d.engine.send_to(&rachel(), PERSON, false);
    acting(true, || d.engine.send_to(&rachel(), "and once more", false));
    // An agent's command is carried out while the answers come in.
    acting(true, || d.until("all three are sent", |_| sent(&host).len() == 3));
    assert_eq!(sent(&host), [(AGENT.into(), true), (PERSON.into(), false), ("and once more".into(), true)]);
    assert!(host.log().iter().filter(|r| r["method"] == "GET").all(|r| !is_marked(r)), "what is only read never says it");
}

#[test]
fn a_message_that_failed_is_sent_again_as_what_it_was() {
    let host = Host::start("by-agent-again");
    let chats = host.dir.join("chats");
    std::fs::create_dir(&chats).unwrap();
    {
        let mut d = Driver::with_transcript_cache(&host.base, &chats);
        d.connect();
        d.until("the chat is open", |e| e.conversation("rachel").is_some_and(|c| c.rows().len() == 2));
        host.control("/__control/fail", json!({"path": "/send", "status": 500, "count": 4}));
        acting(true, || d.engine.send_to(&rachel(), AGENT, false));
        d.engine.send_to(&rachel(), PERSON, false);
        d.until("both failed", |e| failed(e).len() == 2);
        // The person presses both, and they fail once more.
        for (id, _) in failed(&d.engine) {
            d.engine.retry_failed_message("rachel", &id);
        }
        d.until("both failed again", |e| failed(e).len() == 2 && sent(&host).len() == 4);
        let saved = || {
            let files = std::fs::read_dir(&chats).unwrap().flatten();
            files.filter_map(|f| std::fs::read_to_string(f.path()).ok()).any(|text| text.contains(AGENT) && text.contains(PERSON))
        };
        d.until("both are saved", |_| saved());
        d.settle(Duration::from_millis(300));
    }
    let mut d = Driver::with_transcript_cache(&host.base, &chats);
    d.connect();
    d.until("both are still there", |e| failed(e).len() == 2);
    for (id, _) in failed(&d.engine) {
        d.engine.retry_failed_message("rachel", &id);
    }
    d.until("both are sent", |e| failed(e).is_empty() && sent(&host).len() == 6);
    for (text, marked) in sent(&host) {
        assert_eq!(marked, text == AGENT, "{text}");
    }
}

#[test]
fn a_persons_failed_message_becomes_an_agents_when_an_agent_sends_it_again() {
    let host = Host::start("by-agent-takes-over");
    let mut d = open(&host);
    host.control("/__control/fail", json!({"path": "/send", "status": 500, "count": 1}));
    d.engine.send_to(&rachel(), PERSON, false);
    d.until("it failed", |e| failed(e).len() == 1);
    let (id, _) = failed(&d.engine).remove(0);
    acting(true, || d.engine.retry_failed_message("rachel", &id));
    d.until("it is sent", |_| sent(&host).len() == 2);
    assert_eq!(sent(&host), [(PERSON.into(), false), (PERSON.into(), true)]);
}

#[test]
fn a_draft_stays_an_agents_until_nothing_of_it_is_left() {
    let host = Host::start("by-agent-draft");
    let mut d = open(&host);
    let mut count = 0;
    // (what the agent leaves in the composer, how the person goes on, whether it is still the agent's)
    for (left, then, agents) in [
        ("The plan is ready.", &["The plan is ready."][..], true),
        ("The plan is ready.", &["The plan is ready. Is it?"], true),
        ("The plan is ready.", &["The plan is"], true),
        ("The plan is ready.", &["", "My own words"], false),
        ("The plan is ready.", &["My own words"], false),
        ("", &["My own words"], false),
    ] {
        acting(true, || d.engine.set_draft(&ChatKey::Agent(rachel()), left));
        for text in then {
            d.engine.set_draft(&ChatKey::Agent(rachel()), text);
        }
        let text = then.last().unwrap();
        assert!(d.engine.send_composer(&rachel(), text, false));
        count += 1;
        d.until("it is sent", |_| sent(&host).len() == count);
        assert_eq!(sent(&host).pop().unwrap(), ((*text).to_owned(), agents), "{left:?}, then {then:?}");
        // The next one is written anew.
        d.engine.set_draft(&ChatKey::Agent(rachel()), PERSON);
        assert!(d.engine.send_composer(&rachel(), PERSON, false));
        count += 1;
        d.until("the next is sent", |_| sent(&host).len() == count);
        assert_eq!(sent(&host).pop().unwrap(), (PERSON.to_owned(), false), "after {then:?}");
    }
    // Another chat's draft says nothing of this one, and an agent that presses Send is who sends.
    acting(true, || d.engine.set_draft(&ChatKey::Agent(Session::new("mike")), AGENT));
    d.engine.set_draft(&ChatKey::Agent(rachel()), PERSON);
    acting(true, || assert!(d.engine.send_composer(&rachel(), PERSON, false)));
    d.engine.set_draft(&ChatKey::Agent(rachel()), PERSON);
    assert!(d.engine.send_composer(&rachel(), PERSON, false));
    d.until("both are sent", |_| sent(&host).len() == count + 2);
    assert_eq!(sent(&host)[count..], [(PERSON.into(), true), (PERSON.into(), false)]);
}

fn with_waiting_messages(name: &str) -> (Host, Driver) {
    let host = Host::start(name);
    host.control("/__control/queue-steer", json!({"on": true}));
    host.control("/__control/agent", json!({"session": "rachel", "set": {"busy": true, "latest_state": "thinking"}}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("steering is offered", |e| e.turn_queue_steer("rachel"));
    d.engine.load_turn_queue("rachel");
    d.until("two messages wait", |e| !e.turn_queue_loading() && e.turn_queue("rachel").len() == 2);
    (host, d)
}

#[test]
fn every_step_with_a_waiting_message_says_who_has_it_done() {
    for agents in [true, false] {
        let (host, mut d) = with_waiting_messages("by-agent-queue");
        acting(agents, || d.engine.update_queued_turn("q1", "sooner"));
        d.until("it is edited", |e| e.turn_queue("rachel").first().is_some_and(|i| i["text"] == "sooner"));
        assert_eq!(marks(&host, "PUT", "/turn-queue/q1"), [agents]);
        // The turn cannot take it, and the app goes on by itself, while
        // somebody else has it do something.
        host.control("/__control/fail", json!({"path": "/turn-queue/q1/steer", "status": 409}));
        acting(agents, || d.engine.send_queued_turn("q1"));
        acting(!agents, || d.until("the turn is taken over", |e| e.turn_queue("rachel").len() == 1));
        assert_eq!(marks(&host, "POST", "/turn-queue/q1/steer"), [agents]);
        assert_eq!(marks(&host, "POST", "/turn-queue/q1/take-over"), [agents]);
        acting(agents, || d.engine.delete_queued_turn("q2"));
        d.until("it is deleted", |e| e.turn_queue("rachel").is_empty() && !e.turn_queue_loading());
        assert_eq!(marks(&host, "DELETE", "/turn-queue/q2"), [agents]);
    }
}

#[test]
fn a_press_on_the_line_of_waiting_messages_goes_on_as_it_began() {
    for agents in [true, false] {
        let (host, mut d) = with_waiting_messages("by-agent-chip");
        host.control("/__control/turn-queue", json!({"session": "rachel", "announce": false, "items": [
            {"queue_id": "oldest", "origin": "user", "text": "the oldest"},
            {"queue_id": "q2", "origin": "user", "text": "a newer one"},
        ]}));
        host.control("/__control/fail", json!({
            "path": "/turn-queue/q2/steer", "status": 409,
            "response": {"code": "not_steerable", "error": "This turn cannot take a message now."},
        }));
        assert!(acting(agents, || d.engine.act_on_queue_chip("rachel", Some("q2"))));
        acting(!agents, || d.until("it is done", |e| !e.turn_queue_acting("rachel") && !e.turn_queue_loading()));
        assert_eq!(marks(&host, "POST", "/turn-queue/q2/steer"), [agents]);
        assert_eq!(marks(&host, "POST", "/turn-queue/oldest/take-over"), [agents]);
    }
}

#[test]
fn a_waiting_message_that_is_put_back_is_what_it_was() {
    for agents in [true, false] {
        let (host, mut d) = with_waiting_messages("by-agent-undo");
        acting(agents, || d.engine.send_to(&rachel(), "wait for me", true));
        d.until("it is sent", |_| sent(&host).len() == 1);
        let id = host.requests("POST", "/send")[0]["body"]["client_msg_id"].clone();
        host.control("/__control/turn-queue", json!({"session": "rachel", "items": [
            {"queue_id": "q9", "origin": "user", "text": "wait for me", "client_msg_id": id},
        ]}));
        d.engine.load_turn_queue("rachel");
        d.until("it waits", |e| !e.turn_queue_loading() && e.turn_queue("rachel").iter().any(|i| i["queue_id"] == "q9"));
        // The person takes it out, and puts it back.
        d.engine.delete_queued_turn("q9");
        d.until("it is out", |e| e.queued_turn_removed("rachel"));
        d.engine.restore_removed_turn("rachel");
        d.until("it is back", |_| sent(&host).len() == 2);
        assert_eq!(marks(&host, "DELETE", "/turn-queue/q9"), [false]);
        assert_eq!(sent(&host), [("wait for me".into(), agents), ("wait for me".into(), agents)]);
    }
}

#[test]
fn an_answer_is_the_doing_of_whoever_presses() {
    let host = Host::start("by-agent-answers");
    let asked = ["away-agent", "away-person"].map(|id| {
        json!({"id": id, "decision_id": id, "session": "rachel", "kind": "decision", "revision": 1})
    });
    host.control("/__control/attention", json!({"items": asked}));
    let mut d = open(&host);
    d.until("both questions are listed", |e| e.attention_count() == 2);
    let broken = |message: &str| {
        TurnError::from_json(&json!({
            "code": "overloaded", "message_id": message, "text": "The provider is busy.",
            "actions": [{"id": "retry", "label": "Try again"}],
        }))
        .unwrap()
    };
    for agents in [true, false] {
        let who = if agents { "agent" } else { "person" };
        let error = broken(who);
        acting(agents, || {
            d.engine.resolve_decision(&format!("yes-{who}"), "yes", 1);
            d.engine.dismiss_attention(&format!("away-{who}"), 1);
            d.engine.submit_html_form(&format!("form-{who}"), json!(1), json!({"q": "a"}));
            d.engine.turn_retry("rachel", &error, &error.actions[0]);
        });
        let paths = [
            format!("/decisions/yes-{who}/resolve"),
            format!("/decisions/away-{who}/dismiss"),
            format!("/artifacts/form-{who}/submit"),
        ];
        d.until("all of it is sent", |_| {
            paths.iter().all(|path| !host.requests("POST", path).is_empty())
                && host.requests("POST", "/turn-retry").iter().any(|r| r["body"]["message_id"] == who)
        });
        for path in paths {
            assert_eq!(marks(&host, "POST", &path), [agents], "{path}");
        }
    }
    assert_eq!(marks(&host, "POST", "/turn-retry"), [true, false]);
}
