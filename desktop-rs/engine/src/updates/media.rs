//! A mounted card outlives its place in the latest Updates page. Only the
//! issuing engine watches it. Dropping the player releases the watch.

use std::sync::{Arc, Weak};

use clarp_core::chat_key::Session;
use clarp_core::{all_hosts, artifact_summary::sha256_hex, update_feeds};
use serde_json::Value;

use crate::shared_rows::only_here;
use crate::{Change, Engine, MediaPairing};

pub struct MediaCard {
    id: String,
    session: String,
    agent: String,
    key: String,
    /// Whose files it plays, where an organization keeps them. Nobody has to
    /// watch over those: a newer version leaves them as they are.
    shared: Option<MediaPairing>,
}

pub(super) struct Watch {
    card: Weak<MediaCard>,
    listed: bool,
    pending: Option<u64>,
}

impl Engine {
    /// Check both the local agent and its visible, qualified roster entry.
    /// A retained peer list alone cannot vouch for a disconnected pairing.
    pub fn media_owner(&self, session: &str) -> Option<&Self> {
        let (owner, local) = match self.peer_ref(session) {
            None => (self, Session::new(session)),
            Some(peer) => {
                let (owner, local) = peer?;
                if !self.reads_peer_session(session)
                    || !owner.roster.transport_available()
                    || owner.server_id() != all_hosts::split(session)?.0
                    || matches!(owner.connection_state(), "offline" | "reconnecting" | "unauthorized")
                {
                    return None;
                }
                (owner, local)
            }
        };
        if local.trim().is_empty() || local.starts_with('@')
            || owner.media_pairing_for("")? != self.media_pairing_for(session)?
        {
            return None;
        }
        owner.verified_artifact_scope()?;
        let agent = owner.roster.find(&local)?.agent_id.as_str();
        let visible = self.roster().find(session)?.agent_id.as_str();
        let matches = if std::ptr::eq(self, owner) {
            visible == agent
        } else {
            all_hosts::split(visible) == Some((owner.server_id(), agent))
        };
        if agent.is_empty() || !matches { return None; }
        Some(owner)
    }

    pub fn media_card_key(&self, row: &Value) -> Option<String> {
        let id = row["artifact_id"].as_str()?;
        if only_here(id) {
            return self.shared_card_key(row);
        }
        let session = row["session"].as_str()?;
        let owner = self.media_owner(session)?;
        if !std::ptr::eq(owner, self.form_owner(id)?) || owner.artifact_gone(id) {
            return None;
        }
        owner.media_card_revision(session, row)
    }

    fn media_card_revision(&self, session: &str, row: &Value) -> Option<String> {
        let local = all_hosts::split(session).map_or(session, |(_, local)| local);
        let agent = &self.roster.find(local)?.agent_id;
        let id = row["artifact_id"].as_str().filter(|id| !id.is_empty())?;
        if !crate::publications::playable_card(row)
            || row["agent_id"].as_str().is_some_and(|a| !a.is_empty() && a != agent)
        {
            return None;
        }
        let identity = serde_json::to_string(&(
            self.verified_artifact_scope()?, session, agent, id, row["updated_at"].as_i64()?,
            &row["created_at"], &row["version"], &row["revision"], &row["type"], &row["url"],
        )).ok()?;
        Some(format!("card:{}", sha256_hex(&identity)))
    }

    pub fn watch_media_card(&mut self, session: &str, id: &str, key: &str) -> Option<Arc<MediaCard>> {
        let mut rows = self.update_artifacts().iter().filter(|r| r["artifact_id"] == id);
        let listed = rows.next().is_some();
        if rows.next().is_some() { return None; }
        let row = self.artifact_row(id)?;
        if row["session"] != session || self.media_card_key(&row)? != key {
            return None;
        }
        drop(row);
        if only_here(id) {
            let shared = Some(self.shared_pairing(id)?);
            return Some(Arc::new(MediaCard { session: session.into(), agent: String::new(), id: id.into(), key: key.into(), shared }));
        }
        let card = Arc::new(MediaCard {
            session: session.into(),
            agent: self.roster().find(session)?.agent_id.clone(),
            id: id.into(),
            key: key.into(),
            shared: None,
        });
        let owner = self.form_owner_mut(id)?;
        if owner.refreshing_media(id) {
            return None;
        }
        owner.updates.media = Some(Watch {
            card: Arc::downgrade(&card),
            listed,
            pending: None,
        });
        Some(card)
    }

    /// A click can arrive while the visible card's revision is being
    /// checked. Let the caller wait without relaxing the watch's guard.
    pub fn media_card_refreshing(&self, session: &str, id: &str) -> bool {
        self.media_owner(session).is_some_and(|owner| owner.refreshing_media(id))
    }

    fn refreshing_media(&self, id: &str) -> bool {
        self.updates.items_pending.contains_key(id)
            || (self.watches_media(id) && self.updates.media.as_ref().is_some_and(|w| w.pending.is_some()))
    }

    pub fn media_card_current(&self, card: &Arc<MediaCard>) -> bool {
        if card.shared.is_some() {
            return self.shared_pairing(&card.id) == card.shared;
        }
        let Some(owner) = self.media_owner(&card.session) else { return false };
        owner.updates.media.as_ref().is_some_and(|w| w.card.ptr_eq(&Arc::downgrade(card)))
            && self.roster().find(&card.session).is_some_and(|a| a.agent_id == card.agent)
            && !owner.artifact_gone(&card.id)
            && self.media_id_available(owner, &card.id)
    }

    /// An already mounted output can continue across eviction, but
    /// starting another download waits for the exact revision to check out.
    pub fn media_card_may_retry(&self, card: &Arc<MediaCard>) -> bool {
        if card.shared.is_some() {
            return self.media_card_current(card);
        }
        self.media_card_current(card) && self.media_owner(&card.session).is_some_and(|owner| {
            owner.updates.media.as_ref().is_some_and(|w| w.pending.is_none())
                && !owner.updates.items_pending.contains_key(&card.id)
                && self.publication_row(&card.session, &card.id)
                    .is_none_or(|row| owner.matches_media(card, row))
        })
    }

    pub(super) fn watches_media(&self, id: &str) -> bool {
        self.updates.media.as_ref().and_then(|w| w.card.upgrade()).is_some_and(|c| c.id == id)
    }

    /// The exact response is checked separately. Patching an old row back
    /// into the full page would cause another overflow and reload.
    pub(super) fn observe_media_page(&mut self) {
        let Some(card) = self.updates.media.as_ref().and_then(|w| w.card.upgrade()) else { return };
        let mut rows = self.updates.artifacts.iter().filter(|row| row["artifact_id"] == card.id);
        if let Some(row) = rows.next() {
            if rows.next().is_some() || !self.matches_media(&card, row) {
                self.updates.media = None;
            } else if let Some(watch) = &mut self.updates.media {
                watch.listed = true;
                watch.pending = None;
            }
        } else if let Some(watch) = &mut self.updates.media && std::mem::take(&mut watch.listed) {
            self.updates.next_item += 1;
            let n = self.updates.next_item;
            watch.pending = Some(n);
            let tag = self.updates.artifact_tag(&format!("media-check:{n}"));
            self.api.get_with_timeout(&tag, &update_feeds::artifact_item_path(&card.id, false), super::UPDATES_TIMEOUT);
        }
    }

    fn matches_media(&self, card: &MediaCard, row: &Value) -> bool {
        let local = all_hosts::split(&card.session).map_or(card.session.as_str(), |(_, local)| local);
        row["session"] == local && row["artifact_id"] == card.id
            && self.media_card_revision(&card.session, row).as_ref() == Some(&card.key)
    }

    fn revoke_media(&mut self) {
        self.updates.media = None;
        self.changes.push(Change::Updates);
    }

    pub(super) fn observe_media_item(&mut self, id: &str, row: Option<&Value>) {
        let Some(card) = self.updates.media.as_ref().and_then(|w| w.card.upgrade()) else { return };
        if card.id != id { return; }
        if !row.is_some_and(|r| self.matches_media(&card, r)) {
            self.revoke_media();
        } else if let Some(watch) = &mut self.updates.media {
            // A fresh item patch puts this row back in the page and
            // supersedes an eviction check, including a late 404.
            watch.listed = true;
            watch.pending = None;
        }
    }

    pub(super) fn finish_media_check(&mut self, tag: &str, row: Option<&Value>, deleted: bool) {
        let Some(watch) = &mut self.updates.media else { return };
        let Ok(request) = tag.parse::<u64>() else { return };
        if watch.pending != Some(request) { return; }
        watch.pending = None;
        let Some(card) = watch.card.upgrade() else { return };
        if deleted {
            self.remove_deleted_artifact(&card.id);
        } else if !row.is_some_and(|r| self.matches_media(&card, r)) {
            self.revoke_media();
        }
    }
}
