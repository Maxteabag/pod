//! Bare artifact ids are usable only when the listed row and all held
//! publications agree on one Host. Attention aliases never identify a form.

use std::borrow::Cow;

use clarp_core::all_hosts;
use clarp_core::chat_key::Session;
use serde_json::Value;

use crate::Engine;
use crate::shared_rows::only_here;

#[derive(Clone, Copy)]
pub(super) struct Location {
    pub(super) peer: Option<usize>,
    pub(super) row: usize,
}

struct Selection<'a> {
    peer: Option<usize>,
    row: &'a Value,
    publication: bool,
}

/// Distinguish a collision from a missing row (e.g. a hydration's 404).
struct Unavailable;

impl Engine {
    fn artifact_selection(&self, id: &str) -> Result<Option<Selection<'_>>, Unavailable> {
        if id.is_empty() {
            return Ok(None);
        }
        if only_here(id) {
            return Err(Unavailable);
        }
        let mut selected = if let Some(rows) = self.merged_artifacts() {
            // A peer can be replaced before the next merge in this pump.
            if self.peers.updates_stamp.is_none() {
                return Err(Unavailable);
            }
            match self.peers.artifact_locations.get(id) {
                Some(Some(location)) => Some(Selection {
                    peer: location.peer,
                    row: &rows[location.row],
                    publication: false,
                }),
                Some(None) => return Err(Unavailable),
                None => None,
            }
        } else {
            self.updates
                .artifacts()
                .iter()
                .find(|row| row.get("artifact_id").and_then(Value::as_str) == Some(id))
                .map(|row| Selection {
                    peer: None,
                    row,
                    publication: false,
                })
        };

        // Publications can change without a merge. An Updates row wins
        // over an older copy on the same Host, never over another Host.
        let hosts = std::iter::once((None, self)).chain(
            self.peers
                .list
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.server_id.is_empty())
                .map(|(i, p)| (Some(i), p.engine.as_ref())),
        );
        for (peer, engine) in hosts {
            if selected.as_ref().is_some_and(|s| s.peer == peer) {
                continue;
            }
            if let Some(row) = engine.local_filtered_library_artifact(id) {
                if selected.is_some() {
                    return Err(Unavailable);
                }
                selected = Some(Selection { peer, row, publication: false });
            } else if let Some(row) = engine.local_publication_artifact(id) {
                if selected.is_some() {
                    return Err(Unavailable);
                }
                selected = Some(Selection {
                    peer,
                    row,
                    publication: true,
                });
            }
        }
        if let Some(selection) = &selected {
            let owner = match selection.peer {
                Some(i) => self.peers.list.get(i).ok_or(Unavailable)?.engine.as_ref(),
                None => self,
            };
            if !owner.artifact_identity_ready() {
                return Err(Unavailable);
            }
        }
        Ok(selected)
    }

    /// A missing id can have fallen off the page. A collision, an
    /// unverified merge or a different owner is never a page eviction.
    pub(crate) fn media_id_available(&self, owner: &Self, id: &str) -> bool {
        match self.artifact_selection(id) {
            Ok(None) => true,
            Ok(Some(s)) => std::ptr::eq(owner, s.peer.map_or(self, |i| self.peers.list[i].engine.as_ref())),
            Err(_) => false,
        }
    }

    /// The owner of the same row artifact_row returns. An unknown id
    /// cannot authorize opening the primary's journal.
    pub fn form_owner(&self, id: &str) -> Option<&Self> {
        match self.artifact_selection(id).ok()??.peer {
            Some(i) => Some(&self.peers.list[i].engine),
            None => Some(self),
        }
    }

    pub fn form_owner_origin(&self, id: &str) -> Option<String> {
        self.form_owner(id).map(Self::form_event_origin)
    }

    pub(crate) fn form_owner_mut(&mut self, id: &str) -> Option<&mut Self> {
        match self.artifact_selection(id).ok()??.peer {
            Some(i) => Some(&mut self.peers.list[i].engine),
            None => Some(self),
        }
    }

    pub(crate) fn can_submit_unlisted(&self) -> bool {
        // A standalone engine can post a known form before loading any
        // list. After dropping peers a bare id might be a retired peer's.
        self.peers.list.is_empty() && self.peers.generation == 0 && !self.peers.enabled
    }

    /// on_peer! distinguishes an unavailable target from an unlisted
    /// primary item (e.g. a deleted row's hydration state).
    pub(crate) fn artifact_peer_ref(&self, id: &str) -> Option<Option<(&Self, Session)>> {
        if only_here(id) {
            return Some(None);
        }
        if self.peers.list.is_empty() {
            return (!self.artifact_identity_ready()).then_some(None);
        }
        match self.artifact_selection(id) {
            Ok(Some(Selection { peer: Some(i), .. })) => {
                Some(Some((&self.peers.list[i].engine, Session::default())))
            }
            Err(_) => Some(None),
            _ => None,
        }
    }

    pub(crate) fn artifact_peer_mut(&mut self, id: &str) -> Option<Option<(&mut Self, Session)>> {
        if only_here(id) {
            return Some(None);
        }
        if self.peers.list.is_empty() {
            return (!self.artifact_identity_ready()).then_some(None);
        }
        match self.artifact_selection(id) {
            Ok(Some(Selection { peer: Some(i), .. })) => {
                Some(Some((&mut self.peers.list[i].engine, Session::default())))
            }
            Err(_) => Some(None),
            _ => None,
        }
    }

    /// Updates rows already have qualified sessions. Only a publication
    /// from a peer needs a copy for qualification.
    pub fn artifact_row(&self, id: &str) -> Option<Cow<'_, Value>> {
        if let Some(row) = self.shared_row(id) {
            return Some(Cow::Borrowed(row));
        }
        self.artifact_with_owner(id).map(|(row, _)| row)
    }

    pub(crate) fn artifact_with_owner(&self, id: &str) -> Option<(Cow<'_, Value>, &Self)> {
        let selected = self.artifact_selection(id).ok()??;
        let owner = selected
            .peer
            .map_or(self, |i| self.peers.list[i].engine.as_ref());
        let row = if selected.publication {
            self.qualified_publication(selected.peer, selected.row)
        } else {
            Cow::Borrowed(selected.row)
        };
        Some((row, owner))
    }

    /// A book may hold an older copy on that same Host.
    pub fn held_publication_artifact(&self, id: &str) -> Option<Value> {
        let selected = self.artifact_selection(id).ok()??;
        let owner = selected
            .peer
            .map_or(self, |i| self.peers.list[i].engine.as_ref());
        let row = owner.local_publication_artifact(id)?;
        Some(self.qualified_publication(selected.peer, row).into_owned())
    }

    fn qualified_publication<'a>(&self, peer: Option<usize>, row: &'a Value) -> Cow<'a, Value> {
        let mut row = Cow::Borrowed(row);
        if let Some(i) = peer
            && let Some(session) = row
                .get("session")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            let qualified = all_hosts::qualify(&self.peers.list[i].server_id, session);
            row.to_mut()["session"] = Value::String(qualified);
        }
        row
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    use crate::{Config, TranscriptImageReply};
    use serde_json::json;

    // No endpoint is started. Inspect the real request slot on each engine
    // and deliver the response directly, before the pump runs.
    fn library(row: Value) -> Engine {
        let mut app = Engine::new(Config {
            base_url: "https://primary.invalid".into(),
            token: "primary".into(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        }, || {}).unwrap();
        let url = "https://peer.invalid";
        let mut peer = app.peer_engine(url, "peer", "b");
        peer.artifact_summary_server_info(json!({"server_id":"b"}).as_object().unwrap());
        peer.updates.artifacts_mut().push(row);
        app.peers.enabled = true;
        app.peers.list.push(super::super::Peer {
            url: url.into(),
            label: "B".into(),
            server_id: "b".into(),
            engine: Box::new(peer),
            handed_over: false,
            repair: None,
            settled: true,
        });
        app.rebuild_merged();
        app
    }

    #[test]
    fn upload_image_support_follows_the_owner_and_the_current_handshake() {
        let mut app = library(json!({"type": "file", "artifact_id": "doc"}));
        let path = "/upload-image/author/u-0123456789abcdef01234567-test.png";
        let advertised = json!({"capabilities":{"features":["upload_image"]}});
        let absent = json!({"contract":{"host":999,"features":{"upload_image":254}}});
        app.server_info_loaded = true;
        app.note_upload_image_offer(absent.as_object().unwrap());
        assert!(!app.upload_image_supported("author"));
        assert!(app.fetch_inline_picture("author", "https://primary.invalid", path).is_none());
        app.note_upload_image_offer(advertised.as_object().unwrap());
        assert!(app.upload_image_supported("author"));
        assert!(!app.upload_image_supported("@missing/author"));
        assert!(!app.upload_image_supported("@b/author"));
        assert!(app.fetch_inline_picture("@b/author", "https://peer.invalid", path).is_none());
        {
            let peer = &mut app.peers.list[0].engine;
            peer.server_info_loaded = true;
            peer.note_upload_image_offer(advertised.as_object().unwrap());
        }
        app.note_upload_image_offer(absent.as_object().unwrap());
        assert!(app.upload_image_supported("@b/author"));
        assert!(!app.upload_image_supported("author"));
        app.peers.list[0].engine.invalidate_notification_features();
        assert!(!app.upload_image_supported("@b/author"));
        assert!(app.fetch_transcript_image("@b/author", "https://peer.invalid", path).is_none());
        app.note_upload_image_offer(advertised.as_object().unwrap());
        app.server_info_loaded = false;
        assert!(!app.upload_image_supported("author"));
    }

    #[test]
    fn artifact_preview_consumes_only_the_file_owners_reply_with_or_without_chat() {
        let row = json!({"type":"file","artifact_id":"doc","url":"/same"});
        for session in [None, Some(""), Some("author")] {
            let mut row = row.clone();
            if let Some(session) = session {
                row["session"] = json!(session);
            }
            let mut app = library(row);
            let primary = app.transcript_image_pairing("").unwrap();
            let (pairing, scope) = app.artifact_preview_source("doc").unwrap();
            assert!(pairing != primary);
            assert!(pairing == app.transcript_image_pairing("@b/author").unwrap());
            assert!(scope.is_some());
            assert!(app.fetch_artifact_preview("doc", &primary, "/same").is_none());
            let request = app.fetch_artifact_preview("doc", &pairing, "/same").unwrap();
            assert!(app.transcript_images.is_empty());
            assert!(matches!(app.take_artifact_preview("doc", &request), TranscriptImageReply::Pending));
            let peer = &mut app.peers.list[0].engine;
            let tag = peer.transcript_images.keys().next().unwrap().clone();
            peer.transcript_image_bytes(&tag, vec![42]);
            assert!(matches!(app.take_artifact_preview("doc", &request),
                TranscriptImageReply::Received(Ok(bytes)) if bytes == [42]));
            assert!(matches!(app.take_artifact_preview("doc", &request), TranscriptImageReply::Abandoned));
        }
    }

    #[test]
    fn artifact_preview_rejects_collisions_reassignment_and_revoked_credentials() {
        let row = json!({"type":"file","artifact_id":"doc","url":"/same"});
        let mut app = library(row.clone());
        let (peer, _) = app.artifact_preview_source("doc").unwrap();
        let request = app.fetch_artifact_preview("doc", &peer, "/same").unwrap();
        app.updates.artifacts_mut().push(row.clone());
        app.rebuild_merged();
        assert!(app.artifact_preview_source("doc").is_none());
        app.peers.list[0].engine.updates.artifacts_mut().clear();
        app.rebuild_merged();
        assert!(app.fetch_artifact_preview("doc", &peer, "/same").is_none());
        assert!(matches!(app.take_artifact_preview("doc", &request), TranscriptImageReply::Abandoned));
        assert!(app.peers.list[0].engine.transcript_images.is_empty());

        let (primary, _) = app.artifact_preview_source("doc").unwrap();
        let request = app.fetch_artifact_preview("doc", &primary, "/same").unwrap();
        app.updates.artifacts_mut()[0]["session"] = json!("@b/author");
        app.rebuild_merged();
        assert!(app.artifact_preview_source("doc").is_none());
        app.updates.artifacts_mut()[0] = row;
        app.rebuild_merged();
        app.forget_credential();
        assert!(app.artifact_preview_source("doc").is_none());
        assert!(matches!(app.take_artifact_preview("doc", &request), TranscriptImageReply::Abandoned));
    }
}
