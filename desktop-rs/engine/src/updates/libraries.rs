//! Each connection owns its library catalog and writes.

use clarp_core::artifact_libraries::{self as wire, Library};
use serde_json::json;

use super::*;

#[derive(Default)]
pub(super) struct Libraries {
    offered: bool,
    rows: Vec<Library>,
    reading: Option<String>,
    read_again: bool,
    writing: Option<String>,
    error: String,
    filter: Option<Filter>,
}

struct Filter {
    id: String,
    qualify: bool,
    tag: Option<String>,
    again: bool,
    rows: Vec<Value>,
}

impl Libraries {
    pub(super) fn filtered_rows(&self) -> Option<&[Value]> {
        self.filter.as_ref().map(|filter| filter.rows.as_slice())
    }

    pub(super) fn retire(&mut self) {
        self.reading = None;
        self.read_again = false;
        if let Some(filter) = &mut self.filter {
            filter.tag = None;
            filter.again = false;
        }
        if self.writing.take().is_some() {
            self.error =
                clarp_core::tr!("The connection changed before the library change was confirmed.");
        }
    }
}

impl Engine {
    /// What the library on screen holds.
    pub(crate) fn library_rows(&self) -> &[Value] {
        self.updates.libraries.filtered_rows().unwrap_or_default()
    }

    pub(crate) fn note_artifact_libraries(&mut self, info: &Object) {
        let offered = wire::offered(info);
        if self.updates.libraries.offered == offered {
            return;
        }
        let filter = self.updates.libraries.filter.take();
        self.updates.libraries = Libraries {
            offered,
            filter,
            ..Libraries::default()
        };
        if self.updates.feeds[Feed::Artifacts as usize].generation > 0 {
            self.refresh_artifact_libraries();
        }
        self.changes.push(Change::Updates);
    }

    pub fn select_artifact_library(&mut self, selected: Option<(&str, &str)>) {
        let root_host = self.server_id.clone();
        self.set_library_filter(
            selected
                .filter(|(host, _)| *host == root_host)
                .map(|(_, id)| id),
            false,
        );
        for peer in &mut self.peers.list {
            peer.engine.set_library_filter(
                selected
                    .filter(|(host, _)| *host == peer.server_id)
                    .map(|(_, id)| id),
                true,
            );
        }
    }

    fn set_library_filter(&mut self, id: Option<&str>, qualify: bool) {
        let filter = &mut self.updates.libraries.filter;
        if filter.as_ref().map(|f| f.id.as_str()) == id {
            return;
        }
        *filter = id.map(|id| Filter {
            id: id.to_owned(),
            qualify,
            tag: None,
            again: false,
            rows: Vec::new(),
        });
        self.refresh_library_filter();
    }

    fn refresh_library_filter(&mut self) {
        if !self.local_library_writes() {
            return;
        }
        let Some(filter) = &mut self.updates.libraries.filter else {
            return;
        };
        if filter.tag.is_some() {
            filter.again = true;
            return;
        }
        let query = clarp_core::endpoint::percent_encode_segment(&filter.id);
        let tag = self.updates.next_artifact_tag("library-filter", "");
        if let Some(filter) = &mut self.updates.libraries.filter {
            filter.tag = Some(tag.clone());
        }
        self.api.get_with_timeout(
            &tag,
            &format!("/artifacts?library_id={query}&representation=flat-v1&limit=500"),
            UPDATES_TIMEOUT,
        );
    }

    pub(crate) fn local_filtered_library_artifact(&self, id: &str) -> Option<&Value> {
        self.updates
            .libraries
            .filtered_rows()?
            .iter()
            .find(|row| row["artifact_id"] == id)
    }

    pub fn selected_library_artifacts(&self, host: &str, id: &str) -> Option<&[Value]> {
        let engine = if self.server_id() == host {
            self
        } else {
            self.peers
                .list
                .iter()
                .find(|peer| peer.server_id == host)?
                .engine
                .as_ref()
        };
        if !engine.artifact_identity_ready() || !engine.updates.libraries.offered {
            return None;
        }
        let filter = engine.updates.libraries.filter.as_ref()?;
        (filter.id == id).then_some(&filter.rows)
    }

    pub(super) fn refresh_artifact_libraries(&mut self) {
        self.refresh_library_filter();
        if !self.updates.libraries.offered || !self.artifact_identity_ready() {
            return;
        }
        if self.updates.libraries.reading.is_some() {
            self.updates.libraries.read_again = true;
            return;
        }
        let tag = self.updates.next_artifact_tag("library-list", "");
        self.api.get_with_timeout(&tag, wire::PATH, UPDATES_TIMEOUT);
        self.updates.libraries.reading = Some(tag);
    }

    pub fn poll_artifacts_library(&mut self) {
        for peer in &mut self.peers.list {
            peer.engine.poll_artifacts_library();
        }
        if self.connected && !self.outage_active() {
            if self.needs_artifacts_and_attention_feed() {
                for feed in Feed::ALL {
                    self.request_list(feed, false);
                }
            } else {
                self.request_library();
            }
        }
    }

    pub(crate) fn artifact_libraries_changed(&mut self) {
        if self.updates.feeds[Feed::Artifacts as usize].generation > 0 {
            self.request_library();
        } else if self.updates.libraries.reading.is_some()
            || !self.updates.libraries.rows.is_empty()
        {
            self.refresh_artifact_libraries();
        }
    }

    /// Catalog rows tagged with the connection that owns their IDs.
    pub fn artifact_library_catalogs(&self) -> impl Iterator<Item = (&str, &Library)> {
        std::iter::once(self)
            .chain(self.peers.list.iter().map(|peer| peer.engine.as_ref()))
            .filter(|engine| engine.artifact_identity_ready() && !engine.updates.identifying)
            .flat_map(|engine| {
                engine
                    .updates
                    .libraries
                    .rows
                    .iter()
                    .map(move |row| (engine.server_id(), row))
            })
    }

    pub fn refresh_library_options(&mut self, session: &str) {
        match self.peer_mut(session) {
            Some(Some((peer, _))) => peer.refresh_artifact_libraries(),
            Some(None) => {}
            None => self.refresh_artifact_libraries(),
        }
    }

    pub fn library_action_row(&self, session: &str, id: &str) -> Option<&Value> {
        self.selected_artifact(session, id).map(|(_, row)| row)
    }

    pub fn can_create_artifact_library(&self) -> bool {
        self.local_library_writes()
    }

    pub fn can_move_artifact_to_library(&self, session: &str) -> bool {
        self.artifact_host(session)
            .is_some_and(Self::local_library_writes)
    }

    fn local_library_writes(&self) -> bool {
        self.artifact_identity_ready()
            && !self.updates.identifying
            && self.updates.libraries.offered
    }

    pub fn artifact_library_status(&self, session: Option<&str>) -> (bool, &str) {
        let owner = session
            .and_then(|session| self.artifact_host(session))
            .unwrap_or(self);
        let state = &owner.updates.libraries;
        (state.writing.is_some(), &state.error)
    }

    pub fn create_artifact_library(&mut self, name: &str) -> bool {
        if name.trim().is_empty()
            || !self.local_library_writes()
            || self.updates.libraries.writing.is_some()
        {
            return false;
        }
        self.write_library(wire::PATH, json!({ "name": name }));
        true
    }

    pub fn move_artifact_to_library(
        &mut self,
        session: &str,
        id: &str,
        library: &str,
        scope: &str,
    ) -> bool {
        let Some((owner, _)) = self.selected_artifact(session, id) else {
            return false;
        };
        if owner.native_scope() != scope
            || !owner.local_library_writes()
            || owner.updates.libraries.writing.is_some()
        {
            return false;
        }
        if !library.is_empty()
            && !owner
                .updates
                .libraries
                .rows
                .iter()
                .any(|row| row.library_id == library && row.kind == wire::Kind::Custom)
        {
            return false;
        }
        let owner = match self.peer_mut(session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return false,
            None => self,
        };
        let id = clarp_core::endpoint::percent_encode_segment(id);
        owner.write_library(
            &format!("/artifacts/{id}/library"),
            json!({ "library_id": library }),
        );
        true
    }

    fn write_library(&mut self, path: &str, body: Value) {
        let tag = self.updates.next_artifact_tag("library-write", "");
        self.api.post_json(&tag, path, body, Some(UPDATES_TIMEOUT));
        self.updates.libraries.writing = Some(tag);
        self.updates.libraries.error.clear();
        self.changes.push(Change::Updates);
    }

    pub(crate) fn artifact_library_reply(
        &mut self,
        tag: &str,
        reply: Result<&Object, &str>,
    ) -> bool {
        let state = &mut self.updates.libraries;
        if tag.starts_with("library-filter:") {
            if let Some(filter) = &mut state.filter
                && filter.tag.as_deref() == Some(tag)
            {
                filter.tag = None;
                if let Ok(object) = reply
                    && let Some(Value::Array(rows)) = object.get("artifacts")
                {
                    let mut rows = rows.clone();
                    if filter.qualify {
                        for row in &mut rows {
                            if let Some(session) = row["session"]
                                .as_str()
                                .filter(|session| !session.is_empty())
                            {
                                row["session"] =
                                    clarp_core::all_hosts::qualify(&self.server_id, session).into();
                            }
                        }
                    }
                    filter.rows = rows;
                    self.changes.push(Change::Updates);
                } else if let Err(error) = reply {
                    self.updates.error = error.to_owned();
                    self.changes.push(Change::Updates);
                }
                if std::mem::take(&mut filter.again) {
                    self.refresh_library_filter();
                }
            }
            return true;
        }
        if tag.starts_with("library-list:") {
            if state.reading.as_deref() == Some(tag) {
                state.reading = None;
                if let Ok(object) = reply
                    && let Some(Value::Array(rows)) = object.get("libraries")
                {
                    state.rows = rows.iter().filter_map(Library::from_wire).collect();
                    self.changes.push(Change::Updates);
                }
                if std::mem::take(&mut state.read_again) {
                    self.refresh_artifact_libraries();
                }
            }
            return true;
        }
        if tag.starts_with("library-write:") {
            if state.writing.as_deref() == Some(tag) {
                state.writing = None;
                if let Err(error) = reply {
                    state.error = error.to_owned();
                }
                self.changes.push(Change::Updates);
                self.request_library();
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_libraries_discards_the_superseded_filtered_reply() {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.server_id = "primary".into();
        engine.select_artifact_library(Some(("primary", "first")));
        assert!(!engine.can_create_artifact_library());
        assert!(
            engine
                .selected_library_artifacts("primary", "first")
                .is_none()
        );

        let info =
            json!({"contract": {"host":268}, "capabilities": {"features":["artifact_libraries"]}});
        engine.note_artifact_libraries(info.as_object().unwrap());
        engine.refresh_artifact_libraries();
        let filter_tag = |engine: &Engine| {
            engine
                .updates
                .libraries
                .filter
                .as_ref()
                .unwrap()
                .tag
                .as_ref()
                .unwrap()
                .clone()
        };
        let first = filter_tag(&engine);
        engine.select_artifact_library(Some(("primary", "second")));
        let second = filter_tag(&engine);
        let late = json!({"artifacts":[{"artifact_id":"late"}]});
        assert!(engine.artifact_library_reply(&first, Ok(late.as_object().unwrap())));
        assert!(
            engine
                .selected_library_artifacts("primary", "second")
                .unwrap()
                .is_empty()
        );
        let latest = json!({"artifacts":[{"artifact_id":"shown","session":"ada"}]});
        assert!(engine.artifact_library_reply(&second, Ok(latest.as_object().unwrap())));
        assert_eq!(
            engine
                .selected_library_artifacts("primary", "second")
                .unwrap()[0]["artifact_id"],
            "shown"
        );
        assert_eq!(
            engine.library_action_row("ada", "shown").unwrap()["artifact_id"],
            "shown"
        );
        assert!(engine.update_artifacts().is_empty());
    }
}
