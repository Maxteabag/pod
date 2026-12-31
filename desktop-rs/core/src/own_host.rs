//! One's own Host and the organizations it works for: which of its agents can
//! be brought into a chat between people, and how it is asked to have one sit
//! there. It hears which room and which agent, and nobody's name or words.

use std::fmt;

use serde_json::{Value, json};

use crate::chat_key::{Session, UserId};
use crate::json::{Object, string};
use crate::org_client::{OrgKey, RoomId, encode_segment};

/// The ability of a Host whose agents can sit in an organization's rooms.
pub const FEATURE: &str = "org_rooms";

/// An organization the Host belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMembership {
    pub org: OrgKey,
    /// Whose Host it is there.
    pub user: Option<UserId>,
    /// What the organization calls this Host. Empty when it does not say.
    pub host_id: String,
    /// Its agents that work for the organization.
    pub agents: Vec<Session>,
}

pub fn parse_memberships(obj: &Object) -> Vec<HostMembership> {
    let rows = obj.get("orgs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object);
    let read = |row: &Object| {
        let id = string(row, "org_id");
        let agents = row.get("agents").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
        (!id.is_empty()).then(|| HostMembership {
            org: OrgKey::new(&id, &string(row, "url")),
            user: UserId::new(&string(row, "user_id")),
            host_id: string(row, "host_id"),
            agents: agents.map(Session::new).filter(|agent| !agent.is_empty()).collect(),
        })
    };
    rows.filter_map(read).collect()
}

/// Asks a Host to have one of its agents sit in a room, where it answers when
/// it is named.
#[derive(Clone)]
pub struct SeatRequest {
    path: String,
    body: Value,
}

impl SeatRequest {
    /// `name` is what the organization calls the agent.
    pub fn new(org: &OrgKey, room: &RoomId, agent: &Session, name: &str) -> Self {
        Self {
            path: format!("/orgs/{}/rooms/{}/join", encode_segment(&org.org_id), encode_segment(room.wire())),
            body: json!({"session": agent.as_str(), "wake": "mention", "handles": [name]}),
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn body(&self) -> Value {
        self.body.clone()
    }
}

impl fmt::Debug for SeatRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeatRequest").finish_non_exhaustive()
    }
}
