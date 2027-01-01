//! What this computer asks an organization's server, signed in as one of its members.
//!
//! Only the address the owner joined is asked: through no proxy, past no redirect. An answer that
//! carries the sign-in back is no answer.

use std::fmt;
use std::fs::File;
use std::io::{Read, Write as _};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::members::Entrance;
use crate::edge::ApiError;

/// The largest answer read: a room's history, or an artifact with its content.
const MOST: u64 = 16 * 1024 * 1024;
/// The largest file that is brought to an organization's server or fetched from one, whatever it
/// says it takes; and what one takes that does not say.
pub(crate) const MEDIA_MOST: u64 = 75 * 1024 * 1024;
const MEDIA_UNTOLD: u64 = 50 * 1024 * 1024;
/// The longest text sent as text. It is as long as it stands in a request, which the server
/// takes up to 2 MiB of.
pub(crate) const TEXT_MOST: usize = 1_500_000;

/// Whether a text is too long for a request to an organization's server. It can go as a file.
pub(crate) fn too_long(text: &str) -> bool {
    text.len() > TEXT_MOST || json!(text).to_string().len() > TEXT_MOST
}

/// The code of the refusal of this computer's sign-in.
pub(crate) const SIGN_IN_REFUSED: &str = "org_sign_in_refused";
/// The code of a server that does not answer.
const UNREACHABLE: &str = "org_unreachable";
/// The code of an answer that is longer than this computer reads.
pub(crate) const TOO_LONG: &str = "org_answer_too_long";
/// The code of the refusal of a change by somebody who may read what they would change.
pub(crate) const READ_ONLY: &str = "artifact_read_only";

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

    pub(crate) fn unreadable(base: &str) -> Self {
        let why =
            format!("The organization's server at {base} gave an answer that cannot be read.");
        Self::new(502, "org_answer_unreadable", why)
    }

    fn too_long(base: &str) -> Self {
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

    /// Says of something that waits when it is done: `it_is` stands before that. Where its server
    /// can be reached and something else is in the way, it is said what that is.
    pub(crate) fn later(&self, org_id: &str, it_is: &str) -> String {
        let silent = self.code == UNREACHABLE;
        if silent || (self.by_server && matches!(self.status, 429 | 503)) {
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

/// What an organization's server can do, as its card says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Card {
    /// It keeps what an artifact is and all of its fields, puts two changes together, and lets an
    /// artifact's owner say who reads it.
    pub refs: bool,
    /// Two people have a chat of their own there, and let agents into it.
    pub dms: bool,
    /// Who is there can be looked up, and everybody says of themselves what they like.
    pub people: bool,
    /// Two people call each other there, and what was said can be read where both wanted it.
    pub calls: bool,
    /// The largest file it takes.
    pub media_bytes: u64,
}

impl Card {
    fn of(card: &Value) -> Self {
        let can = card["capabilities"].as_array();
        let can = |name: &str| can.is_some_and(|all| all.iter().any(|known| known == name));
        let most = card["limits"]["media_bytes"].as_u64();
        Self {
            refs: can("artifact_refs"),
            dms: can("direct_messages"),
            people: can("member_profiles"),
            calls: can("calls"),
            media_bytes: most.unwrap_or(MEDIA_UNTOLD).min(MEDIA_MOST),
        }
    }
}

/// The field a server names the room of a file in, and the one that says when it was sent there.
const ROOM: &str = "Pod-Room-Id";
const SENT: &str = "Pod-Sent-Ms";

/// What a server says of a file before it is fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct About {
    pub bytes: u64,
    pub content_type: String,
    /// The room it was sent into, where it was into one. It stays that room's, whatever shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// When it was sent there, by the server's clock. Not set: that server does not say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_ms: Option<i64>,
}

/// A file that was fetched whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub sha256: String,
    pub about: About,
}

/// One membership's way to its server. The calls block: they are made off the Host's runtime.
#[derive(Clone)]
pub(crate) struct Server {
    base: String,
    token: String,
    http: ureq::Agent,
    /// Is told where the sign-in is refused. Not set: it is not the one this computer has there.
    entrance: Option<Arc<Entrance>>,
}

impl Server {
    /// `base` is an address [`super::org_base`] passed; an empty token asks without a sign-in.
    pub(crate) fn new(base: &str, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            http: http(Some(Duration::from_secs(30))),
            entrance: None,
        }
    }

    /// The same, signed in as this computer is there.
    pub(super) fn entered_by(mut self, entrance: Arc<Entrance>) -> Self {
        self.entrance = Some(entrance);
        self
    }

    /// Whether it lets this computer in, as far as is known without asking it.
    pub(crate) fn lets_in(&self) -> Result<(), OrgRefusal> {
        let refused = self.entrance.as_ref().is_some_and(|all| all.is_refused());
        match refused {
            true => Err(OrgRefusal::signed_out(&self.base)),
            false => Ok(()),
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

    /// Somebody there, as far as this member is told of them.
    pub(crate) fn member(&self, user_id: &str) -> Result<Value, OrgRefusal> {
        let named: String = url::form_urlencoded::byte_serialize(user_id.as_bytes()).collect();
        self.get(&format!("/v1/members/{named}"))
    }

    /// Changes the artifact at `path` on top of the revision this computer knows, and of no other.
    pub(crate) fn put_over(
        &self,
        path: &str,
        body: &Value,
        expected_revision: u64,
    ) -> Result<Value, OrgRefusal> {
        let request = self
            .signed(self.http.put(self.at(path)))
            .header("If-Match", format!("\"{expected_revision}\""));
        let changed = self.read(request.send_json(body));
        changed.map_err(|why| self.not_changed(path, why))
    }

    /// Changes some of what is at `path`, on top of the revision this computer knows of it.
    pub(crate) fn patch_over(
        &self,
        path: &str,
        body: &Value,
        expected_revision: u64,
    ) -> Result<Value, OrgRefusal> {
        let request = self
            .signed(self.http.patch(self.at(path)))
            .header("If-Match", format!("\"{expected_revision}\""));
        self.read(request.send_json(body))
    }

    /// Has an earlier revision of the artifact at `path` be the next one.
    pub(crate) fn restore(&self, path: &str, asked: &Value) -> Result<Value, OrgRefusal> {
        let restored = self.post(&format!("{path}/restore"), asked);
        restored.map_err(|why| self.not_changed(path, why))
    }

    /// Why the artifact at `path` was not changed. Whoever may read it and no more is refused in
    /// the words for those who may not even do that: which of the two it is, a read tells.
    fn not_changed(&self, path: &str, why: OrgRefusal) -> OrgRefusal {
        if !why.no_access() {
            return why;
        }
        match self.get(path) {
            Ok(_) => {
                let why = "You may read this artifact there, and not change it.";
                OrgRefusal::new(403, READ_ONLY, why)
            }
            Err(why) => why,
        }
    }

    pub(crate) fn put(&self, path: &str, body: &Value) -> Result<Value, OrgRefusal> {
        let request = self.signed(self.http.put(self.at(path)));
        self.read(request.send_json(body))
    }

    pub(crate) fn delete(&self, path: &str) -> Result<Value, OrgRefusal> {
        let request = self.signed(self.http.delete(self.at(path)));
        self.read(request.call())
    }

    /// What it says it can do. One without a card can do what they all could.
    pub(crate) fn card(&self) -> Result<Card, OrgRefusal> {
        let card = match self.get("/v1/peers/self/card") {
            Err(why) if why.status == 404 => Value::Null,
            card => card?,
        };
        Ok(Card::of(&card))
    }

    /// How large a file is and what it is said to be. Its first byte is asked for: an answer about
    /// a part tells the size of the whole.
    pub(crate) fn about(&self, media_id: &str) -> Result<About, OrgRefusal> {
        let request = self.http.get(self.at(&format!("/v1/media/{media_id}")));
        let request = self.signed_for(request, "*/*").header("Range", "bytes=0-0");
        let answered = request.call();
        let response = answered.map_err(|_| OrgRefusal::unreachable(&self.base))?;
        let told = Told::of(response.headers());
        let bytes = match response.status().as_u16() {
            200 => told.bytes,
            206 | 416 => told.of_bytes,
            _ => {
                return Err(self
                    .read(Ok(response))
                    .err()
                    .unwrap_or_else(|| self.not_read()));
            }
        };
        Ok(told.about(bytes.ok_or_else(|| self.not_read())?))
    }

    fn not_read(&self) -> OrgRefusal {
        OrgRefusal::unreadable(&self.base)
    }

    /// Fetches a file into `to`, piece by piece. It is all there and is what the server says it
    /// is, or this is an error: then nothing in `to` is of any use.
    pub(crate) fn download(&self, media_id: &str, to: &mut File) -> Result<Fetched, OrgRefusal> {
        let slow = http(Some(Duration::from_secs(300)));
        let request = slow.get(self.at(&format!("/v1/media/{media_id}")));
        let answered = self.signed_for(request, "*/*").call();
        let mut response = answered.map_err(|_| OrgRefusal::unreachable(&self.base))?;
        if response.status().as_u16() != 200 {
            return match self.read(Ok(response)) {
                Err(refusal) => Err(refusal),
                Ok(_) => Err(OrgRefusal::unreadable(&self.base)),
            };
        }
        let told = Told::of(response.headers());
        if told.bytes.is_some_and(|bytes| bytes > MEDIA_MOST) {
            return Err(too_large());
        }
        let most = told.bytes.unwrap_or(MEDIA_MOST);
        let mut from = response.body_mut().as_reader().take(most + 1);
        let (mut bytes, mut digest) = (0_u64, Sha256::new());
        let mut piece = vec![0; 64 * 1024];
        loop {
            let read = from
                .read(&mut piece)
                .map_err(|_| self.broke_off(media_id))?;
            if read == 0 {
                break;
            }
            bytes += read as u64;
            digest.update(&piece[..read]);
            to.write_all(&piece[..read]).map_err(not_written)?;
        }
        let sha256 = format!("{:x}", digest.finalize());
        if bytes > MEDIA_MOST {
            return Err(too_large());
        }
        if told.bytes.is_some_and(|told| told != bytes)
            || told.sha256.as_ref().is_some_and(|told| *told != sha256)
        {
            return Err(self.broke_off(media_id));
        }
        to.sync_all().map_err(not_written)?;
        let about = told.about(bytes);
        Ok(Fetched { sha256, about })
    }

    /// A file that is not all there, or is another one than it is called.
    fn broke_off(&self, media_id: &str) -> OrgRefusal {
        let why = format!(
            "The file {media_id} did not come whole from the organization's server at {}.",
            self.base
        );
        OrgRefusal::new(502, "media_broken", why)
    }

    /// Brings a file there. `chat`: the room it is for, and then nobody else can open it.
    pub(crate) fn upload(
        &self,
        content_type: &str,
        bytes: &[u8],
        chat: Option<&str>,
    ) -> Result<Value, OrgRefusal> {
        let slow = http(Some(Duration::from_secs(300)));
        let mut request = slow.post(self.at("/v1/media"));
        if let Some(room_id) = chat {
            request = request.query("room_id", room_id);
        }
        let request = self.signed(request).header("Content-Type", content_type);
        self.read(request.send(bytes))
    }

    /// Puts a picture at `path`.
    pub(crate) fn put_picture(
        &self,
        path: &str,
        content_type: &str,
        picture: &[u8],
    ) -> Result<Value, OrgRefusal> {
        let request = self.signed(self.http.put(self.at(path)));
        let request = request.header("Content-Type", content_type);
        self.read(request.send(picture))
    }

    /// Opens a stream of events, from after `after` when this computer has heard any.
    pub(crate) fn events(
        &self,
        path: &str,
        after: Option<u64>,
    ) -> Result<impl Read + Send + 'static + use<>, OrgRefusal> {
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
            .map_err(|why| match why {
                ureq::Error::BodyExceedsLimit(_) => OrgRefusal::too_long(&self.base),
                _ => self.not_read(),
            })?;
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
            let why = body.as_ref().and_then(|body| body["error"].as_str());
            if let Some(entrance) = &self.entrance {
                entrance.refuses(&self.token, why.unwrap_or_default());
            }
            return Err(OrgRefusal::signed_out(&self.base));
        }
        Err(refused(&self.base, status, body))
    }
}

/// What the head of an answer says of the file that follows.
struct Told {
    bytes: Option<u64>,
    /// How large the whole is that this is a part of.
    of_bytes: Option<u64>,
    /// The digest a server names its files by.
    sha256: Option<String>,
    content_type: String,
    room: Option<String>,
    sent_ms: Option<i64>,
}

impl Told {
    fn of(headers: &HeaderMap) -> Self {
        let field = |name| headers.get(name).and_then(|value| value.to_str().ok());
        let named = field(header::ETAG).map(|tag| tag.trim_start_matches("W/").trim_matches('"'));
        let digest =
            |tag: &&str| tag.len() == 64 && tag.bytes().all(|byte| byte.is_ascii_hexdigit());
        Self {
            bytes: field(header::CONTENT_LENGTH).and_then(|bytes| bytes.parse().ok()),
            of_bytes: field(header::CONTENT_RANGE)
                .and_then(|range| range.rsplit_once('/'))
                .and_then(|(_, whole)| whole.trim().parse().ok()),
            sha256: named.filter(digest).map(str::to_ascii_lowercase),
            content_type: field(header::CONTENT_TYPE).unwrap_or_default().to_owned(),
            // A room whose name cannot be read is one that nobody sits in.
            room: headers
                .get(ROOM)
                .map(|room| room.to_str().unwrap_or_default().trim().to_owned()),
            // One whose time cannot be read is as old as the room.
            sent_ms: headers.get(SENT).map(|sent| {
                let sent = sent.to_str().ok().and_then(|sent| sent.trim().parse().ok());
                sent.unwrap_or(0)
            }),
        }
    }

    fn about(self, bytes: u64) -> About {
        About {
            bytes,
            content_type: self.content_type,
            room: self.room,
            sent_ms: self.sent_ms,
        }
    }
}

fn too_large() -> OrgRefusal {
    let most = MEDIA_MOST / (1024 * 1024);
    let why = format!("This file is larger than one from an organization may be ({most} MiB).");
    OrgRefusal::new(413, "media_too_large", why)
}

#[allow(clippy::needless_pass_by_value, reason = "it stands behind map_err")]
fn not_written(why: std::io::Error) -> OrgRefusal {
    OrgRefusal::new(
        503,
        "not_kept",
        format!("The file could not be written: {why}"),
    )
}

pub(crate) fn http(within: Option<Duration>) -> ureq::Agent {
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
    OrgRefusal {
        more: Box::new(fields),
        by_server: true,
        ..OrgRefusal::new(status, &code, message)
    }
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
    /// Everything up to this place in the stream was read: from here it goes on another time.
    At(u64),
}

/// Reads a stream until it ends, `each` says to stop, or it breaks.
pub(crate) fn read_events(
    stream: impl Read,
    mut each: impl FnMut(Line) -> std::ops::ControlFlow<()>,
) -> std::io::Result<()> {
    use std::io::BufRead as _;
    let mut lines = std::io::BufReader::new(stream);
    let mut event = Event::default();
    let mut at = None;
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
            if let Some(at) = at.take()
                && each(Line::At(at)).is_break()
            {
                return Ok(());
            }
        } else if text.starts_with(':') {
            if each(Line::Alive).is_break() {
                return Ok(());
            }
        } else if let Some(name) = text.strip_prefix("event:") {
            event.name = name.trim().to_string();
        } else if let Some(id) = text.strip_prefix("id:") {
            at = id.trim().parse().ok();
        } else if let Some(data) = text.strip_prefix("data:") {
            if !event.data.is_empty() {
                event.data.push('\n');
            }
            event.data.push_str(data.strip_prefix(' ').unwrap_or(data));
        }
    }
}

mod listed;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
