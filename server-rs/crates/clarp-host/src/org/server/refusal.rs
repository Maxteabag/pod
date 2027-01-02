//! Why something about an organization was not done, as whoever asked is told it.

use std::fmt;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use super::MOST;
use crate::edge::ApiError;

/// The code of the refusal of this computer's sign-in.
pub(crate) const SIGN_IN_REFUSED: &str = "org_sign_in_refused";
/// The code of a server that does not answer.
const UNREACHABLE: &str = "org_unreachable";
/// The code of an answer that is longer than this computer reads.
pub(crate) const TOO_LONG: &str = "org_answer_too_long";
/// The code of the refusal of a change by somebody who may read what they would change.
pub(crate) const READ_ONLY: &str = "artifact_read_only";
/// The code of an answer that has none.
const WORDLESS: &str = "org_refused";
/// The code of what this computer could not write down or read back.
pub(crate) const NOT_KEPT: &str = "not_kept";

/// Why something about an organization was not done: a stable code, and words for who asked.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OrgRefusal {
    pub status: u16,
    pub code: String,
    pub message: String,
    /// What the answer says beside those.
    pub more: Box<Map<String, Value>>,
    /// The organization's server answered this, and not this computer.
    pub by_server: bool,
}

impl OrgRefusal {
    pub(crate) fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message: message.into(),
            more: Box::default(),
            by_server: false,
        }
    }

    pub(crate) fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.more.insert(key.to_string(), value.into());
        self
    }

    pub(crate) fn unreachable(base: &str) -> Self {
        let why = format!("The organization's server at {base} did not answer.");
        Self::new(502, UNREACHABLE, why)
    }

    /// It answers, and has no answer for this.
    pub(super) fn no_answer(base: &str) -> Self {
        let why = format!(
            "The organization's server at {base} can be reached, but did not answer this request."
        );
        Self::new(502, "org_no_answer", why)
    }

    pub(crate) fn unreadable(base: &str) -> Self {
        let why =
            format!("The organization's server at {base} gave an answer that cannot be read.");
        Self::new(502, "org_answer_unreadable", why)
    }

    pub(super) fn too_long(base: &str) -> Self {
        let most = MOST / (1024 * 1024);
        let why = format!(
            "The organization's server at {base} gave an answer that is longer than this computer \
             reads at once ({most} MiB)."
        );
        Self::new(502, TOO_LONG, why)
    }

    pub(crate) fn not_joined(org_id: &str) -> Self {
        let why = format!(
            "This computer does not belong to an organization {org_id}. Join it with an \
             invitation: pod-admin org join."
        );
        Self::new(404, "org_not_joined", why)
    }

    /// Its server cannot do this yet. Nothing was changed.
    pub(crate) fn outdated() -> Self {
        let why = "This organization's server needs an update.";
        Self::new(409, "org_server_outdated", why)
    }

    /// Whether this member cannot read an artifact there: it is gone, was never for them, or
    /// belongs to a chat they may not enter. All of these are one to whoever asks.
    pub(crate) fn no_access(&self) -> bool {
        matches!(
            (self.status, self.code.as_str()),
            (403, "forbidden" | "room_forbidden") | (404, "artifact_not_found")
        )
    }

    /// Its server does not know this computer's sign-in, or has withdrawn it. Never told as 401:
    /// to an app that means its own pairing with this Host.
    pub(crate) fn signed_out(base: &str) -> Self {
        let why = format!(
            "The organization's server at {base} refuses this computer's sign-in. Join the \
             organization again with a new invitation."
        );
        Self::new(409, SIGN_IN_REFUSED, why)
    }

    /// The code as it may stand in a turn: it is a word of the server's, and what is told there is
    /// this computer's.
    pub(crate) fn word(&self) -> String {
        let plain = |ch: &char| ch.is_ascii_alphanumeric() || *ch == '_';
        self.code.chars().filter(plain).take(60).collect()
    }

    /// Whether asking again later may do.
    pub(crate) fn passing(&self) -> bool {
        self.status == 429 || self.status >= 500
    }

    /// Whether a file is refused for what it is: nobody here can have it, now or later.
    pub(crate) fn about_the_file(&self) -> bool {
        matches!(self.status, 403 | 404 | 413)
    }

    /// Whether nothing at all can be done there now, and not only this.
    pub(crate) fn away(&self) -> bool {
        matches!(self.status, 429 | 503) || self.code == UNREACHABLE
    }

    /// Whether its server did not answer, or has no time now. That says nothing of what it was
    /// asked for.
    pub(crate) fn is_silence(&self) -> bool {
        self.code == UNREACHABLE || (self.by_server && matches!(self.status, 429 | 503))
    }

    /// Whether this says nothing of what was asked for: its server did not answer or has no time
    /// now, or this computer itself could not keep it, for lack of room most often. Nothing is given
    /// up for that.
    pub(crate) fn says_nothing_of_it(&self) -> bool {
        self.is_silence() || (!self.by_server && self.code == NOT_KEPT)
    }

    /// Whether this may be no answer of the server's at all. What stands in front of it says so
    /// without a word while it starts again, and where it breaks off at one request.
    pub(super) fn is_no_answer(&self) -> bool {
        self.code == WORDLESS && matches!(self.status, 502..=504 | 520..=530)
    }

    /// Says of something that waits when it is done: `it_is` stands before that. Where its server
    /// can be reached and something else is in the way, it is said what that is.
    pub(crate) fn later(&self, org_id: &str, it_is: &str) -> String {
        if self.is_silence() {
            return format!("{it_is} when {org_id} can be reached.");
        }
        format!("{} It is tried again by itself.", self.message)
    }

    pub(crate) fn body(&self) -> Value {
        let mut body = Map::clone(&self.more);
        body.insert("error".into(), json!(self.code));
        body.insert("message".into(), json!(self.message));
        Value::Object(body)
    }
}

/// As it stands in an agent's conversation, and in a log.
impl fmt::Display for OrgRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<OrgRefusal> for ApiError {
    fn from(refusal: OrgRefusal) -> Self {
        let status = StatusCode::from_u16(refusal.status).unwrap_or(StatusCode::BAD_GATEWAY);
        ApiError::custom(status, refusal.message.clone(), refusal.body())
    }
}

impl IntoResponse for OrgRefusal {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}

/// A refusal of the organization's own, as its server words it: `{error, message}`.
pub(super) fn refused(base: &str, status: u16, body: Option<Value>) -> OrgRefusal {
    let mut fields = match body {
        Some(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    let mut take = |key: &str| match fields.remove(key) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    };
    let code = take("error").unwrap_or_else(|| WORDLESS.to_string());
    let message = take("message")
        .unwrap_or_else(|| format!("The organization's server at {base} answered HTTP {status}."));
    let status = match status {
        400..=599 => status,
        _ => 502,
    };
    OrgRefusal {
        more: Box::new(fields),
        by_server: true,
        ..OrgRefusal::new(status, &code, message)
    }
}
