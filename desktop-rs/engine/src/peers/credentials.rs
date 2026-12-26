//! A saved address can move between the primary and the peers while the
//! keyring is busy. Only its latest operation may supply the next peer.

use clarp_core::settings::normalized_base_url;
use clarp_net::credentials::Backend;

use crate::{Change, Engine, Message};

pub(super) enum Credential {
    PeerLookup(u64, Backend),
    PrimaryLookup(u64, Backend),
    Saving { token: String, backend: Backend, request: u64, next: Option<(u64, Backend)> },
    /// Empty after a miss or Forget. Only a successful lookup or save
    /// confirms storage on a particular backend.
    Known(String, Option<Backend>),
}

impl Credential {
    pub(super) fn token(&self) -> Option<&str> {
        match self {
            Self::Known(token, _) if !token.is_empty() => Some(token),
            _ => None,
        }
    }
}

impl Engine {
    /// Resolve each saved address once, even with All Hosts off. Switching
    /// primary or toggling the preference does not invalidate other reads.
    pub(crate) fn look_up_pairings(&mut self) {
        self.look_up_pairings_with(|| std::env::var("CLARP_PEER_TOKEN").unwrap_or_default());
    }

    pub(super) fn look_up_pairings_with(&mut self, environment_token: impl Fn() -> String) {
        if self.peer {
            return;
        }
        for host in clarp_core::hosts::list(&self.settings) {
            if host.url == self.base_url || self.peers.credentials.contains_key(&host.url) {
                continue;
            }
            if !self.keyring {
                // With the keyring off, checks supply the saved Hosts' token.
                self.set_peer_credential(&host.url, &environment_token());
                continue;
            }
            self.peers.next_lookup += 1;
            let generation = self.peers.next_lookup;
            let backend = Backend::from_settings(&self.settings);
            self.peers.credentials.insert(host.url.clone(), Credential::PeerLookup(generation, backend.clone()));
            let base = host.url.clone();
            self.queue_credential_for(&host.url, async move {
                let token = backend.lookup(&base).await;
                Message::PeerCredential { base, token, generation }
            });
        }
    }

    pub(crate) fn peer_credential(&mut self, base: &str, token: String, generation: u64) {
        let base = normalized_base_url(base);
        if let Some(Credential::PeerLookup(id, backend)) = self.peers.credentials.get(&base)
            && *id == generation
        {
            self.apply_peer_credential(&base, &token, Some(backend.clone()));
        }
    }

    pub(crate) fn begin_primary_lookup(&mut self, base: &str, generation: u64, backend: Backend) {
        if !self.peer {
            self.peers.credentials.insert(base.to_owned(), Credential::PrimaryLookup(generation, backend));
        }
    }

    pub(crate) fn primary_lookup_pending(&self) -> bool {
        matches!(self.peers.credentials.get(&self.base_url), Some(Credential::PrimaryLookup(id, _)) if *id == self.api.media_generation())
    }

    pub(crate) fn finish_primary_lookup(&mut self, base: &str, generation: u64, token: &str) {
        if let Some(Credential::PrimaryLookup(id, backend)) = self.peers.credentials.get(base)
            && *id == generation
        {
            // Never cache a fallback admin token as a peer credential.
            self.apply_peer_credential(base, token, Some(backend.clone()));
        }
    }

    /// Exchange and server-info can request the same write, even across
    /// reconnects. Only the first request should enter the backend queue.
    pub(crate) fn store_for_backend(&mut self, token: String, backend: Backend) {
        let base = &self.base_url;
        let generation = self.api.media_generation();
        match self.peers.credentials.get_mut(base) {
            Some(Credential::Known(saved, Some(store))) if *saved == token && *store == backend => {
                self.set_has_stored_credential(true);
                return;
            }
            Some(Credential::Saving { token: saving, next, .. }) if *saving == token => {
                *next = Some((generation, backend));
                return;
            }
            _ => {}
        }
        self.peers.credentials.insert(base.clone(), Credential::Saving {
            token: token.clone(), backend: backend.clone(), request: generation, next: None,
        });
        self.queue_store_for(base, generation, token, backend);
    }

    fn queue_store_for(&self, base: &str, generation: u64, token: String, backend: Backend) {
        let url = base.to_owned();
        self.queue_credential_for(base, async move {
            let result = backend.store(&url, &token).await;
            Message::CredentialStored { base: url, generation, result }
        });
    }

    pub(crate) fn finish_peer_store(&mut self, base: &str, generation: u64, saved: bool) -> Option<u64> {
        let Credential::Saving { token, backend, request, next } = self.peers.credentials.get_mut(base)? else { return None };
        if *request != generation {
            return None;
        }
        // A later request can share success only on the same backend.
        if let Some((latest, store)) = next.take() {
            *request = latest;
            if !saved || *backend != store {
                *backend = store.clone();
                let token = token.clone();
                self.queue_store_for(base, latest, token, store);
                return None;
            }
        }
        let latest = *request;
        let token = if saved { std::mem::take(token) } else { String::new() };
        let backend = saved.then(|| backend.clone());
        self.apply_peer_credential(base, &token, backend);
        Some(latest)
    }

    pub(crate) fn set_peer_credential(&mut self, base: &str, token: &str) {
        self.apply_peer_credential(base, token, None);
    }

    fn apply_peer_credential(&mut self, base: &str, token: &str, backend: Option<Backend>) {
        let token = token.trim();
        self.peers.credentials.insert(base.to_owned(), Credential::Known(token.to_owned(), backend));
        if !self.peers.enabled || base == self.base_url {
            return;
        }
        if let Some(index) = self.peers.list.iter().position(|p| p.url == base && p.engine.token != token) {
            self.remove_peer(index);
        }
        if !token.is_empty() {
            self.start_peer(base, token);
        }
        self.apply_badges();
    }

    fn remove_peer(&mut self, index: usize) {
        let mut old = self.peers.list.remove(index);
        old.engine.api.retire_media();
        old.engine.retire_cache_work();
        old.engine.shutdown();
        // A new engine can reuse the server id and list counter. Retire
        // the old rows and rebuild the other Hosts' indices immediately.
        self.peers.updates_stamp = None;
        self.rebuild_merged();
        self.changes.extend([Change::Roster, Change::RosterFreshness, Change::Updates, Change::Publications, Change::Media]);
    }

    /// The saved Host at `base` was removed: its stream and requests end,
    /// and its chats leave the list. The other Hosts are not touched.
    pub(crate) fn drop_saved_peer(&mut self, base: &str) {
        let Some(index) = self.peers.list.iter().position(|p| p.url == base) else { return };
        let server_id = self.peers.list[index].server_id.clone();
        self.remove_peer(index);
        if server_id.is_empty() {
            return;
        }
        if self.peers.queue_peer == server_id {
            self.peers.queue_peer.clear();
            self.peers.queue_session.clear();
        }
        if clarp_core::all_hosts::split(&self.selected).is_some_and(|(id, _)| id == server_id) {
            self.leave_peer_chat();
        }
    }
}

impl Engine {
    /// Serialize a paired device's write with the address's pending lookups,
    /// stores and removals. The UI awaits the result before saving the row.
    pub fn save_control_token(&self, base: &str, token: &str) -> tokio::sync::oneshot::Receiver<bool> {
        let (done, result) = tokio::sync::oneshot::channel();
        if !self.keyring {
            let _ = done.send(true);
        } else {
            let backend = Backend::from_settings(&self.settings);
            let (url, token) = (base.to_owned(), token.to_owned());
            self.queue_credential_for(base, async move {
                let _ = done.send(backend.store(&url, &token).await.is_ok());
                Message::ControlStored
            });
        }
        result
    }

    pub fn install_control_token(&mut self, base: &str, token: &str) {
        let backend = self.keyring.then(|| Backend::from_settings(&self.settings));
        self.apply_peer_credential(base, token, backend);
    }

    pub fn switch_saved(&mut self, base: &str) {
        if !self.keyring && !self.token.is_empty() && base != self.base_url {
            self.set_peer_credential(&self.base_url.clone(), &self.token.clone());
        }
        let token = self.peers.credentials.get(base).and_then(Credential::token).unwrap_or_default().to_owned();
        self.connect_to_server(base, &token);
    }
}
