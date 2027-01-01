//! The Organization page shows what everybody there may read, and what was
//! shared in a room, in the cards, players and viewers of a chat.

use i_slint_core::window::WindowInner;
use slint::ComponentHandle;

use super::things::{drawn_card, file, is_open};
use super::versions::{folders, id_of, kept, look_through};
use super::*;
use crate::{ArtifactItem, ArtifactPanelBridge, OrgBridge, playback};

const PLAN: &str = "Count plan";
const CHORUS: &str = "Dawn chorus";
const NEST: &str = "Nest box";
const SECRET: &str = "Only for bob";

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| make())];
    for part in [listed(), read(out), heard(out), seen(out), room(out)] {
        steps.extend(part);
    }
    steps
}

thread_local! {
    static MADE: RefCell<BTreeMap<&'static str, String>> = RefCell::default();
}

fn id(title: &str) -> String {
    MADE.with_borrow(|made| made.get(title).cloned().unwrap_or_default())
}

fn published(title: &'static str, scope: &str, mut thing: Value) {
    thing["by"] = json!("bob");
    thing["title"] = json!(title);
    thing["scope"] = json!(scope);
    let made = org_does("alpha", "artifact", thing);
    MADE.with_borrow_mut(|all| all.insert(title, made["artifact_id"].as_str().unwrap_or_default().to_owned()));
}

fn make() {
    published(PLAN, "org", json!({"artifact_kind": "document", "content_type": "text/markdown", "summary": "Where we begin", "content": "# Count plan\n\nStart at the north shore."}));
    let chorus = kept("v1.wav", "audio/wav");
    published(CHORUS, "org", json!({"artifact_kind": "audio", "content_type": "audio/wav", "media_id": id_of(&chorus), "payload": {"url": chorus, "mime_type": "audio/wav", "duration_ms": 72000}}));
    let nest = kept("img-a", "image/png");
    published(NEST, "org", json!({"artifact_kind": "file", "content_type": "image/png", "media_id": id_of(&nest), "payload": {"url": nest, "mime_type": "image/png", "file_name": "nest-box.png"}}));
    published(SECRET, "private", json!({"artifact_kind": "document", "content_type": "text/markdown", "content": "Nobody else reads this."}));
    org_does("alpha", "room", json!({"name": "plans"}));
    said("for all of you", &[PLAN, SECRET]);
}

/// bob writes in the room.
fn said(words: &str, things: &[&str]) {
    let artifacts: Vec<_> = things.iter().map(|title| id(title)).collect();
    org_does("alpha", "say", json!({"room": "room_plans", "from": "bob", "body": words, "artifacts": artifacts}));
}

// ---- where the keyboard is

/// Where what has the keyboard is.
pub(super) fn focused(window: &AppWindow) -> Rect {
    let item = WindowInner::from_pub(window.window()).focus_item.borrow().upgrade();
    item.map(|item| crate::e2e::row_overlap_checks::rect(&item)).unwrap_or_default()
}

/// Tab goes on until what has the keyboard is where `place` says.
pub(super) fn tab_to(place: impl Fn(&AppWindow, Rect) -> bool + 'static) -> impl FnMut(&Rc<App>, &AppWindow) -> bool {
    move |_, window| {
        let there = place(window, focused(window));
        if !there {
            press(Key::Tab);
        }
        there
    }
}

/// The keyboard is on this control, or on the row that has it.
pub(super) fn at(control: &'static str) -> impl Fn(&AppWindow, Rect) -> bool {
    move |_, row| is_on(control, row)
}

pub(super) fn is_on(control: &str, row: Rect) -> bool {
    drawn(control).is_some_and(|it| {
        row.0 <= it.0 + 1.0 && row.0 + row.2 >= it.0 + it.2 - 1.0 && row.1 <= it.1 + 1.0 && row.1 + row.3 >= it.1 + it.3 - 1.0 && row.3 < 3.0 * it.3
    })
}

/// The list of artifacts has the keyboard: it is around its rows.
pub(super) fn on_list(window: &AppWindow, at: Rect) -> bool {
    let first = window.global::<OrgBridge>().get_artifacts().row_data(0).unwrap_or_default();
    drawn(&format!("pub-row:{}", first.artifact_id)).is_some_and(|row| {
        at.0 <= row.0 && at.1 <= row.1 && at.0 + at.2 >= row.0 + row.2 && at.2 < row.2 + 60.0 && at.3 > 2.0 * row.3
    })
}

fn on_card(window: &AppWindow, at: Rect) -> bool {
    let card = drawn_card(&card(window)).map(|card| rect(&card));
    card.is_some_and(|card| (card.0 - at.0).abs() < 2.0 && (card.1 - at.1).abs() < 2.0 && (card.2 - at.2).abs() < 4.0)
}

/// Chooses an artifact in the list with the arrow keys.
fn choose(window: &AppWindow, title: &str) {
    choose_row(window, |row| row.artifact_id == id(title));
}

pub(super) fn choose_row(window: &AppWindow, is_it: impl Fn(&crate::OrgArtifactItem) -> bool) {
    let at = window.global::<OrgBridge>().get_artifacts().iter().position(|row| is_it(&row));
    press(Key::Home);
    for _ in 0..at.unwrap_or_default() {
        press(Key::DownArrow);
    }
    press(Key::Return);
}

// ---- what everybody may read

/// The card of the artifact that is open.
fn card(window: &AppWindow) -> ArtifactItem {
    window.global::<OrgBridge>().get_selected_artifact_card().row_data(0).unwrap_or_default()
}

fn text(window: &AppWindow) -> String {
    window.global::<OrgBridge>().get_selected_artifact_blocks().iter().map(|block| block.text.to_string()).collect::<Vec<_>>().join("\n")
}

fn titles(window: &AppWindow) -> Vec<String> {
    let mut titles: Vec<_> = window.global::<OrgBridge>().get_artifacts().iter().map(|row| row.title.to_string()).collect();
    titles.sort();
    titles
}

fn listed() -> Vec<Stage> {
    vec![
        when("Ctrl+7 opens the Organization page", |_, window| window.get_overlay().is_empty(), |_, _| ctrl("7")),
        when("its artifacts are chosen", |_, window| window.get_surface() == "organization" && window.global::<OrgBridge>().get_signed_in(), |_, window| {
            if !click("org-artifacts") {
                window.global::<OrgBridge>().invoke_select_tab("artifacts".into());
            }
        }),
        when("what everybody may read is listed", |_, window| titles(window) == [PLAN, CHORUS, NEST], |_, window| {
            check(window.global::<OrgBridge>().get_error_message().is_empty(), "nothing went wrong");
        }),
    ]
}

fn read(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("Tab reaches the list", tab_to(on_list), |_, window| choose(window, PLAN)),
        when("the arrows and Return open the text", |_, window| text(window).contains("Start at the north shore."), |_, _| {
            let to = json!({"id": id(PLAN), "by": "bob", "agent": "agent-bob", "title": "Count plan, May", "content": "# Count plan\n\nStart at the south shore."});
            org_does("alpha", "change_artifact", to);
        }),
        when("agent-bob changes it, and the page offers the new version", |_, window| window.global::<OrgBridge>().get_selected_artifact_newer() && drawn("pub-newer").is_some(), move |_, window| {
            check(titles(window).contains(&"Count plan, May".to_owned()), "its row in the list has the new title");
            check(text(window).contains("Start at the north shore."), "nothing changes under the reader’s eyes");
            shot(&out, "page-newer");
            check(click("pub-newer"), "Show new version takes the click");
        }),
        when("the new version is there", |_, window| text(window).contains("Start at the south shore."), |_, window| {
            check(!window.global::<OrgBridge>().get_selected_artifact_newer(), "it is the newest");
            check(window.global::<OrgBridge>().get_selected_artifact_card().row_count() == 0, "a text has no card there");
        }),
    ]
}

fn heard(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("Tab goes to the list for the recording", tab_to(on_list), |_, window| choose(window, CHORUS)),
        when("Tab goes on to its card", tab_to(on_card), |_, window| {
            let card = card(window);
            check(card.kind == "audio" && card.title == CHORUS, &format!("it is a recording: {:?} {:?}", card.kind, card.title));
            type_text("o");
        }),
        when("O plays it there", |_, window| card(window).media_state == "playing", move |_, _| {
            shot(&out, "page-recording");
            type_text("s");
        }),
        when("S stops it", |_, window| card(window).media_state == "idle" && !playback::active(), |_, _| {}),
    ]
}

fn seen(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let saved = || {
        let picture = std::fs::read(file("img-a")).unwrap_or_default();
        let mut found = Vec::new();
        for folder in folders() {
            look_through(&folder, &mut |path, bytes| {
                if bytes == picture && path.file_name().is_some_and(|name| name == "nest-box.png") {
                    found.push(path.display().to_string());
                }
            });
        }
        found
    };
    vec![
        when("Tab goes to the list for the picture", tab_to(on_list), |_, window| choose(window, NEST)),
        when("it is seen above its card", |_, window| card(window).kind == "file" && drawn("pub-image").is_some(), move |_, window| {
            let size = window.global::<OrgBridge>().get_selected_artifact_image().size();
            check((size.width, size.height) == (400, 240), &format!("all of it: {size:?}"));
            shot(&out, "page-picture");
            check(saved().is_empty(), "nothing was saved of it");
            check(click("pub-download"), "Download takes the click");
        }),
        when("Download saves the file", move |_, _| !saved().is_empty(), |_, _| check(click("pub-inspect"), "Open in side panel takes the click")),
        when("the side panel shows it", |_, window| {
            let panel = window.global::<ArtifactPanelBridge>();
            is_open(window) && panel.get_images().iter().any(|picture| picture.loaded)
        }, |_, _| press(Key::Escape)),
        when("Escape closes the side panel", |_, window| !is_open(window) && window.get_surface() == "organization", |_, _| {
            org_does("alpha", "share_artifact", json!({"id": id(NEST), "scope": "private", "members": []}));
        }),
        when("bob takes it back, and it leaves the page", |_, window| !titles(window).contains(&NEST.to_owned()) && window.global::<OrgBridge>().get_selected_artifact_id().is_empty(), |_, window| {
            let page = window.global::<OrgBridge>();
            check(page.get_error_message() == "No longer shared with you", &format!("it is said why: {:?}", page.get_error_message()));
            check(page.get_selected_artifact_image().size().width == 0 && drawn("pub-image").is_none(), "the picture is gone");
        }),
    ]
}

// ---- what was shared in a room

fn room(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let cards = |window: &AppWindow, message: usize| {
        let message = window.global::<OrgBridge>().get_room_messages().row_data(message);
        message.map(|message| message.artifacts.iter().collect::<Vec<_>>()).unwrap_or_default()
    };
    let titles = move |window: &AppWindow, message: usize| cards(window, message).iter().map(|card| card.title.to_string()).collect::<Vec<_>>();
    let on_first = move |window: &AppWindow, at: Rect| {
        let card = cards(window, 0).first().and_then(drawn_card).map(|card| rect(&card));
        card.is_some_and(|card| (card.0 - at.0).abs() < 2.0 && (card.1 - at.1).abs() < 2.0)
    };
    vec![
        when("the rooms are chosen", |_, _| true, |_, window| {
            if !click("org-rooms") {
                window.global::<OrgBridge>().invoke_select_tab("rooms".into());
            }
        }),
        when("the room is listed", |_, window| window.global::<OrgBridge>().get_rooms().iter().any(|room| room.name == "plans"), |_, window| {
            let page = window.global::<OrgBridge>();
            check(page.get_rooms().iter().all(|room| room.room_id != "room_alice_bob"), "a chat between two people is no room");
            page.invoke_select_room("room_plans".into());
        }),
        when("what was shared there has its cards", move |_, window| titles(window, 0) == ["Count plan, May", "Not shared with you"], move |_, window| {
            check(cards(window, 0)[1].action.is_empty(), "there is nothing to do with what bob shares with nobody");
            shot(&out, "page-room");
        }),
        when("Tab reaches the card in the room", tab_to(on_first), |_, _| type_text("o")),
        when("O opens it beside the page", |_, window| {
            let panel = window.global::<ArtifactPanelBridge>();
            is_open(window) && panel.get_blocks().iter().any(|block| block.text.contains("Start at the south shore."))
        }, |_, _| press(Key::Escape)),
        when("Escape closes it", |_, window| !is_open(window), |_, _| said("and this is how it sounds", &[CHORUS])),
        when("what is shared there now comes with its card", move |_, window| titles(window, 1) == [CHORUS], |_, _| {
            org_does("alpha", "share_artifact", json!({"id": id(CHORUS), "scope": "private", "members": []}));
        }),
        when("bob takes it back, and its card says so", move |_, window| titles(window, 1) == ["Not shared with you"], |_, _| ctrl("1")),
        when("Ctrl+1 goes back to the chats", |_, window| window.get_surface() == "chats", |_, _| {}),
    ]
}
