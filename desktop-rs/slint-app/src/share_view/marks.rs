//! The small sign on what others can read too: on its card, in the side
//! panel's list and on the panel itself. Words stand beside it once the person
//! has to know something, or to do it.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{OrgKey, Sharing};
use clarp_core::own_sharing::{OwnShare, ShareState};
use clarp_engine::Change;
use clarp_engine::people::{People, PeopleChange};
use clarp_engine::sharing::Place;
use clarp_presenter::sharing::{Mark, Say, copied, mark, own_mark};
use serde_json::Value;
use slint::{ComponentHandle, Model, VecModel};

use crate::people_view::{self, names};
use crate::{App, AppWindow, ArtifactItem, ArtifactPanelBridge, artifact_panel, org_view};

/// What a sign could not say yet.
enum Want {
    /// Who reads the artifact, after so many changes of that.
    Readers(OrgKey, String, u64),
    /// Who made this version of it.
    Rival(OrgKey, String, u64),
    Name(OrgKey, UserId),
}

thread_local! {
    static WANTED: RefCell<Vec<Want>> = const { RefCell::new(Vec::new()) };
    /// Whether the cards have room for a sign, and where the person was signed
    /// in, when they were made.
    static MADE_FOR: RefCell<(bool, Vec<Place>)> = const { RefCell::new((false, Vec::new())) };
}

/// Whatever is drawn now cannot ask by itself: that is done right after it.
fn want(want: Want) {
    let first = WANTED.with_borrow_mut(|wanted| {
        wanted.push(want);
        wanted.len() == 1
    });
    if first {
        slint::Timer::single_shot(Duration::ZERO, || crate::with_window(ask));
    }
}

fn ask(app: &Rc<App>, window: &AppWindow) {
    for want in WANTED.take() {
        let mut people = app.people.borrow_mut();
        match want {
            Want::Readers(org, id, change) => people.look_at_sharing(&org, [(id, change)]),
            Want::Rival(org, id, number) => people.look_at_rival(&org, &id, number),
            Want::Name(org, user) => people.look_at_member(&org, &user),
        }
    }
    people_view::settle(app, window);
}

/// Says of the artifacts that are drawn now who else can read them. What it
/// does not know it asks for, and the cards say it once it is there.
pub(crate) struct Signs<'a> {
    app: &'a App,
    places: Vec<Place>,
    /// There is somebody to share with. Then a card has room for the sign also
    /// where it has none, so that nothing moves when there is one.
    pub room: bool,
}

impl<'a> Signs<'a> {
    pub(crate) fn new(app: &'a App) -> Self {
        let people = app.people.borrow();
        Self { app, places: people.places(), room: !people.organizations().is_empty() }
    }

    pub(crate) fn of(&self, artifact: &Value) -> Option<Mark> {
        match names::named(artifact["artifact_id"].as_str()?) {
            Some((org, id)) => self.of_theirs(&org, &id),
            None => self.of_own(&OwnShare::of(artifact)?),
        }
    }

    /// Those of them that have a sign.
    pub(crate) fn of_all<'v>(&self, artifacts: impl IntoIterator<Item = &'v Value>) -> BTreeMap<String, Mark> {
        artifacts.into_iter().filter_map(|artifact| Some((artifact["artifact_id"].as_str()?.to_owned(), self.of(artifact)?))).collect()
    }

    /// The sign of what only an organization has. Of a copy it says where it
    /// came from, too.
    pub(crate) fn of_theirs(&self, org: &OrgKey, id: &str) -> Option<Mark> {
        let people = self.app.people.borrow();
        let sharing = self.readers(&people, org, id)?;
        let Mark { label, words } = mark(&people.organization(org)?.name, &sharing, &self.owner(&people, org, &sharing))?;
        let from = self.came_from(&people, org, id);
        Some(Mark { label: if from.is_empty() { label } else { format!("{label}\n{from}") }, words })
    }

    /// Where the person is signed in, and may read this.
    fn place(&self, people: &People, org: &OrgKey, id: &str) -> Option<&Place> {
        self.places.iter().find(|place| place.org == *org).filter(|_| !people.artifact_closed(org, id))
    }

    /// Who reads what only an organization has.
    fn readers(&self, people: &People, org: &OrgKey, id: &str) -> Option<Sharing> {
        self.place(people, org, id).and_then(|_| people.sharing_of(org, id))
    }

    /// Where a copy of something from a chat came from, a sentence on each
    /// line. Nothing for anything else.
    pub(crate) fn copied(&self, org: &OrgKey, id: &str) -> String {
        self.came_from(&self.app.people.borrow(), org, id)
    }

    fn came_from(&self, people: &People, org: &OrgKey, id: &str) -> String {
        let from = people.known_artifact(org, id).and_then(|artifact| artifact.copied_from.as_ref());
        let Some((place, from)) = self.place(people, org, id).zip(from) else { return String::new() };
        copied(from, &place.me, |user| self.called(people, org, user))
    }

    fn of_own(&self, share: &OwnShare) -> Option<Mark> {
        // Its computer calls the organization by its ID alone.
        let Some(Place { org, .. }) = self.places.iter().find(|place| place.org.org_id == share.org_id) else {
            return own_mark("", share, None, "", None);
        };
        let people = self.app.people.borrow();
        let there = share.artifact_id.as_str();
        let sharing = people.sharing_of(org, there);
        let old = sharing.as_ref().is_none_or(|sharing| sharing.revision < share.sharing_revision);
        if old && !there.is_empty() && share.state != ShareState::Revoked {
            want(Want::Readers(org.clone(), there.to_owned(), share.sharing_revision));
        }
        let rival = match share.state {
            ShareState::Conflict { revision } => people.rival(org, there, revision).or_else(|| {
                want(Want::Rival(org.clone(), there.to_owned(), revision));
                None
            }),
            _ => None,
        };
        let owner = sharing.as_ref().map(|sharing| self.owner(&people, org, sharing)).unwrap_or_default();
        own_mark(&people.organization(org)?.name, share, sharing.as_ref(), &owner, rival.map(|version| &version.author))
    }

    /// What whoever it belongs to is called. Nothing for the person themselves.
    fn owner(&self, people: &People, org: &OrgKey, sharing: &Sharing) -> String {
        let me = self.places.iter().find(|place| place.org == *org).map(|place| &place.me);
        let owner = sharing.owner.as_ref().filter(|owner| Some(*owner) != me);
        owner.map(|owner| self.called(people, org, owner)).unwrap_or_default()
    }

    /// What somebody is called. Nothing until that is known.
    fn called(&self, people: &People, org: &OrgKey, user: &UserId) -> String {
        people.member_name(org, user).map(str::to_owned).unwrap_or_else(|| {
            want(Want::Name(org.clone(), user.clone()));
            String::new()
        })
    }

    /// What say the person has in who reads what the window calls `name`.
    pub(crate) fn say(&self, name: &str) -> Say {
        if let Some((org, id)) = names::named(name) {
            let people = self.app.people.borrow();
            let in_a_chat = self.place(&people, &org, &id).and_then(|_| people.copies_from(&org, &id)).is_some();
            return if in_a_chat { Say::Copy } else { Say::of(self.readers(&people, &org, &id).as_ref()) };
        }
        let own = names::own(name);
        match self.app.engine.borrow().own_artifact(own.as_deref().unwrap_or(name)) {
            Some(artifact) => Say::of_own(artifact.share.as_ref(), !self.places.is_empty()),
            None => Say::Nothing,
        }
    }

    /// Has cards that are drawn already say it as it is now. `mine`: those of
    /// the person's own that somebody else can read.
    fn renew(&self, cards: &VecModel<ArtifactItem>, mine: &HashSet<String>) {
        for (at, mut card) in cards.iter().enumerate() {
            let mark = match names::named(&card.id) {
                Some((org, id)) => self.of_theirs(&org, &id),
                None if mine.contains(card.id.as_str()) => match self.app.engine.borrow().artifact_row(&card.id) {
                    Some(row) => self.of(&row),
                    None => continue,
                },
                None => continue,
            };
            let Mark { label, words } = mark.unwrap_or_default();
            if card.shared != label || card.shared_words != words {
                (card.shared, card.shared_words) = (label.into(), words.into());
                cards.set_row_data(at, card);
            }
        }
    }
}

/// What of it decides how high a card is, for whoever measures it again.
pub(crate) fn footprint(artifact: &Value) -> &'static str {
    let mark = OwnShare::of(artifact).and_then(|share| own_mark("", &share, None, "", None));
    match mark {
        None => "",
        Some(mark) if mark.words.is_empty() => "~",
        Some(_) => "~~",
    }
}

/// Who reads what is drawn is known now, or has changed, or what they are
/// called.
pub(super) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    use PeopleChange::{Account, Artifact, Person};
    if !changes.iter().any(|change| matches!(change, Account | Artifact(..) | Person(_))) {
        return;
    }
    let signs = Signs::new(app);
    let (room, places) = MADE_FOR.replace((signs.room, signs.places.clone()));
    if room != signs.room {
        // Every title is narrower than it was measured, or wider.
        app.rebuild_transcripts();
        app.refresh(&[Change::Panes]);
    } else if places != signs.places {
        // What can be done about them is another thing now too.
        app.refresh(&[Change::Updates]);
    } else {
        let others = |row: &&Value| row["org_sync"].is_object();
        let mine: HashSet<String> = {
            let engine = app.engine.borrow();
            engine.update_artifacts().iter().filter(others).filter_map(|row| row["artifact_id"].as_str().map(str::to_owned)).collect()
        };
        app.pane_state.borrow().iter().flat_map(|pane| pane.card_models()).for_each(|cards| signs.renew(cards, &mine));
        org_view::cards::models().iter().for_each(|cards| signs.renew(cards, &mine));
    }
    on_panel(app, window);
    org_view::who_reads(app, window);
}

/// The side panel says it of what is on it, whichever version that is.
pub(crate) fn on_panel(app: &App, window: &AppWindow) {
    let name = artifact_panel::current_id();
    let signs = Signs::new(app);
    let now = names::own(&name);
    let mark = app.engine.borrow().artifact_row(now.as_deref().unwrap_or(&name)).and_then(|row| signs.of(&row)).unwrap_or_default();
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_shared(mark.label.into());
    // The line over the artifact says it while it asks about it.
    bridge.set_shared_words(if artifact_panel::asks_about_others(window) { String::new() } else { mark.words }.into());
    bridge.set_share_label(signs.say(&name).label().into());
    artifact_panel::sync_transcript(app, window);
}

/// The chat of an artifact that others changed at the same time as it was
/// changed here.
pub(super) fn changed_apart(app: &App, name: &str) -> Option<String> {
    let engine = app.engine.borrow();
    let row = engine.artifact_row(name)?;
    let apart = matches!(OwnShare::of(&row)?.state, ShareState::Conflict { .. });
    apart.then(|| row["session"].as_str().unwrap_or_default().to_owned())
}

/// What is read on the side panel, or what its list is at.
pub(super) fn on_the_panel(window: &AppWindow) -> Option<String> {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_open() {
        return None;
    }
    if bridge.get_mode() == "list" {
        let at = usize::try_from(bridge.get_selected_index()).ok()?;
        return bridge.get_items().row_data(at).map(|item| item.id.to_string());
    }
    Some(artifact_panel::current_id()).filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A line of words makes a card higher. Nothing else of it does.
    #[test]
    fn a_card_is_measured_again_once_there_is_something_to_know() {
        let card = |state: &str, failed: Value| {
            footprint(&json!({"artifact_id": "plan", "org_sync": {"org_id": "org_alpha", "org_artifact_id": "art_1", "state": state, "failed": failed}}))
        };
        assert_eq!(footprint(&json!({"artifact_id": "plan", "org_sync": null})), "");
        let quiet = card("live", Value::Null);
        assert_eq!(card("sending", Value::Null), quiet, "a change on its way is nothing to know about");
        for (state, failed) in [("sending", json!("org_unreachable")), ("conflict", Value::Null), ("stopping", Value::Null), ("revoked", Value::Null)] {
            assert!(!card(state, failed).is_empty() && card(state, json!("x")) != quiet, "{state}");
        }
    }
}
