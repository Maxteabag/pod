//! The person leaves sharing to their agents. What their own computer keeps
//! goes through it, and it asks them first, in the chat with that agent. The
//! sheet says so, and where they press themselves nobody is asked.

use clarp_core::org_client::{Act, Turn};

use super::deciding::{agent, is_let};
use super::sharing::{TIDES, TIDES_ID, is_down, is_up, note, offered, people, readers, there};
use super::*;

/// What their computer was told of who asks, with each change of who can read
/// it.
fn marks(app: &App) -> Vec<Value> {
    requests("PUT", &format!("/orgs/org_alpha/artifacts/{}/sharing", there(app, TIDES_ID))).iter().map(|entry| entry["agent_action"].clone()).collect()
}

/// An agent does this on the sheet, and nothing stops it.
fn does(command: &str, params: Value) {
    let done = agent(Turn::Other, command, params);
    check(done.is_ok(), &format!("{command}: {done:?}"));
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the person leaves sharing to their agents", |_, window| window.get_surface() == "chats" && window.get_overlay().is_empty(), |app, _| {
            check(marks(app).is_empty(), "who can read the table was not changed since it is shared");
            org_does("alpha", "own", json!({"agents_may": {"share": "always"}}));
        }),
        when("one of them opens the sheet", |app, _| is_let(app, Act::Share, Turn::Other), |_, _| does("ui.share.open", json!({"arg0": TIDES_ID}))),
        when("it looks for somebody to add", |_, window| is_up(window) && people(window) == ["You: Owner", "bob: Can view"], |_, _| does("ui.share.look_for", json!({"arg0": "car"}))),
        when("carol is there to be added", |_, window| offered(window) == ["carol"], |_, _| does("ui.share.add", json!({"arg0": 0}))),
        when("it shares the table with carol", |_, window| people(window) == ["You: Owner", "carol: Can view", "bob: Can view"], |_, _| does("ui.share.apply", json!({}))),
        when("the sheet says that the person is asked", |_, window| note(window).1, move |app, window| {
            check(note(window).0 == "This waits for your answer in your agent’s chat.", &format!("in words: {:?}", note(window)));
            check(is_up(window) && readers(TIDES) == ["private", "usr_bob view"], &format!("nobody new can read it yet: {:?}", readers(TIDES)));
            check(marks(app) == [json!("1")], &format!("their computer knows that it was an agent: {:?}", marks(app)));
            shot(&out, "sharing-waits");
            ctrl(Key::Return);
        }),
        when("their own press does it at once", |_, window| is_down(window), |app, _| {
            check(readers(TIDES) == ["private", "usr_bob view", "usr_carol view"], &format!("carol can read it: {:?}", readers(TIDES)));
            check(marks(app) == [json!("1"), Value::Null], &format!("and no agent is named for it: {:?}", marks(app)));
        }),
    ]
}
