//! Bare artifact ids are usable only when the listed row and all held
//! publications agree on one Host. Attention aliases never identify a form.

use std::borrow::Cow;

use clarp_core::all_hosts;
use serde_json::Value;

use crate::Engine;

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
            if let Some(row) = engine.local_publication_artifact(id) {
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
    pub(crate) fn artifact_peer_ref(&self, id: &str) -> Option<Option<(&Self, &str)>> {
        if self.peers.list.is_empty() {
            return (!self.artifact_identity_ready()).then_some(None);
        }
        match self.artifact_selection(id) {
            Ok(Some(Selection { peer: Some(i), .. })) => {
                Some(Some((&self.peers.list[i].engine, "")))
            }
            Err(_) => Some(None),
            _ => None,
        }
    }

    pub(crate) fn artifact_peer_mut(&mut self, id: &str) -> Option<Option<(&mut Self, &str)>> {
        if self.peers.list.is_empty() {
            return (!self.artifact_identity_ready()).then_some(None);
        }
        match self.artifact_selection(id) {
            Ok(Some(Selection { peer: Some(i), .. })) => {
                Some(Some((&mut self.peers.list[i].engine, "")))
            }
            Err(_) => Some(None),
            _ => None,
        }
    }

    /// Updates rows already have qualified sessions. Only a publication
    /// from a peer needs a copy for qualification.
    pub fn artifact_row(&self, id: &str) -> Option<Cow<'_, Value>> {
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
