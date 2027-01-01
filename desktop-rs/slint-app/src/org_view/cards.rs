//! The cards on the Organization page: of the artifact that is open there, and
//! of those that came with the messages of a group room. They are the cards
//! of a chat, and while the keyboard is on one, so are its keys.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use clarp_core::org_client::{OrgKey, OrgRoomMessage};
use clarp_core::tr;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::STATE;
use crate::keymap::{self, Facts};
use crate::people_view::{rows, things};
use crate::{App, AppWindow, ArtifactItem, ArtifactPanelBridge, OrgBridge, artifacts_view};

/// What a card of this page says where one in a chat names its pane.
pub(crate) const PLACE: &str = "organization";

type Cards = Rc<VecModel<ArtifactItem>>;

/// The artifact on the page.
#[derive(Clone)]
struct Open {
    id: String,
    /// A text is read there. Everything else has its card.
    text: bool,
}

/// What came with a message.
struct Said {
    ids: Vec<String>,
    cards: Cards,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
    static OPEN_CARD: Cards = Rc::default();
    static SAID: RefCell<HashMap<String, Said>> = RefCell::default();
}

/// The card of the artifact that is open. It changes in place.
pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.set_selected_artifact_card(OPEN_CARD.with(|card| ModelRc::from(card.clone())));
}

/// Artifact `id` is on the page now, or none.
pub(super) fn open(id: Option<(&str, bool)>) {
    let open = id.map(|(id, text)| Open { id: id.to_owned(), text });
    let stays = OPEN.with_borrow(|before| before.as_ref().is_some_and(|before| !before.text && open.as_ref().is_some_and(|open| !open.text && open.id == before.id)));
    if !stays {
        OPEN_CARD.with(|card| card.set_vec(Vec::new()));
    }
    OPEN.set(open);
}

/// Whether somebody reads a text on the page.
pub(super) fn reads() -> bool {
    OPEN.with_borrow(|open| open.as_ref().is_some_and(|open| open.text))
}

/// Another account or organization than that of `org` is on screen.
pub(super) fn leave(org: &OrgKey) {
    open(None);
    SAID.take();
    if let Some(app) = crate::app() {
        app.people.borrow_mut().look_at_named(org, []);
    }
}

/// These are the messages of the room now.
pub(super) fn said(messages: &[OrgRoomMessage]) {
    SAID.with_borrow_mut(|said| {
        said.retain(|id, _| messages.iter().any(|message| message.id == *id));
        for message in messages.iter().filter(|message| !message.artifacts.is_empty()) {
            let known = said.entry(message.id.clone()).or_insert_with(|| Said { ids: Vec::new(), cards: Rc::default() });
            known.ids.clone_from(&message.artifacts);
        }
    });
}

/// The cards of what came with message `id`. They change in place.
pub(super) fn of_message(id: &str) -> ModelRc<ArtifactItem> {
    SAID.with_borrow(|said| said.get(id).map(|said| ModelRc::from(said.cards.clone())).unwrap_or_default())
}

/// Has what came with the messages of the room read, and followed.
pub(super) fn look(app: &App) {
    let (org, ids) = STATE.with_borrow(|st| {
        let ids: Vec<_> = st.room_messages.iter().flat_map(|message| message.artifacts.iter().cloned()).collect();
        (st.orgs.active.key(), ids)
    });
    app.people.borrow_mut().look_at_named(&org, ids);
}

/// Every card that the page has.
pub(crate) fn models() -> Vec<Cards> {
    let open = OPEN_CARD.with(Clone::clone);
    SAID.with_borrow(|said| said.values().map(|said| said.cards.clone()).chain([open]).collect())
}

/// Whether one of them shows how the time goes by.
pub(crate) fn tick() -> bool {
    let ticks = |card: ArtifactItem| card.kind == "countdown" || card.media_started >= 0;
    crate::window().is_some_and(|window| on_screen(&window)) && models().iter().any(|cards| cards.iter().any(ticks))
}

fn on_screen(window: &AppWindow) -> bool {
    window.get_surface() == "organization"
}

/// Card `id` as it is drawn, while the page can be used: the side panel
/// stands beside it, anything else lies over it.
pub(crate) fn drawn(app: &App, window: &AppWindow, id: &str) -> Option<ArtifactItem> {
    let panel = window.global::<ArtifactPanelBridge>();
    let beside = panel.get_open() && !panel.get_fullscreen();
    let free = match app.overlay.borrow().as_str() {
        "" => true,
        "report" | crate::block_view::OVERLAY => beside,
        _ => false,
    };
    (free && on_screen(window)).then(|| models().iter().find_map(|cards| cards.iter().find(|card| card.id == id))).flatten()
}

/// Brings the cards up to date with what was read, and with what their
/// players and downloads say.
pub(crate) fn refresh(app: &App, window: &AppWindow) {
    if !on_screen(window) {
        return;
    }
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    if app.people.borrow().organization(&org).is_none() {
        return;
    }
    let mut drawn = Vec::<(Cards, Vec<Value>)>::new();
    let open = OPEN.with_borrow(Clone::clone);
    if let Some(open) = open.as_ref().filter(|open| !open.text) {
        drawn.push((OPEN_CARD.with(Clone::clone), rows::card(app, &org, &open.id).into_iter().collect()));
    }
    let said: Vec<_> = SAID.with_borrow(|said| said.values().map(|said| (said.cards.clone(), said.ids.clone())).collect());
    drawn.extend(said.into_iter().map(|(cards, ids)| (cards, ids.iter().filter_map(|id| came(app, &org, id)).collect())));
    {
        let engine = app.engine.borrow();
        let make = artifacts_view::plain_cards(app, &engine, None);
        for (cards, things) in &drawn {
            artifacts_view::update_cards(cards, make(things));
        }
    }
    for thing in drawn.iter().flat_map(|(_, things)| things) {
        artifacts_view::settle_shared(app, thing["artifact_id"].as_str().unwrap_or_default());
    }
    // A text has no card to say how saving its file goes.
    let text = open.filter(|open| open.text && rows::put(app, &org, &open.id));
    let said = text.map(|open| SharedString::from(app.engine.borrow().artifact_status(&things::name(&org, &open.id)))).unwrap_or_default();
    let bridge = window.global::<OrgBridge>();
    if bridge.get_selected_artifact_file() != said {
        bridge.set_selected_artifact_file(said);
    }
    artifacts_view::sync_clock(app);
}

/// What came with a message in a room. Not everybody in the room can open it.
fn came(app: &App, org: &OrgKey, id: &str) -> Option<Value> {
    let mut thing = rows::card(app, org, id)?;
    if app.people.borrow().artifact_closed(org, id) {
        // i18n: card under a message in an organization's room, in place of an artifact that this member may not see (nobody took anything away)
        thing["title"] = tr!("Not shared with you").into();
    }
    Some(thing)
}

/// Does what a key hint of card `id` says. False when the page has no such
/// card, or the card cannot do it.
pub(crate) fn act(app: &App, window: &AppWindow, id: &str, action: &str) -> bool {
    let Some(card) = drawn(app, window, id) else { return false };
    match action {
        "browser" => artifacts_view::open_in_browser(app, id),
        "open" if card.action.is_empty() => false,
        "open" => {
            artifacts_view::open(app, window, id);
            true
        }
        "share" => {
            crate::with_window(|app, window| crate::share_view::open(app, window, id));
            true
        }
        _ => artifacts_view::use_player(app, window, &card, action),
    }
}

/// A key that was pressed while the keyboard was on card `id`: Return and
/// Space do what a click does, and the keys of a chat's card do the same here.
pub(super) fn key(app: &App, window: &AppWindow, id: &str, chord: &str) -> bool {
    let facts = Facts { artifact: true, ..Facts::default() };
    let action = match chord {
        "Return" | "Space" => Some("artifact-open"),
        _ => keymap::action_for("pane", chord, &crate::commands::overrides(app), facts),
    };
    let action = match action {
        Some("artifact-open") => "open",
        Some("open-in-browser") => "browser",
        Some("artifact-expand") => "expand",
        Some("artifact-back") => "back",
        Some("artifact-forward") => "seek",
        Some("artifact-stop") => "stop",
        Some("newer-version") => "newer",
        Some("share-artifact") => "share",
        _ => return false,
    };
    act(app, window, id, action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, artifacts: &[&str]) -> OrgRoomMessage {
        OrgRoomMessage { id: id.into(), artifacts: artifacts.iter().map(|id| (*id).to_owned()).collect(), ..Default::default() }
    }

    fn card(id: &str) -> ArtifactItem {
        ArtifactItem { id: id.into(), ..Default::default() }
    }

    #[test]
    fn a_message_keeps_its_cards_for_as_long_as_it_is_there() {
        said(&[message("first", &["plan"]), message("second", &[]), message("third", &["map", "song"])]);
        let first = of_message("first");
        assert_eq!(SAID.with_borrow(HashMap::len), 2, "only what came with something has cards");
        assert_eq!(of_message("second").row_count(), 0);
        SAID.with_borrow(|said| said["first"].cards.push(card("shared:1")));

        said(&[message("first", &["plan"]), message("fourth", &["map"])]);
        assert_eq!(first.row_count(), 1, "they are not made anew under the pointer");
        assert!(of_message("first") == first && of_message("third").row_count() == 0);
        assert_eq!(models().len(), 3, "those of two messages, and the one of the open artifact");
    }

    #[test]
    fn the_page_has_one_card_or_a_text_that_is_read() {
        let shown = || OPEN_CARD.with(|card| card.row_count());
        open(Some(("song", false)));
        OPEN_CARD.with(|cards| cards.push(card("shared:1")));
        open(Some(("song", false)));
        assert_eq!((shown(), reads()), (1, false), "a newer version of it changes the card in place");
        open(Some(("clip", false)));
        assert_eq!(shown(), 0, "another one has its own");
        OPEN_CARD.with(|cards| cards.push(card("shared:2")));
        open(Some(("clip", true)));
        assert_eq!((shown(), reads()), (0, true), "it became a text");
        open(None);
        assert!(!reads());
    }
}
