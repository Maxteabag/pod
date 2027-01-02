//! What an agent does in the place of its owner: on a Host that works for them, or in an app of
//! theirs. Which agent it is, and what made it do so, stands in the headers of the request. The
//! server can see neither. It takes the word of the Host or the app, goes by what the owner leaves
//! to their agents, and writes down who it was.
use crate::auth::Session;
use crate::devices::DeviceKind;
use crate::people::agent_name;
use crate::settings::{Setting, DECIDE};
use crate::{hosts, ApiError, Principal};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use rusqlite::Connection;
use serde_json::{json, Value};

const BY_AGENT: &str = "pod-by-agent";
const TURN: &str = "pod-turn";

/// What made an agent do something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Its owner asked for it in their own chat with it, or said yes when it asked them.
    Owner,
    /// Nobody else did either: a time that its owner set, or another agent of theirs.
    Other,
    /// Somebody else's words, or nobody says what it was.
    Person,
}

impl Turn {
    fn of(headers: &HeaderMap) -> Result<Self, ApiError> {
        match headers.get(TURN).map(HeaderValue::as_bytes) {
            Some(b"owner") => Ok(Self::Owner),
            Some(b"other") => Ok(Self::Other),
            Some(b"person") | None => Ok(Self::Person),
            Some(_) => Err(ApiError::bad_request(
                "invalid_turn",
                "Pod-Turn is 'owner', 'other' or 'person'",
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Other => "other",
            Self::Person => "person",
        }
    }
}

/// The agent that makes a request.
#[derive(Debug, Clone)]
pub struct ByAgent {
    pub name: String,
    pub turn: Turn,
    /// The Host that it runs on. `None`: it uses an app of its owner.
    pub host_id: Option<String>,
    /// Which request this is, where its owner may have to say yes to this very one.
    pub request: Option<String>,
}

/// What tells this request from every other one. It goes along with the request.
#[derive(Debug, Clone)]
pub struct ThisRequest(pub String);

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
        Ok(Some(Self {
            turn: Turn::of(headers)?,
            name: agent_name(&unescaped(name.as_bytes()))?,
            host_id: None,
            request: None,
        }))
    }
}

/// The owner can still say yes to it, unless they never leave it to an agent.
fn refused(act: &Setting, word: String, why: &str) -> ApiError {
    let may_ask = matches!(word.as_str(), "always" | "asked");
    ApiError::forbidden("agents_may_not", why)
        .with("act", act.name())
        .with("setting", word)
        .with("ask_owner", may_ask)
}

/// Refuses what the owner does not leave to their agents, or only if they ask for it. Where
/// somebody else's words led to it, the owner says yes to it themselves, whatever they leave to
/// their agents otherwise.
pub fn allow(conn: &Connection, who: &Principal, act: &Setting) -> Result<(), ApiError> {
    let word = act.word(conn, &who.user_id)?;
    let turn = who.by.as_ref().map_or(Turn::Person, |by| by.turn);
    let why = match (word.as_str(), turn) {
        ("always", Turn::Owner | Turn::Other) | ("asked", Turn::Owner) => return Ok(()),
        ("always" | "asked", Turn::Person) => {
            "somebody else's words led to this; its owner has to say yes"
        }
        ("asked", _) => "its owner has to ask for this, or say yes to it",
        _ => "its owner does not leave this to their agents",
    };
    Err(refused(act, word, why))
}

/// What a person does in an app of theirs, and an agent that uses it only as far as they leave
/// that to it. A computer that is signed in as a device of theirs is no different.
pub fn in_app(conn: &Connection, who: &Principal, act: &Setting) -> Result<(), ApiError> {
    if who.by.is_some() && who.host_id.is_none() {
        allow(conn, who, act)?;
    }
    Ok(())
}

/// What lets somebody get at what is the member's: a new device, a Host that works for them, and
/// what their agents may do. Their yes to being recorded is one of these, and the one to an agent
/// that asks for something. No setting leaves that to an agent. One does it if its owner asked for
/// it, or said yes to it.
pub fn only_if_asked(conn: &Connection, who: &Principal, act: &Setting) -> Result<(), ApiError> {
    let Some(by) = &who.by else {
        return Ok(());
    };
    allow(conn, who, act)?;
    if by.turn == Turn::Owner {
        return Ok(());
    }
    let word = act.word(conn, &who.user_id)?;
    let why = "its owner has to say yes to this, whatever they leave to their agents";
    Err(refused(act, word, why))
}

/// The owner of this Host, for whom an agent of it does this. They read what they read on the
/// device on which they approved the Host. `None`: nobody says that an agent does it for them, or
/// it does so in an app of theirs, which is signed in as them.
pub fn owner(
    conn: &Connection,
    who: &Principal,
    act: &Setting,
) -> Result<Option<Principal>, ApiError> {
    if who.host_id.is_none() || who.by.is_none() {
        in_app(conn, who, act)?;
        return Ok(None);
    }
    let from = hosts::serves_from(conn, who)?.ok_or_else(host_may_not)?;
    allow(conn, who, act)?;
    Ok(Some(Principal {
        host_id: None,
        device_kind: DeviceKind::App,
        private_from_ms: Some(from),
        ..who.clone()
    }))
}

/// Whoever changes what takes a person: they themselves, on a device that is signed in as them, or an
/// agent of a Host that works for them, as far as they leave it to that. `None`: it is neither.
pub fn in_person(conn: &Connection, who: Principal) -> Result<Option<Principal>, ApiError> {
    Ok(match owner(conn, &who, &DECIDE)? {
        Some(owner) => Some(owner),
        None => who.is_human().then_some(who),
    })
}

/// Whoever changes what is the member's own: they themselves, in an app that may read their direct
/// messages, or an agent of a Host that works for them, as far as they leave it to that.
pub fn themselves(conn: &Connection, who: Principal) -> Result<Principal, ApiError> {
    match owner(conn, &who, &DECIDE)? {
        Some(owner) => Ok(owner),
        None => Session::require_person(who),
    }
}

/// Whoever reads what only a person is shown. Nobody is asked about it, as in an app.
pub fn reads_in_person(conn: &Connection, who: Principal) -> Result<Principal, ApiError> {
    if who.is_human() || hosts::serves_from(conn, &who)?.is_some() {
        return Ok(who);
    }
    Err(host_may_not())
}

fn host_may_not() -> ApiError {
    ApiError::forbidden(
        "host_may_not",
        "this Host does not work for its owner in person",
    )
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
            said["turn"] = json!(by.turn.as_str());
            said["by_host_id"] = json!(by.host_id);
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
            assert_eq!((&*by.name, by.turn), (name, Turn::Person));
        }
    }
}
