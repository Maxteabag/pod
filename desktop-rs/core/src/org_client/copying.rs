//! A copy for others of something that lies in a chat of two people. The chat
//! stays closed to them. The copy belongs to whoever made it, says where it
//! came from, and is an artifact like any other from then on.

use std::fmt;

use serde_json::{Value, json};

use crate::chat_key::UserId;
use crate::json::{Object, boolean, integer, string};

use super::http::encode_segment;
use super::parse::{opt_string, string_vec};
use super::{OrgApiBuilder, OrgApiRequest, SharingChange, name_for};

/// The chat of two people that a copy came from.
#[derive(Clone, PartialEq, Eq)]
pub struct CopiedFrom {
    /// The one of the two who shared it.
    pub by: UserId,
    pub with: Option<UserId>,
    /// The agent that did it for them.
    pub agent: Option<String>,
    /// Something was taken out of it, or put in its place.
    pub changed: bool,
    pub ts_ms: i64,
}

/// Without the agent's name: this ends up in messages.
impl fmt::Debug for CopiedFrom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CopiedFrom").field("by", &self.by).field("with", &self.with).field("changed", &self.changed).finish_non_exhaustive()
    }
}

/// Nothing for what is no copy, or one of something else than a chat.
pub(super) fn copied_from(artifact: &Object) -> Option<CopiedFrom> {
    let from = artifact.get("copied_from")?.as_object()?;
    if string(from, "kind") != "dm" {
        return None;
    }
    let people: Vec<UserId> = string_vec(from, "user_ids").iter().filter_map(|user| UserId::new(user)).collect();
    let by = UserId::new(&string(from, "by_user_id")).or_else(|| people.first().cloned())?;
    Some(CopiedFrom {
        with: people.into_iter().find(|user| *user != by),
        by,
        agent: opt_string(from, "by_agent"),
        changed: boolean(from, "changed"),
        ts_ms: integer(from, "ts_ms"),
    })
}

/// What this computer keeps of it, which [`copied_from`] reads.
pub(super) fn copied_from_to_json(from: Option<&CopiedFrom>) -> Value {
    let Some(from) = from else { return Value::Null };
    let people: Vec<&str> = std::iter::once(&from.by).chain(&from.with).map(UserId::wire).collect();
    json!({
        "kind": "dm", "user_ids": people, "by_user_id": from.by.wire(), "by_agent": from.agent, "changed": from.changed, "ts_ms": from.ts_ms,
    })
}

// ---- what the chat says of it

/// Others were given a copy of something that lies in the chat.
#[derive(Clone, PartialEq, Eq)]
pub struct CopyGiven {
    pub by: UserId,
    /// The agent that did it for them.
    pub agent: Option<String>,
    pub title: String,
    pub to: CopiedTo,
    /// How many people were named, where the organization says it.
    pub named: Option<u64>,
    pub ts_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopiedTo {
    Everyone,
    Group(String),
    /// Only those who were named, and nobody where none was.
    Named,
}

/// Without what it was: this ends up in messages.
impl fmt::Debug for CopyGiven {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CopyGiven").field("by", &self.by).field("ts_ms", &self.ts_ms).finish_non_exhaustive()
    }
}

pub(super) fn copy_given(notice: &Object) -> Option<CopyGiven> {
    let scope = string(notice, "scope");
    Some(CopyGiven {
        by: UserId::new(&string(notice, "user_id"))?,
        agent: opt_string(notice, "by_agent"),
        title: string(notice, "title"),
        to: match scope.strip_prefix("group:") {
            Some(group) => CopiedTo::Group(group.to_owned()),
            None if scope == "org" => CopiedTo::Everyone,
            None => CopiedTo::Named,
        },
        named: notice.get("shared_count").and_then(Value::as_u64),
        ts_ms: integer(notice, "ts_ms"),
    })
}

pub(super) fn copy_given_to_json(copy: &CopyGiven) -> Value {
    let scope = match &copy.to {
        CopiedTo::Everyone => "org".to_owned(),
        CopiedTo::Group(group) => format!("group:{group}"),
        CopiedTo::Named => "private".to_owned(),
    };
    json!({
        "type": "shared", "user_id": copy.by.wire(), "by_agent": copy.agent, "title": copy.title, "scope": scope, "shared_count": copy.named,
        "ts_ms": copy.ts_ms,
    })
}

impl OrgApiBuilder {
    /// `seen`: the version that whoever shares it has looked at, and 0 where
    /// versions are not counted. A newer one is not shared. `turn`: new each
    /// time somebody begins, and the same when they have to ask again.
    pub fn copy_artifact(&self, id: &str, change: &SharingChange, seen: u64, turn: &str) -> OrgApiRequest {
        let mut fields = change.fields();
        if seen > 0 {
            fields.insert("expected_revision".into(), json!(seen));
        }
        let name = name_for(turn, &fields);
        fields.insert("client_artifact_id".into(), json!(name));
        self.send("POST", &format!("/v1/artifacts/{}/copies", encode_segment(id)), Some(Value::Object(fields)))
    }
}
