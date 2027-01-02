//! What the member lets their agents do for them, and what an agent that
//! drives this window then does: exactly that, by its name, and nothing of it
//! once the member has taken it back.

use clarp_core::org_client::Turn;
use clarp_engine::people::Remote;
use slint::ComponentHandle;

use super::page::{at, focused, tab_to};
use super::*;
use crate::{AccountBridge, ComputersBridge, OrgBridge, PersonBridge, StageBridge};

const READERS: &str = "All your agents can read this chat, also what was said before.";

/// An agent on the member's computer asks for a command, because of what was
/// said by `turn`.
pub(super) fn agent(turn: Turn, command: &str, params: Value) -> Result<(), String> {
    let remote = Remote::Agent("agent-alice".into(), turn);
    crate::control::commanded_by(remote, || crate::control::registry::DesktopCommandRegistry::named(command, params))
}

/// It was not done, and the agent hears that it may once the member says yes.
fn has_to_ask(done: &Result<(), String>) -> bool {
    is_refused(done) && done.as_ref().is_err_and(|why| why.ends_with("ask them on a card first"))
}

/// It was not done, and no yes of the member would help.
fn cannot_be_told(done: &Result<(), String>) -> bool {
    is_refused(done) && done.as_ref().is_err_and(|why| why.ends_with("their organization cannot be told yet that an agent does it"))
}

/// A computer of the organization's gets a name and a way in.
fn lets_a_runner_in(window: &AppWindow, turn: Turn) -> Result<(), String> {
    window.global::<OrgBridge>().set_runner_name("Build".into());
    agent(turn, "ui.org.submit_create_runner", json!({}))
}

/// Which agent asked for each of them, and whose word it said that it had.
fn runners() -> Vec<(Value, Value)> {
    posted("alpha", "/v1/runners").iter().map(|entry| (entry["by_agent"].clone(), entry["turn"].clone())).collect()
}

/// What is written to bob is taken away again.
fn empty(app: &Rc<App>) {
    let chat = crate::control::composer_chat(app).expect("the chat with bob");
    app.engine.borrow_mut().set_draft(&chat, "");
    app.replace_draft(&chat, "", None);
}

fn to_bob(more: Value) -> Value {
    let mut params = json!({"org_id": "org_alpha", "user_id": "usr_bob"});
    params.as_object_mut().expect("an object").extend(more.as_object().cloned().unwrap_or_default());
    params
}

/// What the organization was asked to keep.
fn kept() -> Vec<Value> {
    with_method("alpha", "PATCH", "/v1/me/settings").into_iter().map(|entry| entry["body"].clone()).collect()
}

/// The lines under the first heading: what each says, and its answer.
fn lines(window: &AppWindow) -> Vec<(String, String)> {
    let section = window.global::<ComputersBridge>().get_computers().row_data(0).unwrap_or_default();
    section.choices.iter().map(|choice| {
        let answer = usize::try_from(choice.answer).ok().and_then(|at| choice.answers.row_data(at));
        (choice.label.to_string(), answer.map_or_else(|| if choice.on { "on" } else { "off" }.to_owned(), |answer| answer.to_string()))
    }).collect()
}

fn answer_to(window: &AppWindow, label: &str) -> String {
    lines(window).into_iter().find(|(line, _)| line == label).map(|(_, answer)| answer).unwrap_or_default()
}

/// The member picks an answer: 0 is never, 1 when they ask, 2 always.
fn picks(window: &AppWindow, label: &str, answer: i32) {
    let at = lines(window).iter().position(|(line, _)| line == label).and_then(|at| i32::try_from(at).ok());
    check(at.is_some(), &format!("{label} can be chosen"));
    window.global::<ComputersBridge>().invoke_answer(0, at.unwrap_or(-1), answer);
}

/// What stands at `row` under the heading at `section`.
fn choice(window: &AppWindow, section: usize, row: usize) -> crate::ComputerChoice {
    let sections = window.global::<ComputersBridge>().get_computers();
    sections.row_data(section).and_then(|section| section.choices.row_data(row)).unwrap_or_default()
}

/// Why something under that heading did not hold.
fn refusal(window: &AppWindow, section: usize) -> String {
    window.global::<ComputersBridge>().get_computers().row_data(section).unwrap_or_default().problem.into()
}

/// What was sent to bob, and by whom it says it was written.
fn sent() -> Vec<(String, Value)> {
    posted("alpha", "/v1/rooms/room_alice_bob/messages").iter().map(|entry| (entry["body"]["body"].as_str().unwrap_or_default().to_owned(), entry["body"]["written_by_agent"].clone())).collect()
}

fn says_who_reads(window: &AppWindow) -> bool {
    rows(window).iter().any(|row| row.author == "system" && words(row) == READERS)
}

fn told(app: &App, window: &AppWindow) -> Value {
    crate::control::state(app, window)["ui"].clone()
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {
        org_does("alpha", "own", json!({}));
    })];
    steps.extend(go("bob", "org-alpha", || Side::Person.chat()));
    for part in [theirs(), closed(), opens(out), writes(out), reaches(), ends(), devices(out)] {
        steps.extend(part);
    }
    steps
}

/// bob lets their agents read and write too.
fn theirs() -> Vec<Stage> {
    vec![
        when("bob's agents begin to read and to write", |_, _| report().composer_focused, |_, _| {
            org_does("alpha", "agents_read", json!({"user": "bob", "on": true}));
            org_does("alpha", "say", json!({"from": "bob", "written_by": "agent-bob", "body": "bob is away today"}));
        }),
        when("the chat says so", |_, window| {
            let reads = rows(window).iter().any(|row| row.author == "system" && words(row) == "All of bob’s agents can read this chat, also what was said before.");
            reads && saying(window, "bob is away today").is_some()
        }, |_, window| {
            let row = saying(window, "bob is away today").unwrap_or_default();
            check(row.author == "assistant" && row.speaker == "“agent-bob” wrote this in bob’s name", &format!("nobody takes it for bob's own: {:?}", row.speaker));
            // One of bob's computers is the organization's.
            org_does("alpha", "host", json!({"host_id": "hst_front", "owner": "bob", "managed": true, "for_owner": true, "name": "front desk"}));
        }),
        when("the chat says who reads along with them", |_, window| {
            rows(window).iter().any(|row| row.author == "system" && words(row).ends_with("org-alpha runs one of their computers, so its administrators can read it too."))
        }, |_, _| {}),
    ]
}

/// Before anybody has chosen anything.
fn closed() -> Vec<Stage> {
    vec![
        when("the page is opened", |_, _| report().composer_focused, |app, window| {
            let told = told(app, window);
            check(told["active_person"].is_null() && told["composer_text"] == "", &format!("the computer hears nothing of bob: {}", told["active_person"]));
            let done = agent(Turn::Owner, "org.dm.send", to_bob(json!({"text": "On my way"})));
            check(done.is_ok() && sent().is_empty() && view().draft == "On my way", &format!("what an agent writes waits for the member: {done:?} {:?}", view().draft));
            empty(app);
            ctrl("7");
        }),
        when("its overview is chosen", |_, window| window.get_surface() == "organization" && window.global::<OrgBridge>().get_signed_in() && !window.global::<OrgBridge>().get_busy(), |_, window| {
            window.global::<OrgBridge>().invoke_select_tab("connect".into());
        }),
    ]
}

/// The member lets their agents do something, and wants nothing taken out of
/// what they share.
fn opens(out: &str) -> Vec<Stage> {
    let (out, shared) = (out.to_owned(), out.to_owned());
    vec![
        when("the page says what agents may do", |_, window| lines(window).len() == 6, |_, window| {
            let wanted = [
                ("Read all your chats", "off"), ("Send messages for you", "Never"), ("Let agents into your chats", "When you ask"),
                ("Share things for you", "When you ask"), ("Make and take calls for you", "When you ask"), ("Use this app for you", "Never"),
            ];
            let lines = lines(window);
            check(lines.iter().map(|(label, answer)| (label.as_str(), answer.as_str())).eq(wanted), &format!("everything begins closed: {lines:?}"));
            let done = agent(Turn::Owner, "ui.computers.answer", json!({"arg0": 0, "arg1": 1, "arg2": 2}));
            check(is_refused(&done) && !has_to_ask(&done) && kept().is_empty(), &format!("an agent opens nothing for itself: {done:?}"));
        }),
        when("Tab goes to the first of them", tab_to(at("org-choice:0:0")), |_, _| press(Key::Space)),
        when("Space lets them read", |_, window| answer_to(window, "Read all your chats") == "on" && !kept().is_empty(), |_, window| {
            check(kept() == [json!({"agents_read_chats": "all"})], &format!("the organization keeps it: {:?}", kept()));
            check(at("org-choice:0:0")(window, focused(window)), "the keyboard stays");
        }),
        when("Tab goes to the next", tab_to(at("org-answer:0:1")), move |_, window| {
            shot(&out, "agents-may");
            picks(window, "Send messages for you", 2);
        }),
        when("they may write by themselves", |_, window| answer_to(window, "Send messages for you") == "Always" && kept().len() == 2, |_, window| {
            check(kept().last() == Some(&json!({"agents_may": {"write": "always"}})), &format!("{:?}", kept().last()));
            let sharing = choice(window, 1, 0);
            check(sharing.label == "Take nothing out of what you share" && !sharing.on && sharing.free, &format!("something is taken out at first: {:?} {}", sharing.label, sharing.on));
            org_does("alpha", "fail", json!({"method": "PATCH", "path": "/v1/me/settings", "status": 403, "error": "person_required"}));
        }),
        when("Tab goes to what is taken out", tab_to(at("org-choice:1:0")), |_, _| press(Key::Space)),
        when("what the organization refuses goes back", |_, window| kept().len() == 3 && !refusal(window, 1).is_empty(), |_, window| {
            check(!choice(window, 1, 0).on && refusal(window, 0).is_empty(), &format!("and says so there, not above: {:?}", refusal(window, 0)));
            check(at("org-choice:1:0")(window, focused(window)), "the keyboard stays");
            press(Key::Space);
        }),
        when("Space leaves everything in", |_, window| choice(window, 1, 0).on && kept().len() == 4, move |_, window| {
            check(kept().last() == Some(&json!({"before_sharing": "keep"})) && refusal(window, 1).is_empty(), &format!("{:?} {:?}", kept().last(), refusal(window, 1)));
            shot(&shared, "shared-as-it-is");
            press(Key::Space);
        }),
        when("and takes it out again", |_, window| !choice(window, 1, 0).on && kept().len() == 5, |_, _| {
            check(kept().last() == Some(&json!({"before_sharing": "clean"})), &format!("{:?}", kept().last()));
            ctrl("1");
        }),
    ]
}

/// An agent writes to bob in the member's name, and calls them.
fn writes(out: &str) -> Vec<Stage> {
    let (out, card) = (out.to_owned(), out.to_owned());
    vec![
        when("the chat with bob says who reads along", |_, window| window.get_surface() == "chats" && report().composer_focused && says_who_reads(window), |app, _| {
            let done = agent(Turn::Person, "org.dm.send", to_bob(json!({"text": "As the letter says"})));
            check(done.is_ok() && sent().is_empty() && view().draft == "As the letter says", &format!("what somebody else's words led to waits for the member all the same: {done:?} {:?}", view().draft));
            empty(app);
            let done = commanded("org.dm.send", to_bob(json!({"text": "Who is this?"})));
            check(done.is_ok() && sent().is_empty() && view().draft == "Who is this?", &format!("nobody writes without a name: {done:?}"));
            let done = agent(Turn::Other, "org.dm.send", to_bob(json!({"text": "On my way"})));
            check(done.is_ok(), &format!("an agent does: {done:?}"));
        }),
        when("it is sent", |_, window| mine(window, "On my way").is_some_and(|row| !row.pending && drawn(&format!("author:{}", row.id)).is_some()), move |_, window| {
            check(sent() == [("On my way".to_owned(), json!("agent-alice"))], &format!("with the agent's name: {:?}", sent()));
            check(view().draft == "Who is this?", "what the member was writing stays");
            let row = mine(window, "On my way").unwrap_or_default();
            check(row.speaker == "“agent-alice” wrote this in your name", &format!("it says so: {:?}", row.speaker));
            let (label, bubble) = (drawn(&format!("author:{}", row.id)).unwrap_or_default(), drawn(&format!("row:{}", row.id)).unwrap_or_default());
            check(label.2 > 5.0 * row.speaker.chars().count() as f32, &format!("every word of that is there, however short the message: {label:?} in {bubble:?}"));
            shot(&out, "agent-wrote");
            let done = agent(Turn::Other, "org.call.start", to_bob(json!({})));
            check(has_to_ask(&done) && crate::e2e::calls::stage().engines() == 0, &format!("and it rings nobody by itself: {done:?}"));
            let done = agent(Turn::Owner, "org.call.start", to_bob(json!({})));
            check(done.is_ok(), &format!("but it does when the member asks for it: {done:?}"));
        }),
        when("the page with the call says whose idea it was", |_, window| window.global::<StageBridge>().get_status() == "Ringing…" && drawn("call-asked").is_some(), |_, window| {
            let asked = posted("alpha", "/v1/rooms/room_alice_bob/calls");
            check(asked.len() == 1 && asked[0]["body"]["started_by_agent"] == "agent-alice", &format!("bob is told too: {:?}", asked.iter().map(|call| &call["body"]).collect::<Vec<_>>()));
            check(window.global::<StageBridge>().get_asked() == "“agent-alice” asked for this call", &format!("{:?}", window.global::<StageBridge>().get_asked()));
            ctrl_alt("k");
        }),
        when("so does its line in the chat", |_, window| {
            window.get_surface() == "chats" && rows(window).iter().any(|row| row.author == "system" && words(row) == "Audio call, no answer\n“agent-alice” asked for this call")
        }, |_, _| {
            org_does("alpha", "call", json!({"by": "bob", "does": "start", "agent": "agent-bob"}));
        }),
        when("the card of a call says it of bob's agent", |_, window| {
            window.global::<StageBridge>().get_rings().row_data(0).is_some_and(|ring| ring.asked == "bob’s agent “agent-bob” asked for this call" && drawn(&format!("call-ring-asked:{}", ring.chat)).is_some())
        }, move |_, _| {
            shot(&card, "call-by-agent");
            ctrl_alt("k");
        }),
        when("and its line too", |_, window| {
            rows(window).iter().any(|row| row.author == "system" && words(row) == "Audio call, declined\nbob’s agent “agent-bob” asked for this call")
        }, |_, _| ctrl("i")),
        when("bob's profile says who reads the chat", |_, window| window.get_overlay() == "person", |_, window| {
            let told = window.global::<PersonBridge>().get_readers();
            check(told.contains("all your agents and bob’s"), &format!("{told:?}"));
            press(Key::Escape);
        }),
        when("the profile is closed", |_, window| window.get_overlay().is_empty(), |_, _| ctrl("7")),
    ]
}

/// An agent uses the app as the member does.
fn reaches() -> Vec<Stage> {
    vec![
        when("the page is there again", |_, window| window.get_surface() == "organization" && lines(window).len() == 6, |_, window| picks(window, "Use this app for you", 1)),
        when("an agent that was asked may use the app", |_, window| answer_to(window, "Use this app for you") == "When you ask" && kept().len() == 6, |app, window| {
            let done = agent(Turn::Other, "ui.computers.choose", json!({"arg0": 0, "arg1": 0, "arg2": false}));
            check(has_to_ask(&done) && kept().len() == 6, &format!("and not by itself: {done:?}"));
            let done = agent(Turn::Owner, "ui.computers.choose", json!({"arg0": 0, "arg1": 0, "arg2": false}));
            check(done.is_ok(), &format!("it presses what the member can: {done:?}"));
            check(told(app, window)["active_person"].is_null(), "no other agent is told of bob");
        }),
        when("it has changed this very page", |_, window| answer_to(window, "Read all your chats") == "off" && kept().len() == 7, |_, window| picks(window, "Use this app for you", 2)),
        when("now every agent may", |_, window| answer_to(window, "Use this app for you") == "Always" && kept().len() == 8, |_, _| {
            let done = agent(Turn::Person, "ui.computers.choose", json!({"arg0": 1, "arg1": 0, "arg2": true}));
            check(has_to_ask(&done), &format!("but not because of somebody else's words: {done:?}"));
            let done = agent(Turn::Other, "ui.computers.choose", json!({"arg0": 0, "arg1": 0, "arg2": true}));
            check(has_to_ask(&done) && kept().len() == 8, &format!("and what agents may read waits for the member's own: {done:?}"));
        }),
        when("so does a way into the organization", |_, window| !window.global::<OrgBridge>().get_busy(), |_, window| {
            let done = lets_a_runner_in(window, Turn::Other);
            check(has_to_ask(&done) && runners().is_empty(), &format!("no agent opens one by itself: {done:?}"));
            let done = lets_a_runner_in(window, Turn::Owner);
            check(done.is_ok(), &format!("it does when the member says so: {done:?}"));
        }),
        when("the organization hears whose word it was", |_, window| !runners().is_empty() && !window.global::<OrgBridge>().get_busy(), |_, _| {
            check(runners() == [(json!("agent-alice"), json!("owner"))], &format!("{:?}", runners()));
            ctrl("1");
        }),
        when("nobody reads along any more", |_, window| window.get_surface() == "chats" && report().composer_focused && !says_who_reads(window), |app, window| {
            let told = told(app, window);
            check(told["active_person"]["user_id"] == "usr_bob" && told["composer_text"] == "Who is this?", &format!("with whom, and what is written: {} {}", told["active_person"], told["composer_text"]));
            ctrl("7");
        }),
    ]
}

/// This computer does not act for the member any more, and another one that
/// the organization runs does.
fn ends() -> Vec<Stage> {
    let (computer, shop) = (|window: &AppWindow| choice(window, 2, 0), |window: &AppWindow| choice(window, 3, 0));
    vec![
        when("its own computer is listed", move |_, window| computer(window).label == "Let its agents act for you" && computer(window).on, |_, window| {
            window.global::<ComputersBridge>().invoke_choose(2, 0, false);
        }),
        when("it acts no more", move |_, window| !computer(window).on && !with_method("alpha", "PATCH", "/v1/me/hosts/hst_alice").is_empty(), |app, window| {
            check(told(app, window)["active_person"].is_null(), "and is told of nobody");
            let done = agent(Turn::Owner, "org.dm.send", to_bob(json!({"text": "Still me"})));
            check(done.is_ok() && sent().len() == 1, &format!("what it writes waits for the member again: {done:?}"));
            org_does("alpha", "host", json!({"host_id": "hst_shop", "managed": true, "name": "shop floor"}));
            // What waits for them is in front now.
            ctrl("7");
        }),
        when("one that the organization runs is listed too", move |_, window| shop(window).label == "Let its agents act for you", move |_, window| {
            let shop = shop(window);
            check(!shop.on && shop.free, "it does not act for them by itself");
            check(shop.note.ends_with("org-alpha runs this computer, so its administrators can read what it reads."), &format!("{:?}", shop.note));
            window.global::<ComputersBridge>().invoke_choose(3, 0, true);
        }),
        when("it acts for them once they say so", move |_, window| shop(window).on && !with_method("alpha", "PATCH", "/v1/me/hosts/hst_shop").is_empty(), |_, _| {
            // On their phone.
            org_does("alpha", "own", json!({"agents_read_chats": "all"}));
        }),
        when("the page follows another device of the member", |_, window| {
            let now = ["Read all your chats", "Send messages for you", "Use this app for you"].map(|line| answer_to(window, line));
            now == ["on", "Never", "Never"]
        }, |_, _| {}),
    ]
}

/// Whether a new device reads everything is chosen on the member's own page.
fn devices(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the words wait below the member's own", |_, _| view().draft.contains("Still me"), |_, _| {
            check(view().draft.starts_with("Who is this?"), &format!("{:?}", view().draft));
            check(commanded("org.account.open", json!({})).is_ok(), "the member's page opens");
        }),
        when("it offers the choice", |_, window| window.get_overlay() == "account" && window.global::<AccountBridge>().get_devices_offered() && drawn("account-devices-open").is_some(), move |_, window| {
            check(!window.global::<AccountBridge>().get_devices_open(), "new devices ask first");
            shot(&out, "account-new-devices");
            let done = commanded("ui.account.open_devices", json!({"arg0": true}));
            check(is_refused(&done) && kept().len() == 8, &format!("no agent opens it: {done:?}"));
            let done = commanded("ui.account.start_fresh", json!({}));
            check(is_refused(&done) && posted("alpha", "/v1/me/devices/start-fresh").is_empty(), &format!("nor does one decide from when on this computer reads: {done:?}"));
        }),
        when("Tab goes to it", tab_to(at("account-devices-open")), |_, _| press(Key::Space)),
        when("Space opens it", |_, window| window.global::<AccountBridge>().get_devices_open() && kept().len() == 9, |_, window| {
            check(kept().last() == Some(&json!({"new_devices": "open"})), &format!("{:?}", kept().last()));
            check(window.global::<AccountBridge>().get_devices_problem().is_empty(), "nothing went wrong");
            press(Key::Escape);
        }),
        when("the page is closed", |_, window| window.get_overlay().is_empty(), |_, _| {
            // In org-alpha agents may use the app now. In org-beta nobody said
            // such a thing.
            org_does("alpha", "host", json!({"host_id": "hst_alice", "for_owner": true}));
            org_does("alpha", "own", json!({"agents_may": {"decide": "always"}}));
            org_does("beta", "device", json!({"id": "dev_new", "name": "another laptop"}));
        }),
        when("an agent opens it, and the choice there once the member said so", |_, _| {
            agent(Turn::Other, "org.account.open", json!({})).is_ok() && agent(Turn::Owner, "ui.account.open_devices", json!({"arg0": true})).is_ok()
        }, |_, _| {
            let done = agent(Turn::Other, "ui.account.open_devices", json!({"arg0": true}));
            check(has_to_ask(&done), &format!("by itself it does not: {done:?}"));
        }),
        when("a device waits in the other organization", |_, window| window.get_overlay() == "account" && another(window).is_some(), |_, window| {
            let done = agent(Turn::Owner, "ui.account.approve_device", json!({"arg0": another(window).unwrap_or_default()}));
            check(is_refused(&done) && posted("beta", "/v1/me/devices/dev_new/approve").is_empty(), &format!("an agent lets nobody in there: {done:?}"));
            press(Key::Escape);
        }),
        when("the page is closed once more", |_, window| window.get_overlay().is_empty(), |_, _| {
            // It goes by no such word any more, as one from before this.
            org_does("alpha", "own", json!({"agents_may": {"write": "always", "decide": "always"}}));
            org_does("alpha", "capabilities", json!({"without": ["acts_by_agent"]}));
            org_does("alpha", "cut", json!({}));
        }),
        when("an organization cannot be told that it is an agent", |app, _| {
            let ChatKey::Teammate { org, .. } = person("org-alpha", "bob") else { return false };
            !app.people.borrow().hears_agents(&org) && view().draft.contains("Still me")
        }, |_, window| {
            let done = lets_a_runner_in(window, Turn::Owner);
            check(cannot_be_told(&done) && runners().len() == 1, &format!("so it lets nobody in there: {done:?}"));
            let done = agent(Turn::Owner, "org.dm.send", to_bob(json!({"text": "Nobody hears whose this is"})));
            check(done.is_ok() && sent().len() == 1 && view().draft.contains("Nobody hears whose this is"), &format!("and what it writes waits for the member: {done:?}"));
        }),
    ]
}

/// What the window calls the device that waits in org-beta.
fn another(window: &AppWindow) -> Option<String> {
    window.global::<AccountBridge>().get_devices().iter().find(|device| device.name == "another laptop").map(|device| device.id.to_string())
}
