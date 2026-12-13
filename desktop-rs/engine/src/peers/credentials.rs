//! A saved address can move between the primary and the peers while the
//! keyring is busy. Only its latest operation may supply the next peer.

use clarp_core::settings::normalized_base_url;

use crate::{Change, Engine, Message};

pub(super) enum Credential {
    PeerLookup(u64),
    PrimaryLookup(u64),
    Saving { token: String, pending: Vec<u64> },
    /// Empty after a miss or Forget. Only an explicit lookup or a new
    /// pairing can make that address available again.
    Known(String),
}

impl Credential {
    pub(super) fn token(&self) -> Option<&str> {
        match self {
            Self::Known(token) if !token.is_empty() => Some(token),
            _ => None,
        }
    }
}

impl Engine {
    /// Resolve each saved address once, even with All Hosts off. Switching
    /// primary or toggling the preference does not invalidate other reads.
    pub(crate) fn look_up_pairings(&mut self) {
        if self.peer {
            return;
        }
        for host in clarp_core::hosts::list(&self.settings) {
            if host.url == self.base_url || self.peers.credentials.contains_key(&host.url) {
                continue;
            }
            self.peers.next_lookup += 1;
            let generation = self.peers.next_lookup;
            self.peers.credentials.insert(host.url.clone(), Credential::PeerLookup(generation));
            if !self.keyring {
                // With the keyring off, checks supply the saved Hosts' token.
                let token = std::env::var("CLARP_PEER_TOKEN").unwrap_or_default();
                self.peer_credential(&host.url, token, generation);
                continue;
            }
            let backend = clarp_net::credentials::Backend::from_settings(&self.settings);
            let base = host.url.clone();
            self.queue_credential_for(&host.url, async move {
                let token = backend.lookup(&base).await;
                Message::PeerCredential { base, token, generation }
            });
        }
    }

    pub(crate) fn peer_credential(&mut self, base: &str, token: String, generation: u64) {
        let base = normalized_base_url(base);
        if matches!(self.peers.credentials.get(&base), Some(Credential::PeerLookup(id)) if *id == generation) {
            self.set_peer_credential(&base, &token);
        }
    }

    pub(crate) fn begin_primary_lookup(&mut self, base: &str, generation: u64) {
        if !self.peer {
            self.peers.credentials.insert(base.to_owned(), Credential::PrimaryLookup(generation));
        }
    }

    pub(crate) fn primary_lookup_pending(&self) -> bool {
        matches!(self.peers.credentials.get(&self.base_url), Some(Credential::PrimaryLookup(id)) if *id == self.api.media_generation())
    }

    pub(crate) fn finish_primary_lookup(&mut self, base: &str, generation: u64, token: &str) {
        if matches!(self.peers.credentials.get(base), Some(Credential::PrimaryLookup(id)) if *id == generation) {
            // Never cache a fallback admin token as a peer credential.
            self.set_peer_credential(base, token);
        }
    }

    pub(crate) fn begin_peer_store(&mut self, base: &str, generation: u64, token: &str) {
        if self.peer {
            // The primary adopts a verified repair when it swaps the engines.
            return;
        }
        match self.peers.credentials.get_mut(base) {
            // A redundant save cannot revoke a confirmed pairing on failure.
            Some(Credential::Known(saved)) if saved.as_str() == token => return,
            // The exchange and server-info (also after a reconnect) can
            // save the same device key. Any one success confirms that key.
            Some(Credential::Saving { token: saving, pending }) if saving.as_str() == token => {
                pending.push(generation);
                return;
            }
            _ => {}
        }
        self.peers.credentials.insert(base.to_owned(), Credential::Saving {
            token: token.to_owned(), pending: vec![generation],
        });
    }

    pub(crate) fn finish_peer_store(&mut self, base: &str, generation: u64, saved: bool) {
        let Some(Credential::Saving { token, pending }) = self.peers.credentials.get_mut(base) else { return };
        let Some(index) = pending.iter().position(|&id| id == generation) else { return };
        pending.swap_remove(index);
        if saved || pending.is_empty() {
            let token = if saved { std::mem::take(token) } else { String::new() };
            self.set_peer_credential(base, &token);
        }
    }

    pub(crate) fn set_peer_credential(&mut self, base: &str, token: &str) {
        let token = token.trim();
        self.peers.credentials.insert(base.to_owned(), Credential::Known(token.to_owned()));
        if !self.peers.enabled || base == self.base_url {
            return;
        }
        let mut replaced = None;
        if let Some(index) = self.peers.list.iter().position(|p| p.url == base && p.engine.token != token) {
            let mut old = self.peers.list.remove(index);
            old.engine.api.retire_media();
            old.engine.retire_cache_work();
            old.engine.shutdown();
            replaced = Some(old.engine);
            // A new engine can reuse the server id and list counter. Retire
            // the old rows and rebuild the other Hosts' indices immediately.
            self.peers.updates_stamp = None;
            self.rebuild_merged();
            self.changes.extend([Change::Roster, Change::RosterFreshness, Change::Updates, Change::Publications, Change::Media]);
        }
        if !token.is_empty() {
            self.start_peer_replacing(base, token, replaced.as_deref_mut());
        }
        self.apply_badges();
    }
}
