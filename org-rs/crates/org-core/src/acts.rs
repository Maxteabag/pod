//! What an agent does in the place of its owner: on a Host that works for them, or in an app of
//! theirs. Which agent it is, and whether its owner asked it to, stands in the headers of the
//! request. The server can see neither. It takes the word of the Host or the app, goes by what the
//! owner leaves to their agents, and writes down who it was.
use crate::devices::DeviceKind;
use crate::people::agent_name;
use crate::settings::Setting;
use crate::{hosts, ApiError, Principal};
use axum::http::{HeaderMap, StatusCode};
use rusqlite::Connection;
use serde_json::{json, Value};

const BY_AGENT: &str = "pod-by-agent";
const TURN: &str = "pod-turn";

/// The agent that makes a request.
#[derive(Debug, Clone)]
pub struct ByAgent {
    pub name: String,
    /// Whether its owner asked for this, in their own chat with it. Anything else is not that: a
    /// message of somebody else, a timer, another agent.
    pub was_asked: bool,
    /// The Host that it runs on. `None`: it uses an app of its owner.
    pub host_id: Option<String>,
}

/// A header holds what ASCII has, and anything else as `%C3%A5`.
fn unescaped(raw: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((first, more)) = rest.split_first() {
        let digits = more.get(..2).filter(|_| *first == b'%');
        let digits = digits.and_then(|two| std::str::from_utf8(two).ok());
        match digits.and_then(|two| u8::from_str_radix(two, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &more[2..];
            }
            None => {
                bytes.push(*first);
                rest = more;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl ByAgent {
    /// `None`: nobody says that it is an agent.
    pub fn of(headers: &HeaderMap) -> Result<Option<Self>, ApiError> {
        let Some(name) = headers.get(BY_AGENT) else {
            return Ok(None);
        };
        let was_asked = match headers.get(TURN).map(|turn| turn.as_bytes()) {
            Some(b"owner") => true,
            Some(b"other") | None => false,
            Some(_) => {
                return Err(ApiError::bad_request(
                    "invalid_turn",
                    "Pod-Turn is 'owner' or 'other'",
                ))
            }
        };
        Ok(Some(Self {
            name: agent_name(&unescaped(name.as_bytes()))?,
            was_asked,
            host_id: None,
        }))
    }
}

/// Refuses what the owner does not leave to their agents, or only if they ask for it.
pub fn allow(conn: &Connection, who: &Principal, act: &Setting) -> Result<(), ApiError> {
    let word = act.word(conn, &who.user_id)?;
    let was_asked = who.by.as_ref().is_some_and(|by| by.was_asked);
    if word == "always" || (word == "asked" && was_asked) {
        return Ok(());
    }
    let refusal = ApiError::forbidden(
        "agents_may_not",
        "its owner does not leave this to their agents",
    );
    Err(refusal.with("act", act.name()).with("setting", word))
}

/// The owner of this Host, for whom an agent of it does this. They read what they read on the
/// device on which they approved the Host. `None`: nobody says that an agent does it for them.
pub fn owner(
    conn: &Connection,
    who: &Principal,
    act: &Setting,
) -> Result<Option<Principal>, ApiError> {
    if who.host_id.is_none() || who.by.is_none() {
        return Ok(None);
    }
    let from = hosts::serves_from(conn, who)?.ok_or_else(|| {
        ApiError::forbidden(
            "host_may_not",
            "this Host does not work for its owner in person",
        )
    })?;
    allow(conn, who, act)?;
    Ok(Some(Principal {
        host_id: None,
        device_kind: DeviceKind::App,
        private_from_ms: Some(from),
        ..who.clone()
    }))
}

/// Whether an agent of this Host does this for its owner, who leaves it to their agents. Otherwise
/// it is only the Host that does it.
pub fn is_for_owner(conn: &Connection, who: &Principal, act: &Setting) -> Result<bool, ApiError> {
    match owner(conn, who, act) {
        Ok(owner) => Ok(owner.is_some()),
        Err(refusal) if refusal.status == StatusCode::FORBIDDEN => Ok(false),
        Err(err) => Err(err),
    }
}

impl Principal {
    /// What goes into the log of actions, and which agent did it for them if one did.
    pub fn noting(&self, mut said: Value) -> Value {
        if let Some(by) = &self.by {
            said["by_agent"] = json!(by.name);
            said["turn"] = json!(if by.was_asked { "owner" } else { "other" });
            said["host_id"] = json!(by.host_id);
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_comes_through_a_header_whatever_letters_it_has() {
        for (sent, name) in [
            ("agent-alice", "agent-alice"),
            ("%C3%85se", "Åse"),
            ("100%25", "100%"),
            ("100%", "100%"),
            ("50%z", "50%z"),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(BY_AGENT, sent.parse().unwrap());
            let by = ByAgent::of(&headers).unwrap().unwrap();
            assert_eq!((&*by.name, by.was_asked), (name, false));
        }
    }
}
