//! A form that the person's own agent made, and that bob may change. With
//! bob's words in it, it opens shut in like a page that bob wrote: it takes no
//! answers and says why. It takes them again once the person has had its
//! agent bring back what it was before. A document in HTML is a page as well.
//! Its text is here before anybody has said who wrote it.

use clarp_core::org_client::Turn;

use super::deciding::{agent, has_to_ask};
use super::history::{line, publish, versions};
use super::page::tab_to;
use super::sharing::{is_down, is_up, offered, on, people, readers, shift_s};
use super::things::{card, elsewhere, is_beside, is_open, made, reach};
use super::versions::{get, text};
use super::*;

const FORM: &str = "Boat and lake";
const OURS: &str = "Which lake tomorrow?";
const THEIRS: &str = "Which lake, and when?";
/// What its own agent makes of it after all.
const LAST: &str = "Which lake on Friday?";
const WHY: &str = "Others may have changed this form, so it takes no answers.";

const PAGE: &str = "What to bring";
/// What it says first, what bob makes of it, and then its own agent.
const PACKED: [&str; 3] = ["Two rods.", "Two rods and a net.", "Three rods."];

fn asks(what: &str) -> String {
    format!("<h1>Boat</h1><form><label>{what} <input name=\"lake\"></label></form>")
}

fn form(what: &str) -> Value {
    json!({
        "type": "html_form", "title": FORM, "summary": "For tomorrow.", "version": 1, "content": asks(what),
        "answer_schema": {"type": "object", "properties": {"lake": {"type": "string"}}},
    })
}

fn page(at: usize) -> Value {
    json!({"type": "document", "title": PAGE, "summary": "For the boat.", "version": 1, "content": format!("<h1>Boat</h1><p>{}</p>", PACKED[at])})
}

fn pages() -> Vec<Value> {
    vec![form(OURS), page(0)]
}

fn row(app: &App, at: usize) -> Value {
    app.engine.borrow().artifact_row(&format!("thing-{at}")).map(|row| row.into_owned()).unwrap_or_default()
}

fn counts(app: &App, at: usize) -> u64 {
    row(app, at)["history_revision"].as_u64().unwrap_or_default()
}

/// Whether its computer was told of an agent, each time that an earlier
/// version was to come back.
fn restored() -> Vec<Value> {
    requests("POST", "/artifacts/thing-0/restore").iter().map(|entry| entry["agent_action"].clone()).collect()
}

/// It is open in the browser, and the person can answer it there.
fn is_answered(at: usize, what: &str) {
    let all = elsewhere();
    let shown = get(&all[at]);
    check(shown.starts_with("HTTP/1.1 200") && shown.contains("clarpForm") && shown.contains(what), &format!("it hears the answers to {what:?}"));
    check(!shown.contains(WHY), "and nothing stands over it");
    check(at == 0 || all[at] != all[at - 1], "under an address of its own");
}

/// It is open in the browser in a frame that reaches nothing. What stands
/// around it.
fn is_shut_in(what: &str) -> String {
    let url = elsewhere().pop().unwrap_or_default();
    let (ours, theirs) = (get(&url), get(&format!("{url}/inside")));
    check(ours.starts_with("HTTP/1.1 200") && !ours.contains("clarpForm") && !ours.contains(what), &format!("nothing of it stands outside its frame: {ours}"));
    check(theirs.contains(what) && ["sandbox allow-scripts;", "default-src 'none'"].iter().all(|rule| theirs.contains(rule)), &format!("there it reaches nothing: {theirs}"));
    ours
}

/// From the card that the keyboard is on.
fn bob_can_edit(title: &'static str) -> Vec<Stage> {
    vec![
        when(format!("the keyboard is on {title}"), reach(title), |_, _| shift_s()),
        when("Shift+S opens the sheet", |_, window| is_up(window) && offered(window).contains(&"bob".to_owned()), |_, _| type_text("bo")),
        when("bob is found", |_, window| offered(window) == ["bob"], |_, _| press(Key::Return)),
        when("bob is added", |_, window| people(window) == ["You: Owner", "bob: Can view"], |_, _| {}),
        when("Tab goes to what bob can do", tab_to(on("share-role:1")), |_, _| press(Key::DownArrow)),
        when("Down lets bob edit", |_, window| people(window)[1] == "bob: Can edit", |_, _| ctrl(Key::Return)),
        when(format!("bob can change {title}"), move |_, window| is_down(window) && readers(title) == ["private", "usr_bob edit"], |_, _| {}),
    ]
}

/// Bob changes it, and its computer hears that.
fn by_bob(at: usize, thing: &Value) {
    org_does("alpha", "change_artifact", json!({"titled": thing["title"], "by": "bob", "content": thing["content"]}));
    let heard = control("/__control/artifact-sharing", &json!({"id": format!("thing-{at}"), "hears": true}));
    check(heard.is_ok(), "its computer hears what bob made of it");
}

pub(super) fn walk(_out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|app, _| {
        check(app.engine.borrow().host_mode_info().org_sharing, "the computer shares what it keeps");
    })];
    steps.extend(made(Side::Agent, pages));
    steps.extend([
        when("Ctrl+H goes to the messages", |_, window| report().composer_focused && card(window, FORM).is_some(), |_, _| ctrl("h")),
        when("the keyboard is on the form", reach(FORM), |_, _| type_text("b")),
        when("B opens it in the browser", |_, _| elsewhere().len() == 1, |_, _| is_answered(0, OURS)),
    ]);
    steps.extend(bob_can_edit(FORM));
    steps.extend([
        when("bob changes the form", |_, _| true, |_, _| by_bob(0, &form(THEIRS))),
        when("bob’s version is here", |app, _| counts(app, 0) == 2, |_, _| {}),
        when("the keyboard is on it again", reach(FORM), |_, _| type_text("b")),
        when("B opens what bob made of it", |_, _| elsewhere().len() == 2, |_, _| {
            let ours = is_shut_in(THEIRS);
            check(ours.contains(WHY), &format!("it says why it takes no answers: {ours}"));
            check(!get(&elsewhere()[0]).starts_with("HTTP/1.1 200"), "the page that took answers is over");
            type_text("o");
        }),
        when("O reads it beside the chat", |_, window| is_beside(window) && text(window).contains(THEIRS), |_, _| type_text("h")),
        when("it has two versions", |_, window| versions(window).len() == 2, |_, _| {
            press(Key::DownArrow);
            press(Key::Return);
        }),
        when("the first is shown", |_, window| line(window)[0].starts_with("Version 1,") && text(window).contains(OURS), |_, _| {
            let restore = |turn| agent(turn, "ui.artifactpanel.answer_version", json!({"arg0": 0}));
            let done = restore(Turn::Person);
            check(has_to_ask(&done) && restored().is_empty(), &format!("no agent brings it back because of what somebody else wrote: {done:?}"));
            let done = restore(Turn::Owner);
            check(done.is_ok(), &format!("but for the person it does: {done:?}"));
        }),
        when("it is back", |app, window| line(window)[0] == "Version 1 restored" && counts(app, 0) == 3 && text(window).contains(OURS), |_, _| {
            check(restored() == [json!("1")], &format!("its computer heard that an agent did it: {:?}", restored()));
            type_text("b");
        }),
        when("B opens it with its answers", |_, _| elsewhere().len() == 3, |_, _| {
            is_answered(2, OURS);
            publish(Side::Agent, 0, &form(LAST), true);
        }),
        when("its agent’s next version stands there", |_, window| text(window).contains(LAST), |_, _| type_text("b")),
        when("B opens that one as ever", |_, _| elsewhere().len() == 4, |_, _| is_answered(3, LAST)),
        when("Escape closes the panel", |_, window| {
            if is_open(window) {
                press(Key::Escape);
            }
            !is_open(window) && report().transcript_focused
        }, |_, _| {}),
    ]);
    steps.extend(a_document());
    steps
}

/// What bob wrote in it stays his once it is shared no more.
fn a_document() -> Vec<Stage> {
    let mut steps = bob_can_edit(PAGE);
    steps.extend([
        when("bob changes the document, and then it is shared no more", |_, _| true, |_, _| {
            by_bob(1, &page(1));
            let over = control("/__control/artifact-sharing", &json!({"id": "thing-1", "link": null}));
            check(over.is_ok(), "nobody else can read it");
        }),
        when("what bob made of it stays", |app, _| counts(app, 1) == 2 && row(app, 1)["org_sync"].is_null(), |app, _| {
            check(row(app, 1)["content"] == page(1)["content"], "its text is here already");
        }),
        when("the keyboard is on the document", reach(PAGE), |_, _| type_text("b")),
        when("B opens it shut in", |_, _| elsewhere().len() == 5, |_, _| {
            is_shut_in(PACKED[1]);
            publish(Side::Agent, 1, &page(2), true);
        }),
        when("its agent makes one of its own", |app, _| counts(app, 1) == 3, |_, _| {}),
        when("the keyboard is still on it", reach(PAGE), |_, _| type_text("b")),
        when("B opens that one as the person’s own", |_, _| elsewhere().len() == 6, |_, _| {
            let url = elsewhere().pop().unwrap_or_default();
            let shown = get(&url);
            check(shown.starts_with("HTTP/1.1 200") && shown.contains(PACKED[2]), &format!("it stands there itself: {shown}"));
            check(!get(&format!("{url}/inside")).starts_with("HTTP/1.1 200"), "and in no frame");
        }),
    ]);
    steps
}
