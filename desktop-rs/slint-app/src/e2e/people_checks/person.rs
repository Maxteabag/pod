//! What only a chat with a person has: two organizations that share names,
//! New chat, agents that sit in the chat, what was shared in it, and what
//! nobody but the person at this computer may do.

use slint::ComponentHandle;

use super::*;
use crate::{ArtifactPanelBridge, LaunchHub, PersonBridge};

const CHAT: &str = "/v1/rooms/room_alice_bob";

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {})];
    steps.extend(go("bob", "org-alpha", || person("org-alpha", "bob")));
    for part in [nothing_of_an_agent(), two_organizations(out), new_chat(out), quieter(), seated(out), asks(out), invited(out), shared(out), tabs_of_an_agent(), only_the_person(), away()] {
        steps.extend(part);
    }
    steps
}

fn at_alpha(ending: &str) -> String {
    format!("{CHAT}/{ending}")
}

/// What only an agent has is absent, not greyed out, and nothing of the chat
/// reaches the window's description for the Host.
fn nothing_of_an_agent() -> Vec<Stage> {
    vec![when("a person has nothing of an agent", |_, _| view().name == "bob", |app, window| {
        let view = view();
        let words = [&view.backend, &view.model, &view.effort, &view.default_effort, &view.meter, &view.quota_notice, &view.stop_notice,
            &view.stall, &view.live_state, &view.chip_kind, &view.history_status, &view.moved];
        check(words.iter().all(|text| text.is_empty()), &format!("no model, usage, turn or queue: {words:?}"));
        let on = [view.history_offered, view.branches_offered, view.view_switch, view.busy, view.working, view.live_busy, view.queue_paused, view.pair];
        check(on.iter().all(|on| !on) && view.queued == 0 && view.waiting.row_count() == 0, &format!("nothing that an agent does: {on:?}"));
        for control in ["pane-skills:", "composer-meter:"] {
            check(drawn(&format!("{control}{}", view.id)).is_none(), &format!("{control} is not there"));
        }
        check(drawn("composer-stop").is_none(), "nobody stops a person");
        for action in ["model-picker", "agent-terminal", "manage-queue", "agent-processes", "chat-view", "fork-message"] {
            let before = (window.get_overlay(), app.pane_drafts());
            crate::commands::run(app, window, action);
            check(before == (window.get_overlay(), app.pane_drafts()), &format!("{action} does nothing here"));
        }
        let told = crate::control::state(app, window).to_string();
        for word in ["bob", "usr_bob", "room_alice", "lakes", "heron", "survey"] {
            check(!told.contains(word), &format!("the Host is not told {word:?}"));
        }
    })]
}

/// Both organizations have a bob with one ID. Nothing of one is ever seen in
/// the other.
fn two_organizations(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let mut steps = vec![when("something is written to the bob of org-alpha", |_, _| report().composer_focused, |_, _| type_text("only for alpha"))];
    steps.extend(go("bob", "org-beta", || person("org-beta", "bob")));
    steps.push(when("the bob of org-beta has another chat", |_, window| saying(window, "hello from beta").is_some(), |app, window| {
        check(rows(window).iter().all(|row| !words(row).contains("lakes")), "nothing of the other chat");
        check(app.active_draft().is_empty(), "the other draft stayed there");
        type_text("only for beta");
        press(Key::Return);
    }));
    steps.push(when("it reaches org-beta alone", |_, _| posted("beta", "/v1/rooms/room_alice_bob/messages").iter().any(|entry| entry["body"]["body"] == "only for beta"), |_, _| {
        check(!asked("alpha").iter().any(|entry| entry.to_string().contains("only for beta")), "org-alpha never hears of it");
        org_does("alpha", "say", json!({"from": "bob", "body": "alpha again"}));
    }));
    steps.push(when("the list counts it for org-alpha alone", |_, window| unread(window, &person("org-alpha", "bob")) == 1, move |app, window| {
        check(unread(window, &person("org-beta", "bob")) == 0, "the other bob has nothing new");
        // With a count, a time and the badge in its row, whose names are longer than bob's.
        let room = drawn(&format!("sidebar-name:{}", app.name_for(&person("org-alpha", "bob")))).map_or(0.0, |name| name.2);
        check(room > 70.0, &format!("a name has room enough to be read: {room}"));
        shot(&out, "people-list");
    }));
    steps.extend(go("bob", "org-alpha", || person("org-alpha", "bob")));
    steps.push(when("the draft for org-alpha is still there", |app, _| app.active_draft() == "only for alpha", |app, _| app.set_draft_at(&app.active_id(), "", 0)));
    steps
}

fn unread(window: &AppWindow, chat: &ChatKey) -> i32 {
    let name = app_now().name_for(chat);
    window.get_chats().iter().find(|row| row.session == name.as_str()).map_or(-1, |row| row.unread_count)
}

/// New chat lists agents and people together. A chat begins with its first
/// message, and only then stands in the list.
fn new_chat(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let names = |window: &AppWindow| window.global::<LaunchHub>().get_rows().iter().map(|row| row.name.to_string()).collect::<Vec<_>>();
    let carol = |window: &AppWindow| window.global::<LaunchHub>().get_rows().iter().position(|row| row.name == "carol" && row.subtitle.contains("org-alpha"));
    let listed = |window: &AppWindow| window.get_chats().iter().any(|row| row.name == "carol");
    let found = |window: &AppWindow| window.get_switcher_rows().iter().filter(|row| row.label == "carol").map(|row| row.detail.to_string()).collect::<Vec<_>>();
    vec![
        when("Ctrl+R, for somebody without a chat", |app, window| app.active_draft().is_empty() && window.get_overlay().is_empty(), |_, _| ctrl("r")),
        when("the chats are listed", |_, window| window.get_switcher_open() && window.get_switcher_rows().row_count() > 0, move |_, window| {
            check(found(window).is_empty(), "nobody is listed unasked");
            type_text("carol");
        }),
        when("typing finds carol there too", move |_, window| found(window).len() == 2, move |_, window| {
            let details = found(window);
            check(["org-alpha", "org-beta"].iter().all(|name| details.iter().any(|detail| detail.contains(name))), &format!("with their organization: {details:?}"));
            press(Key::Escape);
        }),
        when("Ctrl+Shift+N opens New chat with its list", |_, window| window.get_overlay().is_empty() && !window.get_switcher_open(), |_, _| {
            check(report().composer_focused, "the keyboard went back to the composer");
            ctrl_shift("n");
        }),
        when("agents and people are in one list, and bob with a picture", move |_, window| {
            let names = names(window);
            ["Paula", "carol", "bob"].iter().all(|name| names.iter().any(|listed| listed == name))
                && window.global::<LaunchHub>().get_rows().iter().any(|row| row.name == "bob" && row.portrait.size().width > 0)
        }, move |_, window| {
            check(!names(window).iter().any(|name| name == "dave" || name == "alice"), &format!("no guest, and not the member: {:?}", names(window)));
            shot(&out, "people-new-chat");
            type_text("caro");
        }),
        when("typing finds carol in both organizations", move |_, window| {
            let names = names(window);
            names.len() == 2 && names.iter().all(|name| name == "carol") && carol(window).is_some()
        }, move |_, window| {
            let hub = window.global::<LaunchHub>();
            let (at, now) = (carol(window).unwrap_or_default() as i32, hub.get_current());
            for _ in now..at {
                press(Key::DownArrow);
            }
            for _ in at..now {
                press(Key::UpArrow);
            }
            press(Key::Return);
        }),
        when("an empty chat with carol opens", |app, window| window.get_overlay().is_empty() && app.active_chat() == Some(person("org-alpha", "carol")) && report().composer_focused, move |_, window| {
            check(view().can_send && rows(window).is_empty(), "the first message can be written");
            check(!listed(window), "looking at somebody puts nobody in the list");
            check(posted("alpha", "/v1/dms").is_empty(), "and tells the organization nothing");
            ctrl("i");
        }),
        when("carol's profile promises nothing that only carol knows", |_, window| window.get_overlay() == "person", |_, window| {
            let told = window.global::<PersonBridge>().get_readers();
            check(told.contains("agents you allow") && told.ends_with("only if a computer they run reads along."), &format!("{told:?}"));
            press(Key::Escape);
        }),
        when("back to the empty chat", |_, window| window.get_overlay().is_empty() && report().composer_focused, |_, _| {
            type_text("hi carol");
            press(Key::Return);
        }),
        when("the first message makes the chat", move |_, window| {
            posted("alpha", "/v1/rooms/room_alice_carol/messages").iter().any(|entry| entry["body"]["body"] == "hi carol") && listed(window)
        }, |_, _| check(posted("alpha", "/v1/dms").iter().all(|entry| entry["body"]["user_id"] == "usr_carol"), "it was opened with carol")),
    ]
}

/// Muting, putting off and pinning, by the menus and the commands an agent's
/// chat has too.
fn quieter() -> Vec<Stage> {
    let row = |window: &AppWindow| {
        let name = app_now().name_for(&person("org-alpha", "bob"));
        window.get_chats().iter().enumerate().find(|(_, row)| row.session == name.as_str())
    };
    let settings = || with_method("alpha", "PATCH", &at_alpha("settings"));
    let heard = move || settings().iter().filter(|entry| entry["body"].get("muted_until").is_some_and(Value::is_null)).count();
    let mut steps = go("bob", "org-alpha", || person("org-alpha", "bob"));
    steps.extend([
        when("the menu offers to mute bob for a while", |_, _| report().composer_focused, |_, _| ctrl_shift("i")),
        when("the choices open", |_, _| drawn("chat-menu-mute").is_some(), |_, _| { click("chat-menu-mute"); }),
        when("8 hours are chosen", |_, _| drawn("chat-menu-mute:hours").is_some(), |_, _| {
            check(click("chat-menu-mute:hours"), "the choice takes the click");
        }),
        when("the organization keeps it", move |_, window| settings().iter().any(|entry| entry["body"]["muted_until"].as_i64().is_some_and(|until| until > 0)) && row(window).is_some_and(|(_, row)| row.muted), move |_, _| {
            let done = commanded("chat.unmute", json!({}));
            check(is_refused(&done) && heard() == 0, &format!("nobody takes it back without saying who they are: {done:?}"));
            ctrl_shift("i");
        }),
        when("the menu offers to hear bob again", |_, _| drawn("chat-menu-mute").is_some(), |_, _| { click("chat-menu-mute"); }),
        when("it is chosen", |_, _| drawn("chat-menu-mute:off").is_some(), |_, _| {
            check(click("chat-menu-mute:off"), "the choice takes the click");
        }),
        when("bob is heard again", move |_, window| heard() > 0 && row(window).is_some_and(|(_, row)| !row.muted), move |_, _| {
            check(heard() == 1, "the organization was asked for it once");
            check(commanded("chat.pin", json!({})).is_ok(), "the chat is pinned");
            org_does("beta", "say", json!({"from": "bob", "body": "newer than that"}));
        }),
        when("a pinned chat stays on top of a newer one", move |_, window| row(window).is_some_and(|(at, _)| at == 0) && unread(window, &person("org-beta", "bob")) == 1, |app, window| {
            check(commanded("chat.unpin", json!({})).is_ok(), "and is let go again");
            crate::commands::run(app, window, "snooze-chat-hour");
        }),
        when("putting it off takes it out of the way", move |_, window| row(window).is_none_or(|(_, row)| !row.snoozed.is_empty()), |app, window| { crate::commands::run(app, window, "wake-chat"); }),
        when("and it comes back", move |_, window| row(window).is_some_and(|(_, row)| row.snoozed.is_empty()), |_, _| {}),
    ]);
    steps
}

/// An agent sits in the chat: `@` names it, the message says whom it asks,
/// and it is never taken for a person.
fn seated(out: &str) -> Vec<Stage> {
    let (out, writes) = (out.to_owned(), out.to_owned());
    let names = || view().mentions.iter().map(|row| row.name.to_string()).collect::<Vec<_>>();
    vec![
        when("alice's agent takes a seat", |_, _| report().composer_focused, |_, _| {
            type_text("@");
            check(view().mentions.row_count() == 0, "without an agent in the chat, @ offers nobody");
            press(Key::Backspace);
            org_does("alpha", "seat", json!({"with": "bob", "owner": "alice", "agent": "agent-alice", "history": "new"}));
        }),
        when("the chat says so", |_, window| rows(window).iter().any(|row| words(row).contains("agent-alice") && words(row).contains("joined")), |_, window| {
            let line = rows(window).into_iter().find(|row| words(row).contains("joined")).unwrap_or_default();
            check(words(&line).contains("new messages only"), &format!("and what it reads: {:?}", words(&line)));
            type_text("@age");
        }),
        when("@ lists the agents of this chat", move |_, _| !names().is_empty(), move |_, _| {
            check(names() == ["agent-alice"], &format!("and nobody else: {:?}", names()));
            press(Key::Tab);
        }),
        when("Tab writes the name", |app, _| app.active_draft() == "@agent-alice ", |_, _| {
            type_text("how many herons?");
            press(Key::Return);
        }),
        when("the message names the agent", |_, _| posted("alpha", &at_alpha("messages")).iter().any(|entry| entry["body"]["mentions"] == json!(["@agent-alice"])), |_, _| {
            check(drawn(&format!("at-work:{}", view().id)).is_none(), "nothing says that it writes before it does");
            org_does("alpha", "working", json!({"with": "bob", "agent": "agent-alice"}));
        }),
        when("while it writes, the chat says so", |_, _| drawn(&format!("at-work:{}", view().id)).is_some(), move |_, _| {
            check(view().at_work == "alice’s agent “agent-alice” is answering", &format!("and who it is: {:?}", view().at_work));
            check(view().working && !view().busy && view().queued == 0, "and nothing else that an agent's own chat has");
            shot(&writes, "people-agent-writes");
            org_does("alpha", "say", json!({"owner": "alice", "with": "bob", "agent": "agent-alice", "body": "Three so far."}));
            org_does("alpha", "working", json!({"with": "bob", "agent": "agent-alice", "working": false}));
        }),
        when("its answer is an agent's", |_, window| saying(window, "Three so far.").is_some(), move |_, window| {
            let row = saying(window, "Three so far.").unwrap_or_default();
            check(row.author == "assistant" && row.speaker.contains("agent-alice") && row.speaker.contains("alice"), &format!("with its owner's name: {:?}", row.speaker));
        }),
        when("and then it is done", |_, _| drawn(&format!("at-work:{}", view().id)).is_none() && view().at_work.is_empty() && !view().working, |_, _| {}),
        when("the messages have come to rest", at_rest(), move |_, _| {
            shot(&out, "people-agent-in-chat");
            ctrl("h");
        }),
        when("Ctrl+. stops the agents", |_, _| report().transcript_focused, |_, _| ctrl(".")),
        when("they are stopped", |_, _| posted("alpha", &at_alpha("stop")).len() == 1, |_, _| ctrl_shift("i")),
        when("the menu lets them answer again", |_, _| drawn("chat-menu-agents").is_some(), |_, _| { click("chat-menu-agents"); }),
        when("they may answer", |_, _| posted("alpha", &at_alpha("resume")).len() == 1, |_, _| ctrl("e")),
        when("back to writing", |_, _| true, |app, _| app.focus_composer()),
    ]
}

/// Another of the member's own agents waits for a yes, and leaves when it is
/// told to. What bob's agent asks is for bob to answer.
fn asks(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let agents = |window: &AppWindow| window.global::<PersonBridge>().get_agents().iter().map(|agent| (agent.seat.to_string(), agent.name.to_string(), agent.asks)).collect::<Vec<_>>();
    let seat = move |window: &AppWindow, name: &str| agents(window).into_iter().find(|(_, agent, _)| agent.contains(name)).map(|(seat, ..)| seat).unwrap_or_default();
    // What it asks for stands first among the answers.
    let answers = |seat: &str| ["person-agent-allow:", "person-agent-allow-all:"].map(|answer| drawn(&format!("{answer}{seat}")).unwrap_or_default());
    let mut steps = vec![
        when("two agents ask to come in", |_, _| report().composer_focused, |_, _| {
            org_does("alpha", "seat", json!({"with": "bob", "owner": "bob", "agent": "agent-bob", "state": "requested"}));
            org_does("alpha", "seat", json!({"with": "bob", "owner": "alice", "agent": "agent-alice-2", "state": "requested", "history": "new"}));
            org_does("alpha", "seat", json!({"with": "bob", "owner": "alice", "agent": "agent-alice-3", "state": "requested"}));
            ctrl("i");
        }),
        when("the profile says who asks", move |_, window| window.get_overlay() == "person" && agents(window).iter().filter(|(_, name, asks)| name.contains("agent-alice-") && *asks).count() == 2, move |_, window| {
            let bridge = window.global::<PersonBridge>();
            check(bridge.get_name() == "bob" && bridge.get_status().contains("org-alpha") && !bridge.get_trouble(), &format!("whose profile it is: {:?} {:?}", bridge.get_name(), bridge.get_status()));
            check(!bridge.get_readers().is_empty(), "it says who can read the chat");
            check(!agents(window).iter().any(|(_, name, _)| name.contains("agent-bob")), "nobody is asked for bob");
            let ([new, all], [less, more]) = (answers(&seat(window, "agent-alice-2")), answers(&seat(window, "agent-alice-3")));
            check(new.2 > 0.0 && new.0 + new.2 <= all.0 && new.1 == all.1, &format!("who asks for new messages gets that offered first: {new:?} {all:?}"));
            check(more.2 > 0.0 && more.0 + more.2 <= less.0 && more.1 == less.1, &format!("who says nothing asks for everything: {more:?} {less:?}"));
            shot(&out, "people-profile");
            let id = format!("person-agent-allow:{}", seat(window, "agent-alice-2"));
            check(click(&id), "Allow takes the click");
        }),
        when("the yes reaches the organization", |_, _| asked("alpha").iter().any(|entry| entry["path"].as_str().is_some_and(|path| path.ends_with("/answer")) && entry["body"]["answer"] == "yes" && entry["body"]["history"] == "new"), |_, _| {}),
        when("the agent is in", move |_, window| agents(window).iter().any(|(_, name, asks)| name.contains("agent-alice-2") && !asks), move |_, window| {
            let id = format!("person-agent-remove:{}", seat(window, "agent-alice-2"));
            check(click(&id), "Remove takes the click");
        }),
        when("and out again", move |_, window| !agents(window).iter().any(|(_, name, _)| name.contains("agent-alice-2")), |_, _| {}),
        when("the chat says from when to when it was there", |_, window| rows(window).iter().any(|row| words(row) == "alice’s agent “agent-alice-2” can no longer read this chat."), |_, window| {
            let lines: Vec<_> = rows(window).iter().map(words).filter(|line| line.contains("agent-alice-2")).collect();
            check(lines.len() == 2 && lines[0].contains("joined and reads new messages only"), &format!("where it came, too: {lines:?}"));
        }),
    ];
    steps.extend(escape("the profile of bob", |_| report().composer_focused));
    steps
}

/// One of the member's own agents is brought in, on its own computer.
fn invited(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let mike = |window: &AppWindow| window.global::<PersonBridge>().get_my_agents().iter().position(|name| name.contains("Mike"));
    let mut steps = vec![
        when("Ctrl+I for an invitation", |_, _| report().composer_focused, |_, _| ctrl("i")),
        when("the member's own agents are offered", move |_, window| window.get_overlay() == "person" && mike(window).is_some(), move |_, window| {
            window.global::<PersonBridge>().invoke_pick_agent(mike(window).unwrap_or_default() as i32);
        }),
        when("it says what the agent gets to read", |_, window| !window.global::<PersonBridge>().get_invite_about().is_empty(), move |_, window| {
            let about = window.global::<PersonBridge>().get_invite_about();
            check(about.contains("Mike") && about.contains("bob"), &format!("in words: {about:?}"));
            shot(&out, "people-invite");
            check(click("person-invite"), "Invite takes the click");
        }),
        when("the organization seats it, and its computer has it join", |_, _| {
            let seated = posted("alpha", &at_alpha("agents")).iter().any(|entry| entry["body"]["agent_name"] == "Mike" && entry["body"]["host_id"] == "hst_alice" && entry["body"]["history"] == "all");
            seated && posts("/orgs/org_alpha/rooms/room_alice_bob/join").iter().any(|entry| entry["body"]["session"] == "mike")
        }, |_, _| {}),
    ];
    steps.extend(escape("the profile after the invitation", |_| report().composer_focused));
    steps
}

/// What was shared has a card like any other, and opens beside the chat.
fn shared(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let panel = |window: &AppWindow| {
        let panel = window.global::<ArtifactPanelBridge>();
        (panel.get_open(), panel.get_title().to_string(), panel.get_from_organization())
    };
    // Whether the keyboard was on the plan before something lay over it.
    let keyboard = Rc::new(Cell::new(false));
    let again = {
        let keyboard = keyboard.clone();
        move |window: &AppWindow| window.get_overlay() == "report" && panel(window).0 && window.get_artifact_panel_focused() == keyboard.get()
    };
    let (after_one, after_both) = (again.clone(), again);
    vec![
        when("bob shares a plan", |_, _| report().composer_focused, |_, _| {
            let made = org_does("alpha", "artifact", json!({"title": "Lake plan", "content": "# Lake plan\n\nNorth first.", "content_type": "text/markdown", "scope": "room:room_alice_bob", "source_room_id": "room_alice_bob"}));
            org_does("alpha", "say", json!({"from": "bob", "body": "here is the plan", "artifacts": [made["id"]]}));
            runs(&[json!({"job_id": "lakes", "agent_id": "a2", "session": "mike", "status": "running", "kind": "watch", "title": "Watch the lakes"})]);
        }),
        when("it has a card", |app, window| !app.engine.borrow().background_jobs().is_empty() && saying(window, "here is the plan").is_some_and(|row| row.artifacts.iter().any(|card| card.title == "Lake plan")), |_, window| {
            let card = saying(window, "here is the plan").and_then(|row| row.artifacts.row_data(0)).unwrap_or_default();
            window.global::<crate::ArtifactBridge>().invoke_open(card.id);
        }),
        when("it opens beside the chat", move |_, window| panel(window) == (true, "Lake plan".to_owned(), true), move |app, window| {
            shot(&out, "people-shared-plan");
            check(crate::control::composer_chat(app) == Some(person("org-alpha", "bob")), "the chat stays beside it");
            check(tabs() == [true, false, false, false], &format!("what Mike runs is not there, nor a terminal: {:?}", tabs()));
            let open: Vec<_> = window.get_chats().iter().filter(|row| row.selected).map(|row| row.name.to_string()).collect();
            check(window.get_selected_name() == "bob" && open == ["bob"], &format!("and is still the one that is open: {:?} {open:?}", window.get_selected_name()));
            keyboard.set(window.get_artifact_panel_focused());
            println!("     the keyboard is on the plan: {}", keyboard.get());
            ctrl("i");
        }),
        when("Ctrl+I opens bob's profile from there", |_, window| window.get_overlay() == "person", |_, _| press(Key::Escape)),
        when("the plan is there again", move |_, window| after_one(window), crate::account_view::open),
        when("the Account page lies over it too", |_, window| window.get_overlay() == "account", |_, _| press(Key::Escape)),
        when("and gives it back", move |_, window| after_both(window), crate::account_view::open),
        when("the page lies over it again", |_, window| window.get_overlay() == "account", |app, window| crate::people_view::person::open(app, window, &person("org-alpha", "bob"))),
        when("and bob's profile over that", |_, window| window.get_overlay() == "person", |_, window| window.global::<PersonBridge>().invoke_write()),
        when("to write to bob goes to the chat, with the plan beside it", move |_, window| window.get_overlay() == "report" && panel(window).0 && report().composer_focused, |_, window| {
            window.global::<ArtifactPanelBridge>().invoke_close();
        }),
        when("a message opens there too", move |_, window| !panel(window).0, |app, window| {
            let row = saying(window, "Three so far.").unwrap_or_default();
            window.global::<crate::BlockBridge>().invoke_open_message(app.active_id(), row.id);
        }),
        when("under the name of who the chat is with", move |_, window| panel(window) == (true, "bob".to_owned(), true), |_, window| {
            window.global::<ArtifactPanelBridge>().invoke_close();
        }),
        when("the panel is closed", move |_, window| !panel(window).0, |app, _| app.focus_composer()),
    ]
}

/// What the agents of this computer run from now on.
fn runs(jobs: &[Value]) {
    let told = control("/__control/jobs", &json!({"jobs": jobs, "event": {"type": "background-job-updated", "job": jobs.first()}}));
    check(told.is_ok(), &format!("the computer says what runs: {told:?}"));
}

/// The tabs of the side panel: what is read, and an agent's three.
fn tabs() -> [bool; 4] {
    ["aux-tab-canvas", "aux-tab-diffs", "aux-tab-jobs", "aux-tab-terminal"].map(|tab| drawn(tab).is_some())
}

/// A person has no jobs and no terminal. Their tabs go when a person's chat
/// takes the place of an agent's, also while one of them is open.
fn tabs_of_an_agent() -> Vec<Stage> {
    let chosen = |window: &AppWindow| window.global::<ArtifactPanelBridge>().get_aux_tab();
    let bob = || person("org-alpha", "bob");
    vec![
        when("back in the chat", |_, _| report().composer_focused, |_, _| click_row("sidebar-row:mike")),
        when("Mike’s chat is open", |app, _| app.active_chat() == Some(ChatKey::Agent(Session::new("mike"))) && report().composer_focused, |_, _| ctrl_alt("a")),
        when("what Mike runs is beside it, and a terminal", |_, _| tabs()[2] && tabs()[3], |_, _| {
            check(click("aux-tab-terminal"), "Terminal takes the click");
        }),
        when("the terminal is there", move |_, window| chosen(window) == "terminal" && drawn("aux-open-terminal").is_some(), |app, window| {
            // From the panel, as its own pane, to the chat beside it.
            crate::commands::run(app, window, "focus-composer");
        }),
        when("the chat beside it has the keyboard", |app, _| report().composer_focused && app.active_session() == "mike", move |_, _| click_row(&row_of(&bob()))),
        when("bob’s chat takes its place, and the terminal is gone", move |app, _| app.active_chat() == Some(bob()) && drawn("aux-open-terminal").is_none(), move |_, window| {
            let panel = window.global::<ArtifactPanelBridge>();
            check(panel.get_open() && chosen(window) == "canvas", &format!("the panel stays, with what was read in it: {:?}", chosen(window)));
            check(tabs() == [true, false, false, false], &format!("and nothing of what Mike runs: {:?}", tabs()));
            runs(&[]);
            panel.invoke_close();
        }),
        when("and it is closed", |app, window| !window.global::<ArtifactPanelBridge>().get_open() && app.engine.borrow().background_jobs().is_empty(), |app, _| app.focus_composer()),
    ]
}

/// An agent drives this window by commands. It writes a draft and opens a
/// chat, and never speaks, seats, answers or approves for the person.
fn only_the_person() -> Vec<Stage> {
    let told = Rc::new(Cell::new(0));
    let agents = told.clone();
    vec![
        when("an agent writes a draft", |app, _| report().composer_focused && app.active_draft().is_empty(), |_, _| {
            check(commanded("composer.set", json!({"text": "written by an agent"})).is_ok(), "it may do that");
        }),
        when("an agent asks for what only the person may do", |_, _| drawn("composer-voice").is_some(), move |app, window| {
            let changed = || asked("alpha").iter().filter(|entry| entry["method"] != "GET").count();
            let before = changed();
            told.set(sends().len());
            let pane = app.active_id().to_string();
            let (x, y, wide, high) = drawn("composer-voice").unwrap_or_default();
            let refused = [
                ("composer.send", json!({})),
                ("composer.send", json!({"text": "written by an agent"})),
                ("ui.appwindow.send", json!({"arg0": pane, "arg1": "written by an agent", "arg2": false})),
                ("window.key", json!({"text": "\n"})),
                ("window.pointer", json!({"x": x + wide / 2.0, "y": y + high / 2.0})),
                ("composer.dictation_start", json!({})),
            ];
            for (command, params) in refused {
                let answer = commanded(command, params);
                check(answer.as_ref().is_err_and(|error| error.contains("only the person")), &format!("{command} is refused, and the agent is told: {answer:?}"));
            }
            check(commanded("desktop.run", json!({"action": "send"})).is_err(), "sending is no action an agent can run");
            check(!view().recording, "nothing is recorded");
            check(app.active_draft() == "written by an agent", &format!("the draft waits for the person: {:?}", app.active_draft()));
            app.set_draft_at(&app.active_id(), "", 0);
            crate::people_view::person::open(app, window, &person("org-alpha", "bob"));
            window.global::<PersonBridge>().invoke_pick_agent(0);
            let ChatKey::Teammate { org, .. } = person("org-alpha", "bob") else { return };
            // What is decided on the Account page is looked at while it is open.
            for (command, params) in [
                ("ui.person.invite", json!({})),
                ("ui.person.allow", json!({"arg0": "seat_1", "arg1": true})),
                ("ui.person.decline", json!({"arg0": "seat_1"})),
                ("ui.person.take_out", json!({"arg0": "seat_1"})),
                ("ui.account.leave", json!({"arg0": org.to_string()})),
            ] {
                let answer = commanded(command, params);
                check(answer.as_ref().is_err_and(|error| error.contains("only the person")), &format!("{command} is refused: {answer:?}"));
            }
            // What a person wrote may look like a plan. Its button would speak to an agent.
            for button in ["plan_approve", "plan_request_changes"] {
                let pressed = commanded(&format!("ui.block.{button}"), json!({"arg0": pane, "arg1": "plan", "arg2": "1. North first"}));
                check(pressed.is_ok() && app.active_draft().is_empty(), &format!("{button} does nothing here: {pressed:?}"));
            }
            check(changed() == before, "and the organization is told nothing");
        }),
        when("nothing of it arrives later either", |_, window| window.get_overlay() == "person", move |_, _| {
            check(sends().len() == agents.get(), "no agent was told anything");
            press(Key::Escape);
        }),
        when("a command opens the chat and writes what the person may send", |_, window| window.get_overlay().is_empty(), |app, _| {
            let chat = json!({"org_id": "org_beta", "user_id": "usr_bob"});
            check(commanded("org.dm.open", chat.clone()).is_ok(), "org.dm.open");
            check(app.active_chat() == Some(person("org-beta", "bob")), "the chat it names is open");
            check(commanded("org.dm.send", json!({"org_id": "org_alpha", "user_id": "usr_bob", "text": "a draft"})).is_ok(), "org.dm.send");
            check(app.active_chat() == Some(person("org-alpha", "bob")) && app.active_draft() == "a draft", &format!("it is a draft: {:?}", app.active_draft()));
            // And nobody new is written to, or even opened, for the person.
            for (org, user) in [("org_alpha", "usr_alice"), ("org_gamma", "usr_bob"), ("org_alpha", "not an ID"), ("org_alpha", "usr_dave")] {
                let answer = commanded("org.dm.send", json!({"org_id": org, "user_id": user, "text": "a draft"}));
                check(answer.as_ref().is_err_and(|error| !error.contains(user)), &format!("{org} {user}: {answer:?}"));
            }
            app.set_draft_at(&app.active_id(), "", 0);
        }),
        when("nothing was sent", |_, _| true, |_, _| {
            let all = asked("alpha").into_iter().chain(asked("beta")).map(|entry| entry.to_string()).collect::<String>();
            check(!all.contains("written by an agent") && !all.contains("a draft"), "no organization got an agent's words");
            check(!sends().iter().any(|entry| entry.to_string().contains("written by an agent")), "and no agent got them");
        }),
    ]
}

/// While the organization is away, what is written waits, and goes once.
fn away() -> Vec<Stage> {
    let sent = || with_method("alpha", "POST", &at_alpha("messages")).iter().filter(|entry| entry["body"]["body"] == "after the storm").count();
    vec![
        when("org-alpha goes away", |_, _| report().composer_focused, |_, _| { org_does("alpha", "offline", json!({})); }),
        when("the chat says so", |_, _| !view().availability.is_empty() && view().availability.contains("org-alpha"), |_, window| {
            println!("     away: {:?}", view().availability);
            check(rows(window).len() > 1, "everything read stays");
            check(view().can_send, "writing goes on");
            type_text("after the storm");
            press(Key::Return);
        }),
        when("the message waits", |_, window| saying(window, "after the storm").is_some_and(|row| row.author == "user" && !row.failed), move |_, _| {
            check(sent() == 0, "it was not sent yet");
            org_does("alpha", "online", json!({}));
        }),
        when("it goes when the organization is back", move |_, window| sent() == 1 && saying(window, "after the storm").is_some_and(|row| !row.pending), |_, _| {}),
        when("once", |_, _| view().availability.contains("org-alpha"), move |_, window| {
            check(sent() == 1, &format!("sent {} times", sent()));
            check(rows(window).iter().filter(|row| words(row) == "after the storm").count() == 1, "one bubble");
        }),
    ]
}
