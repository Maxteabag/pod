//! What an organization tells its members while they are connected:
//! `GET /v1/events`, and the files artifacts keep under `/v1/media`.

use crate::json::{integer, string};
use crate::sse::SseMessage;

use super::http::encode_segment;
use super::parse::{number, opt_string, revision};
use super::{AgentWork, ArtifactRole, CallNews, OrgApiBuilder, OrgApiRequest, OrgArtifactSummary, OrgDirectChange, OrgMemberChange, OwnChange};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrgEvent {
    Artifact(OrgArtifactChange),
    /// This person may do something else with an artifact than before.
    ArtifactAccess(OrgArtifactAccess),
    /// Its owner removed the artifact of this ID for everybody.
    ArtifactGone(String),
    Room(OrgRoomNotice),
    Member(OrgMemberChange),
    /// Something about a chat of two people, other than a new message: that
    /// is a [`OrgEvent::Room`] like in every other room.
    Direct(OrgDirectChange),
    /// An agent in such a chat is at work, or done. Nobody who connects later
    /// is told.
    AtWork(AgentWork),
    Call(CallNews),
    /// Something about the person themselves, which nobody else is told.
    Own(OwnChange),
}

/// A new artifact, or a newer revision of one. It does not carry the content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgArtifactChange {
    pub artifact_id: String,
    pub org_id: String,
    pub revision: u64,
    pub updated_at: i64,
    pub updated_by: String,
    pub title: String,
    pub content_type: String,
    pub sha256: String,
    pub source_room_id: Option<String>,
    pub created: bool,
    pub updated_by_agent: Option<String>,
    pub restored_from: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgArtifactAccess {
    pub artifact_id: String,
    /// What they may do now. Nothing: it is closed to them, or nobody knows
    /// the word for it.
    pub role: Option<ArtifactRole>,
    pub sharing_revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgRoomNotice {
    pub room_id: String,
    /// `created`, `message`, `stopped` or `resumed`.
    pub notice: String,
    /// The number of the message, where the server says it.
    pub seq: i64,
}

/// Reads one event of the organization `org_id`, which is empty before the
/// server has said who it is. An event that names another one is refused.
pub fn parse_org_event(message: &SseMessage, org_id: &str) -> Option<OrgEvent> {
    let data = &message.data;
    let named = string(data, "org_id");
    if !org_id.is_empty() && !named.is_empty() && named != org_id {
        return None;
    }
    let event = message.event.replace('-', "_");
    if matches!(event.as_str(), "artifact_updated" | "artifact_created") {
        let artifact_id = string(data, "artifact_id");
        return (!artifact_id.is_empty()).then(|| {
            OrgEvent::Artifact(OrgArtifactChange {
                artifact_id,
                org_id: named,
                revision: revision(data),
                updated_at: integer(data, "updated_at"),
                updated_by: string(data, "updated_by"),
                title: string(data, "title"),
                content_type: string(data, "content_type"),
                sha256: string(data, "sha256"),
                source_room_id: opt_string(data, "source_room_id"),
                created: event == "artifact_created",
                updated_by_agent: opt_string(data, "updated_by_agent"),
                restored_from: crate::versions::restored_from(data),
            })
        });
    }
    match event.as_str() {
        "artifact_access_changed" => {
            let role = match string(data, "access").as_str() {
                "edit" => Some(ArtifactRole::Edit),
                "view" => Some(ArtifactRole::View),
                _ => None,
            };
            let access = OrgArtifactAccess { artifact_id: string(data, "artifact_id"), role, sharing_revision: number(data, "sharing_revision") };
            return (!access.artifact_id.is_empty()).then_some(OrgEvent::ArtifactAccess(access));
        }
        "artifact_deleted" => return opt_string(data, "artifact_id").map(OrgEvent::ArtifactGone),
        "member_updated" => return super::members::member_change(data).map(OrgEvent::Member),
        "dm_updated" => return super::dms::direct_change(data).map(OrgEvent::Direct),
        "agent_working" => return super::dms::agent_work(data).map(OrgEvent::AtWork),
        "call_updated" => return super::calls::call_news(data).map(OrgEvent::Call),
        "me_updated" => return Some(OrgEvent::Own(super::own_settings::own_change(data))),
        _ => {}
    }
    let happened = event.strip_prefix("room_").or((event == "message").then_some("message"))?;
    let room_id = string(data, "room_id");
    let notice = opt_string(data, "notice").unwrap_or_else(|| happened.to_owned());
    let seq = integer(data, "seq");
    (!room_id.is_empty()).then_some(OrgEvent::Room(OrgRoomNotice { room_id, notice, seq }))
}

impl OrgArtifactSummary {
    /// Takes what a newer revision of the same artifact changed. Events can
    /// arrive after the list that already has them.
    pub fn follow(&mut self, change: &OrgArtifactChange) -> bool {
        if self.artifact_id != change.artifact_id || change.revision <= self.revision {
            return false;
        }
        self.revision = change.revision;
        self.title.clone_from(&change.title);
        self.content_type.clone_from(&change.content_type);
        self.sha256.clone_from(&change.sha256);
        self.updated_at = change.updated_at;
        self.updated_by.clone_from(&change.updated_by);
        self.updated_by_agent.clone_from(&change.updated_by_agent);
        self.restored_from = change.restored_from;
        true
    }
}

impl OrgApiBuilder {
    /// Everything that happens in the organization from `last_event_id` on, or
    /// from now on without one.
    pub fn org_events(&self, last_event_id: &str) -> OrgApiRequest {
        let mut headers = self.bearer_headers(None);
        headers.push(("Accept".to_owned(), "text/event-stream".to_owned()));
        headers.push(("Cache-Control".to_owned(), "no-cache".to_owned()));
        if !last_event_id.is_empty() && !last_event_id.contains(['\r', '\n']) {
            headers.push(("Last-Event-ID".to_owned(), last_event_id.to_owned()));
        }
        OrgApiRequest { method: "GET", url: self.endpoint("/v1/events"), headers, body: None }
    }

    /// The bytes of an artifact's file.
    pub fn media(&self, media_id: &str) -> OrgApiRequest {
        OrgApiRequest {
            method: "GET",
            url: self.endpoint(&format!("/v1/media/{}", encode_segment(media_id))),
            headers: self.bearer_headers(None),
            body: None,
        }
    }
}
