//! A form that the person's own agent made, and that bob may change. With
//! bob's words in it, it opens shut in like a page that bob wrote: it takes no
//! answers and says why. It takes them again once the person has had its
//! agent bring back what it was before.

use clarp_core::org_client::Turn;

use super::deciding::{agent, has_to_ask};
use super::history::{line, publish, versions};
use super::page::tab_to;
use super::sharing::{is_down, is_up, offered, on, people, readers, shift_s};
use super::things::{card, elsewhere, is_beside, made, reach};
use super::versions::{get, text};
use super::*;

const FORM: &str = "Boat and lake";
const OURS: &str = "Which lake tomorrow?";
const THEIRS: &str = "Which lake, and when?";
/// What its own agent makes of it after all.
const LAST: &str = "Which lake on Friday?";
const WHY: &str = "Others may have changed this form, so it takes no answers.";

fn asks(what: &str) -> String {
    format!("<h1>Boat</h1><form><label>{what} <input name=\"lake\"></label></form>")
}

fn form() -> Vec<Value> {
    vec![json!({
        "type": "html_form", "title": FORM, "summary": "For tomorrow.", "version": 1, "content": asks(OURS),
        "answer_schema": {"type": "object", "properties": {"lake": {"type": "string"}}},
    })]
}

fn counts(app: &App) -> u64 {
    app.engine.borrow().artifact_row("thing-0").and_then(|row| row["history_revision"].as_u64()).unwrap_or_default()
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

pub(super) fn walk(_out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|app, _| {
        check(app.engine.borrow().host_mode_info().org_sharing, "the computer shares what it keeps");
    })];
    steps.extend(made(Side::Agent, form));
    steps.extend([
        when("Ctrl+H goes to the messages", |_, window| report().composer_focused && card(window, FORM).is_some(), |_, _| ctrl("h")),
        when("the keyboard is on the form", reach(FORM), |_, _| type_text("b")),
        when("B opens it in the browser", |_, _| elsewhere().len() == 1, |_, _| {
            is_answered(0, OURS);
            shift_s();
        }),
        when("Shift+S opens the sheet", |_, window| is_up(window) && offered(window).contains(&"bob".to_owned()), |_, _| type_text("bo")),
        when("bob is found", |_, window| offered(window) == ["bob"], |_, _| press(Key::Return)),
        when("bob is added", |_, window| people(window) == ["You: Owner", "bob: Can view"], |_, _| {}),
        when("Tab goes to what bob can do", tab_to(on("share-role:1")), |_, _| press(Key::DownArrow)),
        when("Down lets bob edit", |_, window| people(window)[1] == "bob: Can edit", |_, _| ctrl(Key::Return)),
        when("it is shared", |_, window| is_down(window) && readers(FORM) == ["private", "usr_bob edit"], |_, _| {
            org_does("alpha", "change_artifact", json!({"titled": FORM, "by": "bob", "content": asks(THEIRS)}));
            check(control("/__control/artifact-sharing", &json!({"id": "thing-0", "hears": true})).is_ok(), "its computer hears what bob made of it");
        }),
        when("bob’s version is here", |app, _| counts(app) == 2, |_, _| {}),
        when("the keyboard is on it again", reach(FORM), |_, _| type_text("b")),
        when("B opens what bob made of it", |_, _| elsewhere().len() == 2, |_, _| {
            let all = elsewhere();
            let (ours, theirs) = (get(&all[1]), get(&format!("{}/inside", all[1])));
            check(ours.starts_with("HTTP/1.1 200") && ours.contains(WHY), &format!("it says why it takes no answers: {ours}"));
            check(!ours.contains("clarpForm") && !ours.contains(THEIRS), "nothing of it stands outside its frame");
            check(theirs.contains(THEIRS) && ["sandbox allow-scripts;", "default-src 'none'"].iter().all(|rule| theirs.contains(rule)), &format!("there it reaches nothing: {theirs}"));
            check(!get(&all[0]).starts_with("HTTP/1.1 200"), "the page that took answers is over");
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
        when("it is back", |app, window| line(window)[0] == "Version 1 restored" && counts(app) == 3 && text(window).contains(OURS), |_, _| {
            check(restored() == [json!("1")], &format!("its computer heard that an agent did it: {:?}", restored()));
            type_text("b");
        }),
        when("B opens it with its answers", |_, _| elsewhere().len() == 3, |_, _| {
            is_answered(2, OURS);
            let mut next = form().remove(0);
            next["content"] = json!(asks(LAST));
            publish(Side::Agent, 0, &next, true);
        }),
        when("its agent’s next version stands there", |_, window| text(window).contains(LAST), |_, _| type_text("b")),
        when("B opens that one as ever", |_, _| elsewhere().len() == 4, |_, _| is_answered(3, LAST)),
    ]);
    steps
}
