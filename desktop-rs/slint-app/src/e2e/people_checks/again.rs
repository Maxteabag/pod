//! The app is started again: once while the organization is away, and once
//! without a Host.

use slint::ComponentHandle;

use super::account::heard_goodbye;
use super::calls_real::after;
use super::things::{card, drawn_card, is_beside, is_open, reach};
use super::*;
use crate::{HostDownBridge, LaunchHub};

const MESSAGES: &str = "/v1/rooms/room_alice_bob/messages";

/// The chats that were saved open at once, and what is written waits. The
/// first walk left org-beta, so one bob is left.
pub(super) fn away(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let bob = || row_of(&person("org-alpha", "bob"));
    let sent = || posted("alpha", MESSAGES).iter().filter(|entry| entry["body"]["body"] == "written while away").count();
    vec![
        when("the saved list is there without the organization", move |app, _| !app.people.borrow().chats().is_empty() && drawn(&bob()).is_some(), move |_, window| {
            let names: Vec<_> = window.get_chats().iter().filter(|row| row.team).map(|row| row.name.to_string()).collect();
            check(names.contains(&"carol".to_owned()) && names.iter().filter(|name| *name == "bob").count() == 1, &format!("with everybody one wrote to: {names:?}"));
            check(!asked("alpha").iter().any(|entry| entry["away"] == false), "and nothing was read from it");
            click_row(&bob());
        }),
        when("a saved chat opens with what was read", |app, window| app.active_chat() == Some(person("org-alpha", "bob")) && saying(window, "after the storm").is_some(), |_, _| {
            type_text("written while away");
            press(Key::Return);
        }),
        when("it says why the message waits", |_, window| view().availability.contains("org-alpha") && saying(window, "written while away").is_some_and(|row| !row.failed), move |_, _| {
            println!("     away from the start: {:?}", view().availability);
            shot(&out, "people-away");
            org_does("alpha", "online", json!({}));
        }),
        when("the message goes when the organization is back", move |_, window| sent() == 1 && saying(window, "written while away").is_some_and(|row| !row.pending), |_, _| {}),
        // It could not be reached when alice left it.
        when("org-beta hears that alice has left", |app, _| heard_goodbye() == 1 && app.engine.borrow().settings().get("org/goodbyes").is_none(), |_, _| {
            let other: Vec<_> = asked("beta").into_iter().filter(|entry| entry["method"] != "DELETE" && entry["path"] != "/v1/peers/self/card").collect();
            check(other.is_empty(), &format!("and is asked for nothing: {other:?}"));
        }),
    ]
}

/// The newest file that came without a word, from the person or the teammate.
fn wordless(window: &AppWindow, author: &str) -> Option<MessageRow> {
    let has_a_card = |row: &MessageRow| row.artifacts.iter().next().is_some_and(|card| drawn_card(&card).is_some());
    rows(window).into_iter().rev().find(|row| row.wordless && row.author == author && in_view(&row.id) && has_a_card(row))
}

/// No bubble is drawn around nothing. Who sent the file stands right above
/// its card, at their own side.
fn is_only_its_card(row: &MessageRow) {
    let (name, around) = (drawn(&format!("author:{}", row.id)).unwrap_or_default(), bubble(&row.id).unwrap_or_default());
    let card = row.artifacts.iter().next().and_then(|card| drawn_card(&card)).map(|card| rect(&card)).unwrap_or_default();
    check(words(row).is_empty() && name.2 > 10.0 && card.2 > 0.0, &format!("a file says who sent it: {name:?}, {card:?}"));
    check((around.3 - name.3).abs() < 1.0, &format!("and nothing is around that: {around:?}, {name:?}"));
    let (above, beside) = (card.1 - name.1 - name.3, if row.author == "user" { card.0 + card.2 - name.0 - name.2 } else { name.0 - card.0 });
    check((0.0..16.0).contains(&above) && (0.0..24.0).contains(&beside), &format!("right above the card: {name:?}, {card:?}"));
}

/// Teammates come from their organization: no Host is needed for them. What
/// is said goes as a recording, since no computer is there to write it down.
pub(super) fn alone(out: &str) -> Vec<Stage> {
    let (out, shared) = (out.to_owned(), out.to_owned());
    let bob = || row_of(&person("org-alpha", "bob"));
    let covered = |window: &AppWindow| window.global::<HostDownBridge>().get_full_page();
    let begun = Rc::new(Cell::new(None));
    let started = begun.clone();
    let names = |window: &AppWindow| window.global::<LaunchHub>().get_rows().iter().map(|row| row.name.to_string()).collect::<Vec<_>>();
    vec![
        when("teammates are there without a Host", move |app, _| {
            app.people.borrow().organizations().iter().any(|org| org.link == clarp_engine::people::Link::Connected) && drawn(&bob()).is_some()
        }, move |app, window| {
            check(app.engine.borrow().connection_state() != "live", "no Host is connected");
            check(window.get_overlay().is_empty(), &format!("nothing lies over them: {:?}", window.get_overlay()));
            click_row(&bob());
        }),
        when("the chat opens", |app, _| app.active_chat() == Some(person("org-alpha", "bob")) && report().composer_focused, |_, _| {
            type_text("no computer here");
            press(Key::Return);
        }),
        when("a message goes", |_, _| posted("alpha", MESSAGES).iter().any(|entry| entry["body"]["body"] == "no computer here"), move |_, window| {
            check(!covered(window), "the page about computers does not lie over the chat");
            check(saying(window, "no computer here").is_some_and(|row| in_view(&row.id)), "the message is on screen");
            shot(&out, "people-without-a-host");
            ctrl_shift(" ");
        }),
        when("what is said is recorded", |_, _| view().recording, move |_, _| started.set(Some(std::time::Instant::now()))),
        when("the same keys end it", move |_, _| begun.get().is_some_and(|at: std::time::Instant| at.elapsed() > Duration::from_millis(500)), |_, _| ctrl_shift(" ")),
        when("the recording itself is sent", |_, _| posted("alpha", "/v1/media").iter().any(|entry| entry["type"].as_str().is_some_and(|kind| kind.starts_with("audio/"))), |_, _| {}),
        when("its card is in the chat", |_, window| wordless(window, "user").is_some(), |_, window| {
            is_only_its_card(&wordless(window, "user").unwrap_or_default());
            ctrl_shift("n");
        }),
        when("New chat has people alone", move |_, window| names(window).iter().any(|name| name == "carol"), move |_, window| {
            check(!names(window).iter().any(|name| name == "Mike" || name == "Rachel"), &format!("no agent of a computer that is not there: {:?}", names(window)));
            press(Key::Escape);
        }),
        when("it closes", |_, window| window.get_overlay().is_empty(), |_, _| {
            let waves = org_does("alpha", "artifact", json!({"title": "Waves", "content": "# Waves\n\nLong ones.", "content_type": "text/markdown", "scope": "room:room_alice_bob", "source_room_id": "room_alice_bob"}));
            org_does("alpha", "say", json!({"from": "bob", "body": "Waves", "artifacts": [waves["id"]]}));
            let made = org_does("alpha", "artifact", json!({"title": "Tide plan", "content": "# Tide plan\n\nSouth first.", "content_type": "text/markdown", "scope": "room:room_alice_bob", "source_room_id": "room_alice_bob"}));
            org_does("alpha", "say", json!({"from": "bob", "body": "and the tides", "artifacts": [made["id"]]}));
        }),
        when("what bob shares has a card", |_, window| card(window, "Tide plan").is_some() && wordless(window, "assistant").is_some(), |app, window| {
            is_only_its_card(&wordless(window, "assistant").unwrap_or_default());
            app.focus_transcript();
        }),
        when("K reaches it", reach("Tide plan"), |_, _| type_text("o")),
        when("it opens", |_, window| is_beside(window), |_, _| {}),
        // That page is thought of once in a second.
        when("and stays", after(Duration::from_millis(1_500)), move |_, window| {
            check(!covered(window), "the page about computers does not lie over it");
            shot(&shared, "people-shared-without-a-host");
            press(Key::Escape);
        }),
        when("it closes again", |_, window| !is_open(window), move |_, window| check(!covered(window), "nor over the chat after that")),
    ]
}
