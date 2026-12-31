//! What the desktop's voice needs from the engine (the Qt controller's side
//! of `AudioController`): where the Host is, the clips it announces or has
//! waiting for the open chat, and delivering a dictation as a message.

use clarp_core::chat_key::Session;
use clarp_core::{all_hosts, json::Object, protocol::display_name};
use serde_json::Value;
use url::Url;

use crate::shared_rows::only_here;
use crate::{Change, Engine};

#[cfg(test)]
mod tests;

/// An opaque stamp for reuse of a media client. Re-pairing or rebuilding
/// a peer engine retires it even if the URL and credentials are unchanged.
#[derive(Clone)]
pub struct MediaPairing {
    owner: std::sync::Weak<dyn Send + Sync>,
    generation: u64,
    identity: u64,
}

impl MediaPairing {
    /// For the files of an artifact that an organization keeps.
    pub(crate) fn of_shared(files: &clarp_net::SharedFiles) -> Self {
        Self { owner: files.owner(), generation: files.generation(), identity: 0 }
    }

    /// Reinstalling an endpoint advances its generation even on the same
    /// client. A recording also checks the verified scope before delivery.
    pub fn same_client(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner) && self.identity == other.identity
    }
}

impl PartialEq for MediaPairing {
    fn eq(&self, other: &Self) -> bool {
        self.same_client(other) && self.generation == other.generation
    }
}
impl Eq for MediaPairing {}

impl std::hash::Hash for MediaPairing {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Match Weak::ptr_eq, ignoring trait object metadata. The weak
        // reference keeps the address unique without retaining credentials.
        std::ptr::hash(self.owner.as_ptr().cast::<()>(), state);
        state.write_u64(self.generation);
        state.write_u64(self.identity);
    }
}

/// A missing row cannot stand in for a legacy agent with no ID.
#[derive(Debug, PartialEq, Eq)]
pub enum DictationAgent {
    Pending,
    Id(String),
    LegacyName(String),
}

/// A queued send stays on its issuing engine. Keep the local identity so
/// that the peer can recheck it after the primary removes the qualification.
#[derive(PartialEq, Eq)]
pub(crate) struct DictationRecipient {
    scope: String,
    identity: u64,
    agent: DictationAgent,
}

pub(crate) struct Dictation<'a> {
    pub trace: &'a str,
    pub transcription: &'a str,
    pub hands_free: bool,
    pub recipient: DictationRecipient,
}

impl Engine {
    pub fn media_pairing_for(&self, session: &str) -> Option<MediaPairing> {
        if only_here(session) {
            return self.shared_pairing(session);
        }
        let engine = match self.peer_ref(session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return None,
            None => self,
        };
        if engine.token.is_empty() { return None; }
        Some(MediaPairing {
            owner: engine.api.media_owner(),
            generation: engine.api.media_generation(),
            identity: engine.media_identity,
        })
    }

    /// The Host and token audio uses; None while there is none.
    pub fn endpoint(&self) -> Option<(Url, String)> {
        let url = Url::parse(&self.base_url).ok().filter(|u| u.host_str().is_some_and(|h| !h.is_empty()))?;
        (!self.token.is_empty()).then(|| (url, self.token.clone()))
    }

    /// The Host and token for `session`'s media: a peer chat's own Host.
    pub fn endpoint_for(&self, session: &str) -> Option<(Url, String)> {
        on_peer!(self.peer_ref(session), |engine, _local| engine.endpoint());
        self.endpoint()
    }

    /// The request whose failure the error shows ("" when it came from
    /// elsewhere).
    pub fn error_source(&self) -> &str {
        &self.error_source
    }

    /// Shows an error from the desktop side (audio, a device).
    pub fn report_error(&mut self, message: &str) {
        self.set_error(message);
    }

    /// Like `report_error`, for words that had no chat to go to any more:
    /// they can be copied for as long as the error shows.
    pub fn report_undelivered(&mut self, message: &str, words: &str) {
        self.set_error(message);
        if self.outage.undelivered != words {
            self.outage.undelivered = words.to_owned();
            self.changes.push(Change::Error);
        }
    }

    /// The words the shown error is about, "" for any other.
    pub fn undelivered(&self) -> &str {
        &self.outage.undelivered
    }

    /// Clips announced for `session` while this window was not listening.
    pub(crate) fn request_recoverable_clips(&mut self, session: &str) {
        if self.server_info_loaded
            && !session.is_empty()
            && self.has_data_requirement(clarp_core::features::FeatureDataRequirement::VoicePlayback)
        {
            self.api.get(&format!("recoverable:{session}"), "/clips/recoverable", &[("session", session)]);
        }
    }

    pub(crate) fn voice_json(&mut self, tag: &str, object: &Object) -> bool {
        if !tag.starts_with("recoverable:") {
            return false;
        }
        let clips: Vec<Object> =
            object.get("events").and_then(Value::as_array).into_iter().flatten().filter_map(|e| e.as_object().cloned()).collect();
        if !clips.is_empty() {
            self.changes.push(Change::Clips(clips));
        }
        true
    }

    /// Only the destination Host's current snapshot (or its validated 304)
    /// can confirm a retained chat. A merged or archived row alone cannot.
    pub fn dictation_agent(&self, session: &str) -> Option<DictationAgent> {
        let (owner, local) = match self.peer_ref(session) {
            Some(peer) => peer?,
            None => (self, Session::new(session)),
        };
        if local.trim().is_empty() || local.starts_with('@') || local.starts_with("pair:")
            || owner.token.is_empty() || owner.connection_state() == "unauthorized"
        {
            return None;
        }
        // Reinstall clears roster_loaded but deliberately retains the rows.
        // snapshot_applied also rules out a retired or disk-only snapshot.
        if owner.verified_artifact_scope().is_none() || !owner.roster_loaded || !owner.snapshot_applied {
            return Some(DictationAgent::Pending);
        }
        let host = all_hosts::split(session).map(|(id, _)| id);
        if host.is_some_and(|id| id != owner.server_id()) {
            return None;
        }
        let row = owner.roster.find(&local)?;
        let visible = self.roster().find(session)?;
        if row.agent_id.is_empty() {
            return (visible.agent_id.is_empty() && row.persona == visible.persona)
                .then(|| DictationAgent::LegacyName(display_name(row).to_owned()));
        }
        if row.agent_id.trim().is_empty() {
            return None;
        }
        let agrees = match host {
            Some(id) => all_hosts::split(&visible.agent_id) == Some((id, row.agent_id.as_str())),
            None => visible.agent_id == row.agent_id,
        };
        agrees.then(|| DictationAgent::Id(row.agent_id.clone()))
    }

    pub(crate) fn dictation_recipient(&self, session: &str) -> Option<DictationRecipient> {
        let agent = self.dictation_agent(session)?;
        if agent == DictationAgent::Pending {
            return None;
        }
        let owner = self.artifact_host(session)?;
        let scope = owner.verified_artifact_scope()?.to_owned();
        Some(DictationRecipient { scope, identity: owner.media_identity, agent })
    }

    /// Called under the same engine borrow that checked the recording.
    /// Bind even a legacy dictation that has neither trace nor transcription ID.
    pub fn send_dictation(&mut self, text: &str, trace: &str, transcription: &str, hands_free: bool, target: &Session) {
        if self.verified_artifact_scope().is_none() || self.transcript_image_pairing("").is_none() {
            return;
        }
        let session = Session::new(clarp_core::protocol::voice_delivery_session(target, &self.selected));
        let Some(recipient) = self.dictation_recipient(&session) else { return };
        self.send_with_voice(&session, text, false, Some(Dictation { trace, transcription, hands_free, recipient }));
    }
}

impl Engine {
    /// What presence needs: whether phone alerts may pause while someone
    /// is here (the setting), and whether a Host is connected.
    pub fn presence_inputs(&self) -> (bool, bool) {
        (self.settings.boolean("notifications/pauseMobileWhileDesktopActive", true), self.connected)
    }

    /// Someone is (or is no longer) at this desktop: the Host may pause
    /// phone alerts while the lease holds.
    pub fn report_desktop_presence(&self, instance: &str, sequence: u64, active: bool) {
        if self.token.is_empty() {
            return;
        }
        let body = serde_json::json!({"instance_id": instance, "sequence": sequence, "active": active,
                                      "sent_at_ms": chrono::Utc::now().timestamp_millis()});
        self.api.post_json("desktop-presence", "/desktop-presence", body, Some(std::time::Duration::from_secs(5)));
    }

    /// One client event to the Host's /clog (the desktop's diagnostics, e.g.
    /// the dashcam's `scroll_flash`).
    pub fn report_client_event(&self, event: &str, level: &str, detail: serde_json::Value) {
        if self.token.is_empty() {
            return;
        }
        let body = serde_json::json!({"event": event, "level": level, "detail": detail});
        self.api.post_json("client-event", "/clog", body, Some(std::time::Duration::from_secs(10)));
    }

    /// A client event about one chat, to that chat's own Host (a peer's chat
    /// to the peer, `detail` made with its session there).
    pub fn report_chat_event(&self, session: &str, event: &str, level: &str, detail: impl FnOnce(&str) -> serde_json::Value) {
        if let Some(peer) = self.peer_ref(session) {
            if let Some((engine, local)) = peer {
                engine.report_client_event(event, level, detail(&local));
            }
            return;
        }
        self.report_client_event(event, level, detail(session));
    }

    pub fn report_application_activity(&self, instance: &str, sequence: u64, foreground: bool, input_age_ms: i64) {
        if self.token.is_empty() {
            return;
        }
        let body = serde_json::json!({"instance_id": instance, "sequence": sequence, "foreground": foreground,
                                      "input_age_ms": input_age_ms, "sent_at_ms": chrono::Utc::now().timestamp_millis()});
        self.api.post_json("application-activity", "/application-activity", body, Some(std::time::Duration::from_secs(5)));
    }
}
