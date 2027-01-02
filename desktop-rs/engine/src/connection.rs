//! Connecting to a Host (the Qt controller's `connectToServer`, `pairDevice`
//! and `forgetCredential`). Device tokens live in the desktop keyring; with
//! `Config::keyring` off (checks, tests) it is never touched.

use clarp_core::chat_key::Session;
use clarp_core::json::Object;
use clarp_core::settings::normalized_base_url;
use serde_json::{Value, json};
use url::Url;

use crate::{Change, Engine, Message};
use clarp_core::tr;

// i18n-screen: pairing

#[cfg(test)]
pub(crate) mod forget_order;

#[derive(PartialEq, Eq)]
pub(super) enum Removal {
    Pending(u64),
    Failed(u64),
    Done,
}

impl Engine {
    /// Only the identified primary connection may execute device commands.
    pub fn control_v2(&self) -> bool { self.control_v2 }

    /// Whether the computer says of each command who it is from, so that the
    /// user's own can be told from an agent's. On a computer that an
    /// organization runs nobody is the user alone.
    pub fn says_who_commands(&self) -> bool {
        self.control_by_agent && !self.is_managed_host()
    }

    pub fn voice_generation(&self) -> Option<u64> {
        (!self.peer && self.server_info_loaded && self.connected).then(|| self.api.media_generation())
    }

    /// What a call belongs to. It has a connection of its own, so the event
    /// stream may drop and return under it; another Host or sign-in ends it.
    pub fn call_generation(&self) -> u64 {
        self.api.media_generation()
    }

    pub fn control_revision(&self) -> Option<(u64, u64)> {
        (!self.peer && self.server_info_loaded && self.control_offered && self.connected && !self.notification_features_stale())
            .then(|| (self.api.media_generation(), self.control_revision))
    }

    pub fn host_connected(&self, url: &str) -> bool {
        if self.base_url == url { self.connected() } else {
            self.peers.list.iter().any(|p| p.url == url && p.engine.connected())
        }
    }

    pub fn saved_hosts_changed(&mut self) {
        self.restart_peers();
        self.changes.push(Change::Hosts);
    }

    /// A fresh desktop may probe the default address before the user has
    /// installed anything. Pairing refusals and saved connections still
    /// report their own errors.
    pub fn waiting_for_first_setup(&self) -> bool {
        self.error_source == "server-info"
            && self.error_is_transport
            && self.connection_state == "offline"
            && clarp_core::settings::is_loopback_url(&self.base_url)
            && !self.has_stored_credential()
            && self.roster().agents().is_empty()
            && self.saved_hosts().is_empty()
    }

    pub fn has_stored_credential(&self) -> bool {
        // A failed removal offers Forget again on that same connection.
        self.has_stored_credential
            || self.credential_removals.get(&self.base_url) == Some(&Removal::Failed(self.api.media_generation()))
    }

    pub(super) fn removal_pending(&self, base: &str) -> bool {
        matches!(self.credential_removals.get(base), Some(Removal::Pending(_)))
    }

    /// The Hosts this desktop has connected to, most recent first.
    pub fn saved_hosts(&self) -> Vec<clarp_core::hosts::SavedHost> {
        clarp_core::hosts::list(&self.settings)
    }

    /// Leaves a Host out of the saved list. Its device token stays in the
    /// keyring, and the Host in use stays connected; one read beside it is
    /// not read any more.
    pub fn forget_saved_host(&mut self, url: &str) {
        self.settings.remove(&format!("managedEdge/{}", normalized_base_url(url)));
        self.settings.remove(&format!("control/label/{}", normalized_base_url(url)));
        clarp_core::hosts::forget(&mut self.settings, url);
        self.drop_saved_peer(&normalized_base_url(url));
        self.changes.push(Change::Hosts);
    }

    /// Stop using the old bearer even while a keyring operation is pending.
    /// The API generation also invalidates already queued identity replies.
    fn retire_endpoint(&mut self) {
        // A credential lookup may leave this engine without an endpoint
        // for a while. Retire canvas callbacks before clearing the identity.
        self.suspend_native();
        self.cancel_pending_focus();
        self.api.retire_media();
        self.settle_unanswered();
        self.release_pending_reads();
        self.set_avatar_scope(None, false);
        self.reset_transcript_images();
        self.token.clear();
        self.sse.stop();
        self.server_info_loaded = false;
        self.reset_module_catalogue();
        self.reset_pulse_lab();
        self.reset_provider();
        self.reset_host_update();
        self.reset_form_events();
        self.retire_cache_work();
        self.reset_outage();
        self.changes.push(Change::Endpoint);
    }

    /// Points the engine at another Host: its roster, rooms and chats go.
    pub fn set_base_url(&mut self, url: &str) {
        let normalized = normalized_base_url(url);
        if self.base_url == normalized {
            return;
        }
        self.retire_endpoint();
        self.set_has_stored_credential(false);
        self.reset_transient_state();
        self.forget_host_chat_state();
        self.send_owners.clear();
        self.clear_host_artifacts();
        self.reset_render_specs();
        self.reset_narrator();
        self.reset_live();
        self.base_url = normalized.clone();
        self.cache_key = normalized.clone();
        self.notifications = Default::default();
        self.server_name.clear();
        self.server_version.clear();
        self.server_contract = None;
        let empty = serde_json::Map::from_iter([("agents".to_owned(), Value::Array(Vec::new()))]);
        self.mutate_roster(|r| r.apply_snapshot(&empty));
        self.reset_archive_state();
        self.rooms.clear();
        self.conversations.clear();
        self.conversation_lru.clear();
        self.chat_view = crate::chat_view::ChatView::default();
        if !self.selected.is_empty() {
            self.selected = Session::default();
            self.changes.push(Change::Selection);
        }
        self.settings.set("connection/baseUrl", normalized);
        self.changes.extend([Change::Roster, Change::Archive, Change::Rooms, Change::ServerInfo]);
        // Another primary: the Host it was may be read as a peer now, and
        // the one it is no longer.
        self.restart_peers();
    }

    /// Connects with `token`, or without one the stored device token (then
    /// the local admin token for a loopback Host).
    pub fn connect_to_server(&mut self, url: &str, token: &str) {
        if clarp_core::endpoint::is_pairing_link_scheme(url) {
            self.pair_device(url, "");
            return;
        }
        // Don't switch away from a newer connection or clear its token.
        // A blank Connect during Forget must not replay on removal failure.
        if token.trim().is_empty() && self.removal_pending(&normalized_base_url(url)) {
            return;
        }
        self.set_base_url(url);
        self.avatars.abandon_requests();
        self.token = token.trim().to_owned();
        if !self.token.is_empty() {
            self.reconnect();
            return;
        }
        self.look_up_credential();
    }

    /// Adds and connects to a Managed Host provisioned by an Organization,
    /// persisting its `host_mode = "managed"` metadata and session token.
    pub fn connect_managed_host(&mut self, url: &str, token: &str, name: &str, org_name: &str) {
        let normalized = normalized_base_url(url);
        if normalized.is_empty() || (token.trim().is_empty() && self.removal_pending(&normalized)) {
            return;
        }
        clarp_core::hosts::remember_with_mode(&mut self.settings, &normalized, name, "managed", org_name);
        self.changes.push(Change::Hosts);
        self.set_base_url(&normalized);
        self.avatars.abandon_requests();
        self.token = token.trim().to_owned();
        if !self.token.is_empty() {
            self.reconnect();
            self.store_credential(self.token.clone());
        } else {
            self.look_up_credential();
        }
    }

    pub(crate) fn retire_for_lookup(&mut self) {
        // A lookup may simply reinstall the same sign-in. Do not
        // resurrect its timers unless both credential and Host match.
        let owed = self.suspend_cache_timers();
        self.retire_endpoint();
        self.remember_cache_timers(owed);
        self.reset_artifact_summary();
        self.avatars.abandon_requests();
    }

    pub(crate) fn look_up_credential(&mut self) {
        if self.removal_pending(&self.base_url) {
            return;
        }
        if self.api.resolve("/server-info").is_some() {
            self.retire_for_lookup();
        } else if self.primary_lookup_pending() {
            // A second blank Connect can supersede the first before either
            // installs an endpoint. Its reply needs a distinct generation.
            self.cancel_pending_focus();
            self.api.retire_media();
        }
        let generation = self.api.media_generation();
        let base = self.base_url.clone();
        if !self.keyring {
            self.credential_looked_up(&base, String::new());
            return;
        }
        self.suspend_primary_probe();
        let backend = clarp_net::credentials::Backend::from_settings(&self.settings);
        self.begin_primary_lookup(&base, generation, backend.clone());
        self.queue_credential(async move {
            let token = backend.lookup(&base).await;
            Message::Credential { base, token, generation }
        });
    }

    /// Exchanges a one-time code for a device token, then connects with it.
    /// Also accepts a `clarp://pair?...` or `pod://pair?...` pairing link in
    /// either field.
    pub fn pair_device(&mut self, url: &str, code: &str) {
        let (url, code) = if let Some(link) = clarp_core::endpoint::parse_pairing_link(url) {
            (link.url, link.code)
        } else if let Some(link) = clarp_core::endpoint::parse_pairing_link(code) {
            (link.url, link.code)
        } else if clarp_core::endpoint::is_pairing_link_scheme(url) || code.contains("://") {
            // i18n: Pairing, a work invitation or an incomplete pairing link is in the wrong field
            self.set_error(&tr!("Check the pairing link. For a work invite, choose Use an invite."));
            return;
        } else {
            (url.to_owned(), code.trim().to_owned())
        };
        if code.is_empty() {
            // i18n: pairing dialog, error: the code field is empty
            self.set_error(&tr!("Enter the one-time pairing code"));
            return;
        }
        // A bad entry should leave the user's current chats and address intact.
        let Some(endpoint) = Url::parse(url.trim().trim_end_matches('/')).ok().filter(|u| {
            matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                && u.username().is_empty() && u.password().is_none()
        }) else {
            // i18n: Pairing dialog, a code requires the computer's address
            self.set_error(&tr!("Enter your computer’s address above or paste the full pairing link."));
            return;
        };
        if self.base_url == normalized_base_url(&url) {
            self.retire_endpoint();
        } else {
            self.set_base_url(&url);
        }
        self.reset_transient_state();
        self.reset_artifact_summary();
        self.avatars.abandon_requests();
        self.api.set_endpoint(endpoint, "");
        self.set_connecting(true);
        self.set_connection_state("pairing");
        self.set_error("");
        self.api.post_json(&format!("pairing:{}", self.api.media_generation()), "/pairing/exchange", json!({"code": code, "device_name": "Pod desktop"}), None);
    }

    pub(crate) fn handle_pairing(&mut self, object: &Object) {
        let token = match clarp_net::pairing::device_token(object) {
            Ok(token) => token,
            Err(message) => {
                self.set_connecting(false);
                self.set_connection_state("offline");
                self.set_error(&message);
                return;
            }
        };
        self.token = token.clone();
        self.reconnect();
        self.store_credential(token);
    }

    /// A device token that worked is worth keeping; plain tokens from the
    /// environment or config are not written, nor are read-only backends.
    pub(crate) fn keep_working_token(&mut self) {
        if self.keyring && self.token.starts_with("cld_") {
            let backend = clarp_net::credentials::Backend::from_settings(&self.settings);
            if backend.supports_store() {
                self.store_for_backend(self.token.clone(), backend);
            }
        }
    }

    fn queue_credential(&mut self, job: impl Future<Output = Message> + Send + 'static) {
        self.queue_credential_for(&self.base_url, job);
    }

    /// Capture the predecessor on the UI thread, before the runtime can
    /// reorder workers. Await the entire backend call, including any blocking
    /// work, even when its reply is stale. Other addresses run independently.
    pub(crate) fn queue_credential_for(&self, base: &str, job: impl Future<Output = Message> + Send + 'static) {
        let base = normalized_base_url(base);
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let mut tails = self.runtime.credential_tasks.lock().expect("credential tasks");
        tails.retain(|_, task| !task.is_finished());
        let previous = tails.remove(&base);
        let task = self.runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            if sender.send(job.await).is_ok() {
                wake();
            }
        });
        tails.insert(base, task);
    }

    // Pairing and managed connects install the new endpoint first so the
    // result belongs to the generation that will use this token.
    fn store_credential(&mut self, token: String) {
        if !self.keyring {
            // An explicit pairing supersedes the environment peer key even
            // when we cannot persist its replacement.
            if !self.peer {
                self.set_peer_credential(&self.base_url.clone(), "");
            }
            eprintln!("Engine: keyring off; not storing the device token");
            return;
        }
        self.store_for_backend(token, clarp_net::credentials::Backend::from_settings(&self.settings));
    }

    pub(crate) fn credential_stored(&mut self, base: &str, generation: u64, result: Result<(), String>) {
        // A switch changes the connection showing the result, but the save
        // still belongs to the address that may now be read as a peer.
        let Some(generation) = self.finish_peer_store(base, generation, result.is_ok()) else { return };
        if base != self.base_url || generation != self.api.media_generation() {
            return;
        }
        match result {
            Err(message) => {
                // A configured storage command can echo its input on stderr.
                eprintln!("Engine: storing the device token failed");
                if !message.is_empty() {
                    self.set_error(&message);
                    self.error_source = "credential-store".into();
                }
            }
            Ok(()) if !self.token.is_empty() => {
                self.set_has_stored_credential(true);
                if self.error_source == "credential-store" {
                    self.set_error("");
                }
            }
            Ok(()) => {}
        }
    }

    /// Removes this Host's device token and disconnects.
    pub fn forget_credential(&mut self) {
        let server_id = self.server_id.clone();
        self.retire_endpoint();
        self.clear_host_artifacts();
        self.api.clear_conditional_etags();
        self.abandon_snapshot();
        self.snapshot_last = None;
        self.snapshot_applied = false;
        self.set_connecting(false);
        self.set_connection_state("offline");
        self.set_error("");
        self.set_has_stored_credential(false);
        self.forget_cached_host(server_id);
        // The primary may have been a peer earlier in this window.
        let base = self.base_url.clone();
        self.set_peer_credential(&base, "");
        if !self.keyring {
            return;
        }
        let generation = self.api.media_generation();
        self.credential_removals.insert(base.clone(), Removal::Pending(generation));
        let backend = clarp_net::credentials::Backend::from_settings(&self.settings);
        self.queue_credential(async move {
            let result = backend.remove(&base).await;
            Message::CredentialRemoved { base, generation, result }
        });
    }

    pub(crate) fn credential_removed(&mut self, base: &str, generation: u64, result: Result<(), String>) {
        let Some(removal) = self.credential_removals.get_mut(base) else { return };
        if *removal != Removal::Pending(generation) {
            return;
        }
        *removal = Removal::Done;
        if base == self.base_url
            && generation == self.api.media_generation()
            && let Err(message) = result
        {
            eprintln!("Engine: forgetting the device token failed: {message}");
            *removal = Removal::Failed(generation);
            self.changes.push(Change::Connection);
            self.set_error(&message);
        }
    }

    fn forget_cached_host(&mut self, server_id: String) {
        // The Host's chats and agent list cached on this computer go with
        // its sign-in, including any peer-engine cache kept under its
        // server id (`clarp-server:<id>`, issue #955).
        let mut server_ids = self.known_server_ids();
        if !server_id.is_empty() && !server_ids.contains(&server_id) {
            server_ids.push(server_id);
        }
        let mut keys = vec![self.base_url.clone()];
        if !self.cache_key.is_empty() && self.cache_key != self.base_url {
            keys.push(self.cache_key.clone());
        }
        keys.extend(server_ids.iter().map(|id| id.trim()).filter(|id| !id.is_empty()).map(|id| format!("clarp-server:{id}")));
        if let Some(cache) = &self.transcript_cache {
            for key in &keys {
                cache.forget_host(key);
            }
        }
        self.forget_cached_rows(keys);
        self.forget_notification_reads(&server_ids);
        self.settings.remove(&format!("managedEdge/{}", self.base_url));
    }

    pub(super) fn known_server_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if !self.server_id.is_empty() {
            ids.push(self.server_id.clone());
        }
        for saved in clarp_core::hosts::list(&self.settings) {
            if saved.url == self.base_url && !saved.server_id.is_empty() && !ids.contains(&saved.server_id) {
                ids.push(saved.server_id);
            }
        }
        ids
    }

    pub(crate) fn set_has_stored_credential(&mut self, stored: bool) {
        if self.has_stored_credential != stored {
            self.has_stored_credential = stored;
            self.changes.push(Change::Connection);
        }
    }
}
