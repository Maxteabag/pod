//! Somebody comes into an organization by its link: what is sent before they
//! press, what they read about calls first, and what is asked, once, of a
//! member who joined another one before. And then, what somebody can do whose
//! computer was not let in yet.

use clarp_core::org_client::{Standing, Turn};
use slint::ComponentHandle;

use super::deciding::{agent, has_to_ask};
use super::page::tab_to;
use super::*;
use crate::{AccountBridge, OrgBridge, OrgGovBridge};

/// It counts once, and the script looks for it in everything the app wrote.
const CODE: &str = "invite-alpha";

fn link() -> String {
    format!("{}/join#org_id=org_alpha&code={CODE}", fixture("alpha", "url"))
}

fn paths(word: &str) -> Vec<String> {
    asked(word).iter().map(|entry| entry["path"].as_str().unwrap_or_default().to_owned()).collect()
}

fn answers(word: &str) -> Vec<Value> {
    with_method(word, "PUT", "/v1/me/transcription-consent").into_iter().map(|entry| entry["body"].clone()).collect()
}

fn standing(app: &App, name: &str) -> Option<Standing> {
    let people = app.people.borrow();
    let org = people.organizations().iter().find(|org| org.name == name)?.key.clone();
    people.standing(&org)?.answer
}

/// What is drawn under this name says so much.
fn says(id: &str) -> String {
    element(id).filter(|one| one.size().width > 0.0).and_then(|one| one.accessible_label()).unwrap_or_default().to_string()
}

/// What an agent is told that the page asks the member to agree to, and by
/// which command.
fn told(app: &App, window: &AppWindow) -> (String, String) {
    let (_, page) = crate::org_view::commands::describe(&app.engine.borrow(), &app.people.borrow(), window);
    let said = |name: &str| page["agreement"][name].as_str().unwrap_or_default().to_owned();
    (said("command"), said("text"))
}

/// What is said of the member's computer there, once nothing is asked any more.
fn about_computer(window: &AppWindow) -> String {
    let work = window.global::<OrgGovBridge>();
    if work.get_managed_host_busy() { String::new() } else { work.get_managed_host_status().to_string() }
}

/// A computer that was not let in yet gets none that runs for its member
/// alone. That is no missing right: it says what helps, and somebody without
/// another device can go on from there.
fn waits(out: &str) -> Vec<Stage> {
    let (out, later) = (out.to_owned(), out.to_owned());
    let asked_for = || posted("alpha", "/v1/me/host").len();
    let fresh = || posted("alpha", "/v1/me/devices/start-fresh").len();
    vec![
        when("the page is closed", |_, window| window.get_overlay().is_empty(), |_, window| {
            org_does("alpha", "device", json!({"id": "dev_desktop", "set": {"private_from_ms": null}}));
            let done = commanded("org.switch", json!({"org_id": "org_alpha"}));
            check(done.is_ok(), &format!("{:?}", done.err()));
            window.global::<OrgBridge>().invoke_select_tab("setup".into());
        }),
        when("one's own computer can be asked for", |_, window| window.global::<OrgBridge>().get_org_id() == "org_alpha" && drawn("overview-computer").is_some(), |_, _| {
            check(click("overview-computer"), "the button takes the click");
        }),
        when("it says what helps", |_, window| !about_computer(window).is_empty(), move |_, window| {
            check(about_computer(window) == "Allow this computer on a device you already use.", &format!("{:?}", about_computer(window)));
            check(window.global::<OrgBridge>().get_error_message().is_empty(), &format!("it is no missing right: {:?}", window.global::<OrgBridge>().get_error_message()));
            check(asked_for() == 1 && drawn("overview-start-fresh").is_none(), "there is a device to do it on");
            shot(&out, "join-waits");
            org_does("alpha", "forget_device", json!({"id": "dev_phone"}));
            check(click("overview-computer"), "it can be asked for again");
        }),
        when("without another device one can go on", |_, _| drawn("overview-start-fresh").is_some(), move |_, window| {
            check(about_computer(window).contains("no other device") && asked_for() == 2, &format!("{:?}", about_computer(window)));
            shot(&later, "join-waits-alone");
            let done = commanded("ui.orggov.start_fresh", json!({}));
            check(is_refused(&done) && fresh() == 0, &format!("no agent decides that: {done:?}"));
            check(click("overview-start-fresh"), "the button takes the click");
        }),
        when("and the computer is asked for by itself", move |_, window| asked_for() == 3 && !about_computer(window).is_empty(), move |_, window| {
            check(about_computer(window).starts_with("Ask your organization"), &format!("now it is theirs to give: {:?}", about_computer(window)));
            check(fresh() == 1 && drawn("overview-start-fresh").is_none(), "nothing is offered any more");
        }),
    ]
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = comes_in(out);
    steps.extend(waits(out));
    steps.extend(is_brought_in());
    steps
}

/// The member has signed out, and an agent of theirs brings them in again. The
/// organization has to know that it is not them.
fn is_brought_in() -> Vec<Stage> {
    const AGAIN: &str = "invite-again";
    let page = |window: &AppWindow| (window.global::<OrgBridge>().get_org_id() == "org_alpha", window.global::<OrgBridge>().get_signed_in());
    let error = |window: &AppWindow| window.global::<OrgBridge>().get_error_message().to_string();
    let came = || posted("alpha", "/v1/auth/join");
    let yes = || agent(Turn::Owner, "ui.org.submit_join", json!({}));
    vec![
        when("the member is there", move |_, window| page(window) == (true, true), |_, window| {
            window.global::<OrgBridge>().invoke_sign_out();
        }),
        when("they sign out", move |_, window| page(window) == (true, false) && !with_method("alpha", "DELETE", "/v1/devices/dev_desktop").is_empty(), move |_, _| {
            org_does("alpha", "invite", json!({"code": AGAIN}));
            org_does("alpha", "capabilities", json!({"without": ["acts_by_agent"]}));
            let done = agent(Turn::Owner, "org.join", json!({"link": format!("{}/join#org_id=org_alpha&code={AGAIN}", fixture("alpha", "url"))}));
            check(done.is_ok(), &format!("an agent fills in the form: {done:?}"));
        }),
        when("the form is there", |_, window| !window.global::<OrgBridge>().get_busy() && drawn("org-invite-join").is_some(), move |_, _| {
            let done = yes();
            check(done.is_ok(), &format!("and asks what joining means: {done:?}"));
        }),
        when("it has the words for the member", |app, window| drawn("org-join-agreement").is_some() && told(app, window).0 == "ui.org.submit_join", move |_, _| {
            let done = yes();
            check(done.is_ok(), &format!("they said yes to it: {done:?}"));
        }),
        when("an organization that would take it for the member is told nothing", move |_, window| !error(window).is_empty(), move |_, window| {
            check(error(window) == "This organization can’t tell you and your agents apart yet. Do this yourself.", &format!("and the page says why: {:?}", error(window)));
            check(came().len() == 1 && page(window) == (true, false), "nobody came in");
            org_does("alpha", "capabilities", json!({"with": ["acts_by_agent"]}));
            let done = yes();
            check(done.is_ok(), &format!("{done:?}"));
        }),
        when("one that can tell them apart lets the member in", move |_, window| page(window) == (true, true) && came().len() == 2, move |app, window| {
            let joined = came().remove(1);
            check(joined["by_agent"] == "agent-alice" && joined["turn"] == "owner", &format!("it hears who it was: {} {}", joined["by_agent"], joined["turn"]));
            check(joined["body"]["transcription_text_version"] == 2, "and with which words the member agreed");
            check(told(app, window).0.is_empty(), "nothing is to be agreed to any more");
        }),
    ]
}

fn comes_in(out: &str) -> Vec<Stage> {
    let (out, later, last) = (out.to_owned(), out.to_owned(), out.to_owned());
    let at = |id: &'static str| move |_: &AppWindow, at: Rect| drawn(id).is_some_and(|there| (there.0 - at.0).abs() < 2.0 && (there.1 - at.1).abs() < 2.0);
    vec![
        when("the member is in one organization", |app, _| {
            let people = app.people.borrow();
            matches!(people.organizations(), [only] if only.name == "org-beta" && only.link == clarp_engine::people::Link::Connected)
        }, |_, _| {
            let done = commanded("org.join", json!({"link": link()}));
            check(done.is_ok(), &format!("anybody may fill in the form: {:?}", done.err()));
        }),
        when("the link fills in the form", |_, window| {
            let page = window.global::<OrgBridge>();
            window.get_surface() == "organization" && page.get_signed_in() && !page.get_busy() && drawn("org-invite-join").is_some()
        }, |app, window| {
            check(drawn("call-question:organization").is_none() && told(app, window).0 != "ui.org.submit_join", "one thing at a time");
            check(asked("alpha").is_empty(), "nobody there was told anything yet");
            check(!window.global::<OrgBridge>().get_join_agreement(), "and nothing is said of calls before it is known");
            check(click("org-invite-join"), "the button takes the click");
        }),
        when("it says first what becomes of calls there", |_, _| drawn("org-join-agreement").is_some(), move |app, window| {
            check(paths("alpha") == ["/healthz"], &format!("only who it is was asked: {:?}", paths("alpha")));
            check(!asked("alpha").iter().any(|entry| entry.to_string().contains(CODE)), "without the code");
            let words = says("org-join-agreement");
            check(words.starts_with("Calls in this organization are turned into text.") && words.contains("By joining you agree to this."), &format!("{words:?}"));
            let (text, button) = (drawn("org-join-agreement").unwrap_or_default(), drawn("org-invite-join").unwrap_or_default());
            check(text.1 + text.3 <= button.1, &format!("above the button that joins: {text:?} {button:?}"));
            shot(&out, "join-agreement");
            let done = (commanded("ui.org.submit_join", json!({})), agent(Turn::Person, "ui.org.submit_join", json!({})));
            check(is_refused(&done.0) && has_to_ask(&done.1) && paths("alpha").len() == 1, &format!("no agent agrees without the person: {done:?}"));
            check(told(app, window) == ("ui.org.submit_join".to_owned(), words), &format!("it has the words to ask them with: {:?}", told(app, window)));
        }),
        when("another link takes the text away", |_, window| {
            // What was read is about the organization the link leads to.
            window.global::<OrgBridge>().set_join_input(format!("{}/join#org_id=org_alpha&code=another", fixture("alpha", "url")).into());
            true
        }, |_, _| {}),
        when("nothing is agreed to with that one", |_, window| drawn("org-join-agreement").is_none() && !window.global::<OrgBridge>().get_join_agreement(), |_, window| {
            window.global::<OrgBridge>().set_join_input(link().into());
        }),
        when("the text is there again with its own link", |_, _| drawn("org-join-agreement").is_some(), |_, _| {
            check(paths("alpha") == ["/healthz"], &format!("nobody was asked meanwhile: {:?}", paths("alpha")));
            check(click("org-invite-join"), "the button joins");
        }),
        when("the member is in both", |app, _| app.people.borrow().organizations().len() == 2 && standing(app, "org-alpha").is_some(), |app, window| {
            let sent = posted("alpha", "/v1/auth/join");
            let agreed = sent.iter().map(|entry| (entry["body"]["code"].clone(), entry["body"]["transcription_text_version"].clone())).collect::<Vec<_>>();
            check(agreed == [(json!(CODE), json!(2))], &format!("once, and with the text they read: {} times", agreed.len()));
            check(standing(app, "org-alpha") == Some(Standing::Always), &format!("that is the answer: {:?}", standing(app, "org-alpha")));
            check(!window.global::<OrgBridge>().get_asks_about_calls() && answers("alpha").is_empty(), "nothing is asked there any more");
            check(window.global::<OrgBridge>().get_join_input().is_empty() && window.global::<OrgBridge>().get_join_read().is_empty(), "the code is gone from the form");
            check(told(app, window).0.is_empty(), &format!("and nothing is to be agreed to any more: {:?}", told(app, window).0));
            let done = commanded("org.switch", json!({"org_id": "org_beta"}));
            check(done.is_ok(), &format!("{:?}", done.err()));
        }),
        when("who joined before is asked", |_, window| window.global::<OrgBridge>().get_asks_about_calls() && drawn("call-question:organization").is_some(), move |app, window| {
            shot(&later, "join-asks-member");
            let (command, text) = told(app, window);
            check(command == "ui.org.answer_about_calls" && text.starts_with("Calls in this organization are turned into text."), &format!("an agent is told so: {command} {text:?}"));
            press(Key::Return);
            check(answers("beta").is_empty(), "Return chooses nothing");
            let done = commanded("ui.org.answer_about_calls", json!({"arg0": true}));
            check(is_refused(&done) && answers("beta").is_empty(), &format!("no agent answers: {done:?}"));
        }),
        when("Tab reaches the answer", tab_to(at("call-question-no:organization")), |_, _| press(Key::Return)),
        when("it is asked once", |_, window| !window.global::<OrgBridge>().get_asks_about_calls() && drawn("call-question:organization").is_none(), |app, _| {
            check(answers("beta") == [json!({"answer": "off", "text_version": 2})], &format!("{:?}", answers("beta")));
            check(standing(app, "org-beta") == Some(Standing::Off) && standing(app, "org-alpha") == Some(Standing::Always), "each organization has its own answer");
            check(commanded("org.account.open", json!({})).is_ok(), "the member's own page opens");
        }),
        when("the member's own page has the answer", |_, window| window.get_overlay() == "account" && drawn("account-transcribe").is_some(), move |_, window| {
            let page = window.global::<AccountBridge>();
            let choices: Vec<_> = page.get_transcribe_choices().iter().map(|choice| choice.to_string()).collect();
            check(choices == ["On for my calls", "Off"] && page.get_transcribe_index() == 1, &format!("{choices:?}, {}", page.get_transcribe_index()));
            check(says("account-transcribe-note").starts_with("Calls in this organization are turned into text."), "with the same words");
            shot(&last, "join-account");
            let done = commanded("ui.account.set_transcribe", json!({"arg0": 0}));
            check(is_refused(&done) && answers("beta").len() == 1, &format!("no agent changes it: {done:?}"));
            page.invoke_set_transcribe(0);
        }),
        when("and it is changed there", |app, _| standing(app, "org-beta") == Some(Standing::Always), |_, _| {
            check(answers("beta").last() == Some(&json!({"answer": "always", "text_version": 2})), &format!("{:?}", answers("beta")));
            press(Key::Escape);
        }),
    ]
}
