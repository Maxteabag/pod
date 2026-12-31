//! What was shared in a chat between people, where a chat's artifacts are
//! listed: on the side panel and in the gallery. A shared artifact that no
//! chat led to is a list of its own.

use std::collections::HashMap;
use std::future::Future;

use clarp_core::chat_key::{ChatKey, names_shared};
use clarp_engine::people::Link;
use clarp_engine::publications::{Kind, Publication, State, merge};
use clarp_presenter::ports::PublicationsDataPort;
use serde_json::Value;

use super::{names, rows};
use crate::{App, control, publications_view};

/// The artifacts of the chat that the window calls `list`, in the order of the
/// chat, or the one of that name. None when `list` is an agent's.
pub(crate) fn listed(app: &App, list: &str) -> Option<Vec<Value>> {
    if let Some((org, id)) = names::named(list) {
        return Some(rows::card(app, &org, &id).into_iter().collect());
    }
    let chat = app.teammate(list)?;
    let ChatKey::Teammate { org, .. } = &chat else { return None };
    let newest_first: Vec<_> = app.people.borrow().shared(&chat).map(|artifact| artifact.artifact_id.clone()).collect();
    Some(newest_first.iter().rev().filter_map(|id| rows::card(app, org, id)).collect())
}

/// The newest of it is asked for, for a list that opens. False when `list` is
/// an agent's.
pub(crate) fn look(app: &App, list: &str) -> bool {
    let Some(chat) = app.teammate(list) else { return names_shared(list) };
    app.people.borrow_mut().look_at_shared(&chat);
    true
}

/// Who a list is of: the person the chat is with, or the organization that
/// keeps the one artifact.
pub(crate) fn owner(app: &App, list: &str) -> Option<String> {
    let people = app.people.borrow();
    match app.teammate(list) {
        Some(chat) => people.person(&chat).map(|person| person.name.to_owned()),
        None => names::named(list).and_then(|(org, _)| people.organization(&org).map(|org| org.name.clone())),
    }
}

/// The list that artifact `name` is read from: the one it is in already, or
/// that of the chat in front. "" when it came from no chat.
pub(crate) fn around(app: &App, name: &str, listed_last: &str) -> String {
    let Some(card) = names::of_card(name) else { return String::new() };
    let front = control::composer_chat(app).filter(ChatKey::is_teammate).map(|chat| app.name_for(&chat));
    let has = |list: &String| app.teammate(list).is_some() && listed(app, list).is_some_and(|rows| rows.iter().any(|row| row["artifact_id"] == card));
    [Some(listed_last.to_owned()), front].into_iter().flatten().find(has).unwrap_or_default()
}

/// The gallery that has what plays as `name`, for a player that goes back
/// there.
pub(crate) fn gallery_of(app: &App, name: &str) -> String {
    if let Some(own) = names::own(name) {
        let engine = app.engine.borrow();
        return engine.artifact_row(&own).and_then(|row| row["session"].as_str().map(str::to_owned)).unwrap_or_default();
    }
    let around = around(app, name, &publications_view::session());
    if around.is_empty() { names::of_card(name).unwrap_or_else(|| name.to_owned()) } else { around }
}

/// What the gallery reads of such a list.
pub(crate) struct Gallery {
    owner: String,
    state: State,
    items: Vec<Publication>,
    pictures: HashMap<String, String>,
    said: HashMap<String, String>,
}

/// The gallery of `list` with everything of `kind`. None when it is an
/// agent's.
pub(crate) fn gallery(app: &App, list: &str, kind: Option<Kind>) -> Option<Gallery> {
    let rows = listed(app, list)?;
    let (known, loading) = {
        let people = app.people.borrow();
        let org = match app.teammate(list) {
            Some(ChatKey::Teammate { org, .. }) => Some(org),
            _ => names::named(list).map(|(org, _)| org),
        };
        let connected = org.and_then(|org| people.organization(&org).map(|org| org.link == Link::Connected)).unwrap_or(false);
        (connected || !rows.is_empty(), app.teammate(list).is_some_and(|chat| people.looks_at_shared(&chat)))
    };
    let engine = app.engine.borrow();
    let said = rows.iter().filter_map(|row| row["artifact_id"].as_str()).map(|id| (id.to_owned(), engine.artifact_status(id).to_owned()));
    let state = State { known, loading, kind, ..State::default() };
    Some(Gallery::new(owner(app, list).unwrap_or_default(), state, &rows, said.collect()))
}

impl Gallery {
    fn new(owner: String, state: State, rows: &[Value], said: HashMap<String, String>) -> Self {
        let items = merge(&[], rows, None);
        let pictures = items.iter().filter(|item| item.kind == Kind::Image && !item.media_url.is_empty());
        let pictures = pictures.map(|item| (item.asset_id.clone(), format!("{}{}", item.artifact_id, item.media_url))).collect();
        Self { owner, state, items, pictures, said }
    }
}

impl PublicationsDataPort for Gallery {
    fn chat_name(&self, _: &str) -> String {
        self.owner.clone()
    }

    fn publications_state(&self, _: &str) -> State {
        self.state.clone()
    }

    fn publications(&self, _: &str) -> &[Publication] {
        &self.items
    }

    fn library_artifact_status(&self, _: &str, id: &str) -> &str {
        self.said.get(id).map(String::as_str).unwrap_or_default()
    }

    fn library_discard_pending(&self, _: &str, _: &str) -> bool {
        false
    }

    fn publication_image(&self, _: &str, asset_id: &str) -> Option<&str> {
        self.pictures.get(asset_id).map(String::as_str)
    }

    fn publication_image_failed(&self, _: &str, _: &str) -> bool {
        false
    }

    fn between_people(&self) -> bool {
        true
    }
}

/// Reads the file that a picture of a [`Gallery`] is in. None when `picture`
/// is not one of those, or nobody can read it now.
pub(crate) fn read(app: &App, picture: &str) -> Option<impl Future<Output = Result<Vec<u8>, String>> + Send + use<>> {
    let (name, path) = picture.split_at(picture.find('/')?);
    let files = app.engine.borrow().shared_keeper(name)?.files.clone()?;
    let path = path.to_owned();
    Some(async move { files.whole(&path).await.map_err(|error| error.message()) })
}

#[cfg(test)]
mod tests {
    use clarp_presenter::publications::project_publications;
    use serde_json::json;

    use super::*;

    fn gallery(rows: &[Value], kind: Option<Kind>) -> Gallery {
        let said = [("shared:2".to_owned(), "Downloading…".to_owned())].into();
        Gallery::new("bob".into(), State { known: true, kind, ..State::default() }, rows, said)
    }

    #[test]
    fn a_chat_between_people_has_the_gallery_of_an_agents() {
        let rows = [
            json!({"artifact_id": "shared:1", "session": "shared:1", "type": "document", "title": "Lake plan", "created_at": 1000}),
            json!({"artifact_id": "shared:2", "session": "shared:2", "type": "file", "title": "Floor plan", "created_at": 3000, "mime_type": "image/png", "url": "/v1/media/med_floor", "size_bytes": 12}),
            json!({"artifact_id": "shared:3", "session": "shared:3", "type": "audio", "title": "Survey", "created_at": 2000, "url": "/v1/media/med_survey", "duration_ms": 9000}),
            json!({"artifact_id": "shared:4", "type": "document", "title": "No longer shared with you"}),
        ];
        let shown = project_publications(&gallery(&rows, None), "teammate:1", None);
        assert_eq!(shown.agent, "bob");
        let seen: Vec<_> = shown.rows.iter().map(|row| (row.title.as_str(), row.kind.as_str(), row.image_source.as_str(), row.status.as_str())).collect();
        assert_eq!(seen, [
            ("Floor plan", "image", "shared:2/v1/media/med_floor", "Downloading…"),
            ("Survey", "audio", "", ""),
            ("Lake plan", "document", "", ""),
            ("No longer shared with you", "document", "", ""),
        ]);
        assert!(shown.rows.iter().all(|row| !row.deletable), "whoever shared it keeps it");
        let pictures = project_publications(&gallery(&rows, Some(Kind::Image)), "teammate:1", None);
        assert_eq!(pictures.rows.len(), 1);
        assert_eq!(pictures.footer, "All 1 shown");
    }
}
