//! The rows of shared artifacts, which every card, list, viewer and player
//! reads, whoever keeps the artifact. They hold what was read last, and the
//! reader of its files.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{OrgKey, artifact_row, artifact_scope};
use clarp_engine::{Keeper, KeptBy};
use clarp_engine::people::PeopleChange;
use serde_json::{Value, json};

use super::names;
use crate::{App, artifact_panel, playback};

/// Puts artifact `id` in its row as it was read last, whoever wanted to see
/// it. False when nothing is known of it, or the person may not read it any
/// more.
pub(crate) fn put(app: &App, org: &OrgKey, id: &str) -> bool {
    let mut people = app.people.borrow_mut();
    if people.artifact_closed(org, id) {
        return false;
    }
    let files = people.files(org, id);
    let Some(me) = people.organization(org).map(|organization| organization.me()) else { return false };
    let scope = artifact_scope(org, me, id);
    let Some(artifact) = people.known_artifact(org, id) else { return false };
    let opened = people.opened_artifact(org, id);
    // The text of an older version is not this one's.
    let read = opened.and_then(|opened| opened.detail.as_ref()).filter(|read| read.summary.revision >= artifact.revision);
    let text = read.filter(|_| !opened.is_some_and(|opened| opened.unread)).map(|read| read.content.as_str());
    let name = names::name(org, id);
    let row = artifact_row(&name, artifact, text);
    let problem = opened.and_then(|opened| opened.problem.clone()).filter(|_| text.is_none());
    drop(people);
    app.engine.borrow_mut().show_shared(&name, &Keeper { by: KeptBy::Organization(org.clone()), scope, files }, row, problem);
    true
}

/// The card of an artifact. One that the person may not see any more says so.
/// None for one that nothing is known of yet.
pub(crate) fn card(app: &App, org: &OrgKey, id: &str) -> Option<Value> {
    let name = names::name(org, id);
    if !put(app, org, id) {
        let gone = app.people.borrow().artifact_closed(org, id);
        return gone.then(|| json!({"artifact_id": name, "type": "document", "title": super::things::gone(), CLOSED: true}));
    }
    let shown = shown(&name);
    let mut row = app.engine.borrow().artifact_by_id(&shown)?;
    if shown != name {
        row[NEWER] = is_older(app, &shown).into();
        row["session"] = name.as_str().into();
        row["artifact_id"] = name.into();
    }
    Some(row)
}

/// What a card of the window's own says of itself: it shows the version that
/// plays, and a newer one is there.
pub(crate) const NEWER: &str = "newer";
/// And that the person may not see what it stands for, so that there is
/// nothing to do with it.
pub(crate) const CLOSED: &str = "closed";

/// What `name` stands for. A card stands for the version that plays, so that
/// the person can pause it there.
pub(crate) fn shown(name: &str) -> String {
    let played = playback::playing_session();
    let its = names::number(name).is_none() && names::number(&played).is_some() && names::named(&played) == names::named(name);
    if its { played } else { name.to_owned() }
}

/// The name of the version that is under `name` now, for somebody who reads
/// or plays it. A computer's artifact has only the one.
pub(crate) fn pin(app: &App, name: &str) -> String {
    let Some((org, id)) = names::named(name).filter(|_| names::number(name).is_none()) else { return name.to_owned() };
    drop_unused(app);
    let mut engine = app.engine.borrow_mut();
    let number = engine.artifact_row(name).and_then(|row| row["revision"].as_u64());
    let pinned = number.map(|number| names::version(&org, &id, number));
    pinned.filter(|pinned| engine.pin_shared(name, pinned)).unwrap_or_else(|| name.to_owned())
}

/// Whether a newer version of what is read or played as `name` is there. What
/// was one's own before is only looked at from what it is now.
pub(crate) fn is_older(app: &App, name: &str) -> bool {
    let card = names::of_card(name).filter(|_| names::own(name).is_none());
    let (Some(number), Some(card)) = (names::number(name), card) else { return false };
    app.engine.borrow().artifact_row(&card).and_then(|row| row["revision"].as_u64()).is_some_and(|newest| newest > number)
}

/// Puts an earlier version of the artifact in a row of its own, with the
/// reader that its files have today. False when nothing is known of it.
pub(crate) fn put_version(app: &App, org: &OrgKey, id: &str, number: u64, row: Value) -> bool {
    let mut engine = app.engine.borrow_mut();
    let Some(keeper) = engine.shared_keeper(&names::name(org, id)).cloned() else { return false };
    engine.show_shared(&names::version(org, id, number), &keeper, row, None);
    true
}

/// Versions that nobody reads or plays any more.
pub(crate) fn drop_unused(app: &App) {
    let (read, played) = (artifact_panel::current_id(), playback::playing_session());
    let mut engine = app.engine.borrow_mut();
    let unused: Vec<String> = engine
        .shared_names()
        .filter(|name| names::number(name).is_some() && *name != read && *name != played)
        .map(str::to_owned)
        .collect();
    for name in unused {
        engine.forget_shared(&name);
    }
}

/// Brings the rows that are there up to date. The answer names the artifacts
/// that are not the person's to read any more.
pub(super) fn follow(app: &App, changes: &[PeopleChange]) -> Vec<(OrgKey, String)> {
    let everything = changes.contains(&PeopleChange::Account);
    let mut held: Vec<(OrgKey, String)> = Vec::new();
    for artifact in app.engine.borrow().shared_names().filter_map(names::named) {
        if !held.contains(&artifact) {
            held.push(artifact);
        }
    }
    held.retain(|(org, id)| {
        let told = |change: &PeopleChange| match change {
            PeopleChange::Artifact(of, which) => of == org && which == id,
            PeopleChange::Person(ChatKey::Teammate { org: of, .. }) => of == org,
            _ => false,
        };
        (everything || changes.iter().any(told)) && !put_again(app, org, id)
    });
    held
}

/// False when the person may not read it any more.
fn put_again(app: &App, org: &OrgKey, id: &str) -> bool {
    let known = app.people.borrow().known_artifact(org, id).is_some();
    if known {
        return put(app, org, id);
    }
    // One that nobody looks at now stays as it was, with today's reader.
    let mut people = app.people.borrow_mut();
    let files = people.files(org, id);
    let Some(me) = people.organization(org).filter(|_| !people.artifact_closed(org, id)).map(|organization| organization.me()) else { return false };
    let scope = artifact_scope(org, me, id);
    drop(people);
    let name = names::name(org, id);
    let mut engine = app.engine.borrow_mut();
    // Somebody else signed in there.
    let theirs = engine.shared_keeper(&name).is_some_and(|keeper| keeper.scope != scope);
    if theirs {
        return false;
    }
    if let Some(row) = engine.artifact_by_id(&name) {
        engine.show_shared(&name, &Keeper { by: KeptBy::Organization(org.clone()), scope, files }, row, None);
    }
    true
}
