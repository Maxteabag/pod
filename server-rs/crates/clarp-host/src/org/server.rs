//! What this computer asks an organization's server, signed in as one of its members.
//!
//! Only the address the owner joined is asked: through no proxy, past no redirect. An answer that
//! carries the sign-in back is no answer.

use std::fmt;
use std::io::Read;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use crate::edge::ApiError;

/// The largest answer read: a room's history, or an artifact with its content.
const MOST: u64 = 16 * 1024 * 1024;
/// The largest file an organization's server takes.
pub(crate) const MEDIA_MOST: usize = 50 * 1024 * 1024;
/// The longest text sent as text. It is as long as it stands in a request, which the server
/// takes up to 2 MiB of.
pub(crate) const TEXT_MOST: usize = 1_500_000;

/// Whether a text is too long for a request to an organization's server. It can go as a file.
pub(crate) fn too_long(text: &str) -> bool {
    text.len() > TEXT_MOST || json!(text).to_string().len() > TEXT_MOST
}

/// Why something about an organization was not done: a stable code, and words for who asked.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OrgRefusal {
    pub status: u16,
    pub code: String,
    pub message: String,
    /// What the answer says beside those.
    pub more: Box<Map<String, Value>>,
}

impl OrgRefusal {
    pub(crate) fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message: message.into(),
            more: Box::default(),
        }
    }

    pub(crate) fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.more.insert(key.to_string(), value.into());
        self
    }

    pub(crate) fn unreachable(base: &str) -> Self {
        let why = format!("The organization's server at {base} did not answer.");
        Self::new(502, "org_unreachable", why)
    }

    pub(crate) fn unreadable(base: &str) -> Self {
        let why =
            format!("The organization's server at {base} gave an answer that cannot be read.");
        Self::new(502, "org_answer_unreadable", why)
    }

    pub(crate) fn not_joined(org_id: &str) -> Self {
        let why = format!(
            "This computer does not belong to an organization {org_id}. Join it with an \
             invitation: pod-admin org join."
        );
        Self::new(404, "org_not_joined", why)
    }

    /// Its server does not know this computer's sign-in, or has withdrawn it. Never told as 401:
    /// to an app that means its own pairing with this Host.
    pub(crate) fn signed_out(base: &str) -> Self {
        let why = format!(
            "The organization's server at {base} refuses this computer's sign-in. Join the \
             organization again with a new invitation."
        );
        Self::new(409, "org_sign_in_refused", why)
    }

    /// Whether asking again later may do.
    pub(crate) fn passing(&self) -> bool {
        self.status == 429 || self.status >= 500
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

/// One membership's way to its server. The calls block: they are made off the Host's runtime.
#[derive(Clone)]
pub(crate) struct Server {
    base: String,
    token: String,
    http: ureq::Agent,
}

impl Server {
    /// `base` is an address [`super::org_base`] passed; an empty token asks without a sign-in.
    pub(crate) fn new(base: &str, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            http: http(Some(Duration::from_secs(30))),
        }
    }

    pub(crate) fn base(&self) -> &str {
        &self.base
    }

    pub(crate) fn get(&self, path: &str) -> Result<Value, OrgRefusal> {
        let request = self.signed(self.http.get(self.at(path)));
        self.read(request.call())
    }

    pub(crate) fn post(&self, path: &str, body: &Value) -> Result<Value, OrgRefusal> {
        let request = self.signed(self.http.post(self.at(path)));
        self.read(request.send_json(body))
    }

    /// Writes on top of the revision this computer knows, and of no other.
    pub(crate) fn put_over(
        &self,
        path: &str,
        body: &Value,
        expected_revision: u64,
    ) -> Result<Value, OrgRefusal> {
        let request = self
            .signed(self.http.put(self.at(path)))
            .header("If-Match", format!("\"{expected_revision}\""));
        self.read(request.send_json(body))
    }

    pub(crate) fn delete(&self, path: &str) -> Result<Value, OrgRefusal> {
        let request = self.signed(self.http.delete(self.at(path)));
        self.read(request.call())
    }

    pub(crate) fn upload(&self, content_type: &str, bytes: &[u8]) -> Result<Value, OrgRefusal> {
        let slow = http(Some(Duration::from_secs(300)));
        let request = self
            .signed(slow.post(self.at("/v1/media")))
            .header("Content-Type", content_type);
        self.read(request.send(bytes))
    }

    /// Opens a stream of events, from after `after` when this computer has heard any.
    pub(crate) fn events(
        &self,
        path: &str,
        after: Option<u64>,
    ) -> Result<impl Read + Send + 'static, OrgRefusal> {
        // A stream is quiet for as long as nobody writes: only its opening is timed.
        let patient: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = self.signed_for(patient.get(self.at(path)), "text/event-stream");
        if let Some(after) = after {
            request = request.header("Last-Event-ID", after.to_string());
        }
        let response = request
            .call()
            .map_err(|_| OrgRefusal::unreachable(&self.base))?;
        if response.status().as_u16() != 200 {
            return match self.read(Ok(response)) {
                Err(refusal) => Err(refusal),
                Ok(_) => Err(OrgRefusal::unreadable(&self.base)),
            };
        }
        Ok(response.into_body().into_reader())
    }

    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn signed<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        self.signed_for(request, "application/json")
    }

    fn signed_for<B>(
        &self,
        request: ureq::RequestBuilder<B>,
        accept: &str,
    ) -> ureq::RequestBuilder<B> {
        let request = request.header("Accept", accept);
        if self.token.is_empty() {
            return request;
        }
        request.header("Authorization", format!("Bearer {}", self.token))
    }

    fn read(
        &self,
        answered: Result<axum::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<Value, OrgRefusal> {
        let mut response = answered.map_err(|_| OrgRefusal::unreachable(&self.base))?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MOST)
            .read_to_vec()
            .map_err(|_| OrgRefusal::unreadable(&self.base))?;
        let body: Option<Value> = serde_json::from_slice(&bytes).ok();
        let echoes = !self.token.is_empty()
            && std::str::from_utf8(&bytes).is_ok_and(|text| text.contains(&self.token));
        if echoes {
            return Err(OrgRefusal::unreadable(&self.base));
        }
        if (200..300).contains(&status) {
            if bytes.is_empty() {
                return Ok(Value::Null);
            }
            return body.ok_or_else(|| OrgRefusal::unreadable(&self.base));
        }
        if status == 401 {
            return Err(OrgRefusal::signed_out(&self.base));
        }
        Err(refused(&self.base, status, body))
    }
}

fn http(within: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(within)
        .max_redirects(0)
        .proxy(None)
        .http_status_as_error(false)
        .build()
        .into()
}

/// A refusal of the organization's own, as its server words it: `{error, message}`.
fn refused(base: &str, status: u16, body: Option<Value>) -> OrgRefusal {
    let mut fields = match body {
        Some(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    let mut take = |key: &str| match fields.remove(key) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    };
    let code = take("error").unwrap_or_else(|| "org_refused".to_string());
    let message = take("message")
        .unwrap_or_else(|| format!("The organization's server at {base} answered HTTP {status}."));
    let status = match status {
        400..=599 => status,
        _ => 502,
    };
    let mut refusal = OrgRefusal::new(status, &code, message);
    *refusal.more = fields;
    refusal
}

/// One event of a stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Event {
    pub name: String,
    pub data: String,
}

/// What a stream brings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Line {
    /// The server says that it is there, and nothing more.
    Alive,
    Event(Event),
}

/// Reads a stream until it ends, `each` says to stop, or it breaks.
pub(crate) fn read_events(
    stream: impl Read,
    mut each: impl FnMut(Line) -> std::ops::ControlFlow<()>,
) -> std::io::Result<()> {
    use std::io::BufRead as _;
    let mut lines = std::io::BufReader::new(stream);
    let mut event = Event::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        // A line longer than any message is not one: the stream is opened again.
        let read = std::io::Read::take(&mut lines, MOST).read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            let whole = std::mem::take(&mut event);
            if !whole.data.is_empty() && each(Line::Event(whole)).is_break() {
                return Ok(());
            }
        } else if text.starts_with(':') {
            if each(Line::Alive).is_break() {
                return Ok(());
            }
        } else if let Some(name) = text.strip_prefix("event:") {
            event.name = name.trim().to_string();
        } else if let Some(data) = text.strip_prefix("data:") {
            if !event.data.is_empty() {
                event.data.push('\n');
            }
            event.data.push_str(data.strip_prefix(' ').unwrap_or(data));
        }
    }
}
