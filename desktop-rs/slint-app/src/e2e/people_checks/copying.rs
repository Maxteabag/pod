//! The person gives others a copy of something from their chat with bob: from
//! its card and from the side panel, with the keyboard alone, and through an
//! agent. The chat stays closed to everybody else, bob is told in it, and the
//! copy says where it came from. What the window says is held against what the
//! organization was asked for and has.

use clarp_core::org_client::Turn;
use slint::ComponentHandle;

use super::deciding::agent;
use super::history::{in_full, versions};
use super::page::{choose_row, on_list, tab_to};
use super::sharing::{is_down, is_up, offered, on, people, quiet, says, sheet, shift_s, sign};
use super::things::{card, is_beside, is_open, reach};
use super::versions::text;
use super::*;
use crate::{ArtifactPanelBridge, OrgBridge};

const ROOM: &str = "room_alice_bob";
/// What bob sends. It belongs to the chat.
const GATE: &str = "Gate plan";
/// What bob's agent lets everybody read of it.
const ALL: &str = "Gate for all";
const FROM_BOB: &str = "Copied from your chat with bob";

thread_local! {
    /// What the organization calls bob's.
    static ID: RefCell<String> = const { RefCell::new(String::new()) };
}

fn id() -> String {
    ID.with_borrow(Clone::clone)
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    // The person has the choices that everybody begins with.
    let mut steps = vec![everybody(|_, _| { org_does("alpha", "own", json!({})); })];
    steps.extend(go("bob", "org-alpha", || person("org-alpha", "bob")));
    for part in [for_everybody(out), what_is_newer(out), by_an_agent(), by_bob(out), on_the_page(out)] {
        steps.extend(part);
    }
    steps
}

/// Every copy of bob's that the organization was asked for.
fn asked_for() -> Vec<Value> {
    posted("alpha", &format!("/v1/artifacts/{}/copies", id()))
}

/// Every copy that it has, the newest last.
fn copies() -> Vec<Value> {
    let all = org("alpha", "state", json!({})).ok().and_then(|state| state["artifacts"].as_array().cloned()).unwrap_or_default();
    all.into_iter().filter(|artifact| artifact["copied_from"].is_object()).collect()
}

/// The chat has this line, which is no message of anybody.
fn chat_says(window: &AppWindow, told: &str) -> bool {
    rows(window).iter().any(|row| row.author == "system" && words(row) == told)
}

/// The sheet is for a copy, and nobody was chosen yet.
fn is_fresh(window: &AppWindow) -> bool {
    is_up(window) && sheet(window).get_title() == "Share a copy of “Gate plan”" && people(window) == ["You: Owner"] && offered(window) == ["carol"]
}

// ---- from its card

fn for_everybody(out: &str) -> Vec<Stage> {
    let (fresh, all, chat) = (out.to_owned(), out.to_owned(), out.to_owned());
    vec![
        when("bob sends something that belongs to the chat", |_, _| true, |app, _| {
            let made = org_does("alpha", "artifact", json!({
                "by": "bob", "title": GATE, "summary": "Who opens when.", "artifact_kind": "document", "content_type": "text/markdown",
                "content": "Open it at dawn.\n", "scope": format!("room:{ROOM}"), "source_room_id": ROOM,
            }));
            ID.set(made["artifact_id"].as_str().unwrap_or_default().to_owned());
            org_does("alpha", "say", json!({"from": "bob", "body": "Here is the plan", "artifacts": [id()]}));
            app.focus_transcript();
        }),
        when("K reaches the gate plan", reach(GATE), |_, window| {
            check(sign(window, GATE) == quiet(""), &format!("whoever is in the chat knows who reads it: {:?}", sign(window, GATE)));
            let hints = card(window, GATE).unwrap_or_default().hints;
            check(hints.iter().any(|hint| hint.key == "Shift+S" && hint.label == "Share a copy"), "its keys offer a copy");
            shift_s();
        }),
        when("Shift+S opens a sheet for a copy", |_, window| is_fresh(window), move |_, window| {
            let sheet = sheet(window);
            let told = "The copy has only the newest version. It says that it’s from your chat with bob, and bob sees in the chat that you shared it.";
            check(sheet.get_earlier() == told, &format!("it says who hears of it: {:?}", sheet.get_earlier()));
            check(sheet.get_done() == "Share" && !sheet.get_ready() && sheet.get_stop().is_empty(), "nobody was chosen yet");
            shot(&fresh, "copy-sheet");
        }),
        when("Tab goes to who can read the copy", tab_to(on("share-audience")), |_, _| press(Key::DownArrow)),
        when("Down gives it to everybody", |_, window| sheet(window).get_widening() == "All 3 members of org-alpha can open the copy.", move |_, _| {
            check(asked_for().is_empty(), "nothing was sent before the person says so");
            shot(&all, "copy-for-everybody");
            ctrl(Key::Return);
        }),
        when("Ctrl+Return makes it, and the chat says so", |_, window| {
            is_down(window) && chat_says(window, "alice shared a copy of “Gate plan” from this chat with everybody in org-alpha.")
        }, move |_, window| {
            says(window, "Shared with everyone in org-alpha");
            let asked = asked_for();
            let wanted = asked.len() == 1 && asked[0]["body"]["scope"] == "org" && asked[0]["body"]["scope_role"] == "view" && asked[0]["body"]["expected_revision"] == 1;
            check(wanted, &format!("one copy of what the person saw was asked for: {asked:?}"));
            check(asked.iter().all(|one| one["by_agent"].is_null() && one["turn"].is_null()), "and by the person themselves");
            let (copies, original) = (copies(), id());
            let whose = copies.len() == 1 && copies[0]["owner_user_id"] == "usr_alice" && copies[0]["scope"] == "org" && copies[0]["copied_from"]["artifact_id"] == original.as_str();
            check(whose, &format!("it belongs to the person: {copies:?}"));
            check(sign(window, GATE) == quiet(""), "what lies in the chat is as closed as before");
            shot(&chat, "copy-in-the-chat");
        }),
    ]
}

// ---- from the side panel, while bob changes it

fn what_is_newer(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let panel = |window: &AppWindow| window.global::<ArtifactPanelBridge>().get_share_label();
    let for_carol = |which: &'static str| -> Vec<Stage> {
        vec![
            when(format!("the sheet is open for the {which} version"), |_, window| is_fresh(window), |_, _| type_text("car")),
            when(format!("carol is found for the {which} version"), |_, window| offered(window) == ["carol"] && sheet(window).get_marked() == 0, |_, _| press(Key::Return)),
            when(format!("carol is to read the {which} version"), |_, window| people(window) == ["You: Owner", "carol: Can view"], |_, _| ctrl(Key::Return)),
        ]
    };
    let mut steps = vec![
        when("the keyboard is on the gate plan again", reach(GATE), |_, _| type_text("o")),
        when("O opens it beside the chat", |_, window| is_beside(window) && text(window).contains("dawn"), move |_, window| {
            check(panel(window) == "Share a copy…", &format!("the panel offers a copy too: {:?}", panel(window)));
            org_does("alpha", "change_artifact", json!({"id": id(), "by": "bob", "content": "Open it at noon.\n"}));
        }),
        when("the panel keeps what is read, and says that there is more", |_, window| window.global::<ArtifactPanelBridge>().get_newer() && text(window).contains("dawn"), |_, _| shift_s()),
    ];
    steps.extend(for_carol("first"));
    steps.extend([
        when("nobody shares what they have not seen", |_, window| is_down(window) && !window.get_error().is_empty(), move |_, window| {
            let told = window.get_error();
            check(told == "Gate plan: There is a newer version, so this wasn’t shared. Look at it first.", &format!("the person is told why: {told:?}"));
            check(asked_for().len() == 2 && asked_for()[1]["body"]["expected_revision"] == 1 && copies().len() == 1, "and nothing was made");
            check(is_open(window) && window.get_artifact_panel_focused(), "the keyboard is where it was");
            shot(&out, "copy-of-something-newer");
            window.invoke_dismiss_error();
            type_text("u");
        }),
        when("U shows what bob wrote", |_, window| text(window).contains("noon"), |_, _| shift_s()),
    ]);
    steps.extend(for_carol("second"));
    steps.extend([
        when("carol has a copy of what the person read", |_, window| {
            is_down(window) && chat_says(window, "alice shared a copy of “Gate plan” from this chat with 1 person.")
        }, |_, window| {
            says(window, "Shared with carol in org-alpha");
            let copies = copies();
            let last = copies.last().cloned().unwrap_or_default();
            let reads: Vec<_> = last["members"].as_array().into_iter().flatten().map(|one| [&one["user_id"], &one["role"]]).collect();
            let wanted = copies.len() == 2 && last["content"] == "Open it at noon.\n" && last["scope"] == "private" && reads == [["usr_carol", "view"]];
            check(wanted, &format!("it is for carol alone: {last}"));
            check(last["revision"] == 1, "and has no earlier versions");
            press(Key::Escape);
        }),
        when("Escape closes the panel", |_, window| {
            if is_open(window) {
                press(Key::Escape);
            }
            !is_open(window)
        }, |app, _| app.focus_composer()),
    ]);
    steps
}

// ---- an agent does it for the person, where they let it

fn by_an_agent() -> Vec<Stage> {
    vec![
        when("an agent opens the sheet", |_, window| card(window, GATE).is_some(), |_, window| {
            let card = card(window, GATE).unwrap_or_default();
            let done = agent(Turn::Person, "ui.share.open", json!({"arg0": card.id.as_str()}));
            check(done.is_ok(), &format!("it can: {done:?}"));
        }),
        when("it chooses everybody", |_, window| is_fresh(window), |_, _| {
            let done = agent(Turn::Person, "ui.share.choose_audience", json!({"arg0": 1}));
            check(done.is_ok(), &format!("it can: {done:?}"));
        }),
        when("it may share only when the person asks for it", |_, window| !sheet(window).get_widening().is_empty() && sheet(window).get_ready(), |_, window| {
            let done = agent(Turn::Other, "ui.share.apply", json!({}));
            check(is_refused(&done) && is_up(window) && asked_for().len() == 3, &format!("not by itself: {done:?}"));
            let done = agent(Turn::Owner, "ui.share.apply", json!({}));
            check(done.is_ok(), &format!("the person has asked it: {done:?}"));
        }),
        when("the chat says which agent it was", |_, window| {
            is_down(window) && chat_says(window, "alice’s agent “agent-alice” shared a copy of “Gate plan” from this chat with everybody in org-alpha.")
        }, |_, _| {
            let asked = asked_for();
            let last = asked.last().cloned().unwrap_or_default();
            check(asked.len() == 4 && last["by_agent"] == "agent-alice" && last["turn"] == "owner", &format!("the organization knows it too: {last}"));
        }),
    ]
}

// ---- what bob gives others

fn by_bob(out: &str) -> Vec<Stage> {
    let (chat, panel) = (out.to_owned(), out.to_owned());
    vec![
        when("bob’s agent gives everybody a copy", |_, _| true, |app, _| {
            let made = org_does("alpha", "copy_artifact", json!({"id": id(), "by": "bob", "agent": "agent-bob", "scope": "org", "title": ALL, "summary": "Only when."}));
            org_does("alpha", "say", json!({"from": "bob", "body": "Everybody can read it now", "artifacts": [made["artifact_id"]]}));
            app.focus_transcript();
        }),
        when("the chat says so, and the card where it is from", |_, window| {
            chat_says(window, "bob’s agent “agent-bob” shared a copy of “Gate for all” from this chat with everybody in org-alpha.")
                && sign(window, ALL)[0].contains(FROM_BOB)
        }, |_, window| {
            let wanted = format!("Shared by bob in org-alpha\n{FROM_BOB}\nParts were changed or left out");
            check(sign(window, ALL) == quiet(&wanted), &format!("bob left something out: {:?}", sign(window, ALL)));
        }),
        when("K reaches it", reach(ALL), move |_, window| {
            check(!card(window, ALL).unwrap_or_default().hints.iter().any(|hint| hint.action == "share"), "it is bob’s, so no key offers to share it");
            shot(&chat, "copy-by-bob");
            type_text("o");
        }),
        when("O opens it beside the chat", |_, window| is_beside(window) && text(window).contains("noon"), |_, _| type_text("h")),
        when("H lists its one version, down to where it is from", |_, window| versions(window).len() == 1 && in_full(window), move |_, window| {
            let only = versions(window).remove(0);
            check(only[3] == format!("{FROM_BOB}\nParts were changed or left out"), &format!("{only}"));
            shot(&panel, "copy-history");
        }),
        when("Escape closes the list and the panel", |_, window| {
            if is_open(window) {
                press(Key::Escape);
            }
            !is_open(window)
        }, |app, _| app.focus_composer()),
    ]
}

// ---- on the Organization page

fn on_the_page(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let page = |window: &AppWindow| {
        let page = window.global::<OrgBridge>();
        [page.get_selected_artifact_title(), page.get_selected_artifact_meta(), page.get_selected_artifact_share()].map(String::from)
    };
    vec![
        when("Ctrl+7 opens the Organization page", |_, window| window.get_overlay().is_empty(), |_, _| ctrl("7")),
        when("its artifacts are chosen", |_, window| window.get_surface() == "organization" && window.global::<OrgBridge>().get_signed_in(), |_, window| {
            window.global::<OrgBridge>().invoke_select_tab("artifacts".into());
        }),
        when("the copies are listed, and nothing of the chat", |_, window| {
            let all = window.global::<OrgBridge>().get_artifacts();
            all.iter().filter(|row| row.title == GATE).count() == 3 && all.iter().all(|row| row.artifact_id != id())
        }, |_, _| {}),
        when("Tab goes to the list", tab_to(on_list), |_, window| choose_row(window, |row| row.title == GATE)),
        when("the page says where a copy is from", move |_, window| page(window)[0] == GATE && page(window)[1].ends_with(&format!("\n{FROM_BOB}")), move |_, window| {
            check(page(window)[2] == "Share…", &format!("it is the person’s own to share: {:?}", page(window)));
            shot(&out, "copy-on-the-page");
            ctrl("1");
        }),
        when("Ctrl+1 goes back to the chats", |_, window| window.get_surface() == "chats", |_, _| {}),
    ]
}
