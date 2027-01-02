//! The ways to a phone whose app is not running. The operator of the organization picks one in
//! `POD_ORG_PUSH`, and no client has a say in where a push is sent.
use crate::ApiError;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

mod apns;
mod relay;
mod sealed;
pub use sealed::seal;

/// How long a message waits for being read. An app that has the conversation open says so within
/// this time, and then no phone is told of it.
const READ_WITHIN_MS: i64 = 2_000;
/// The least that Apple wants to be left alone for after a failure of its own.
const APPLE_RECOVERS: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Shown to the person.
    Alert,
    /// Rings as a call does. A phone has to show a call for every one of these, so nothing but a
    /// call is ever sent as one.
    Voip,
    /// For an Android phone, which shows nothing by itself: its app looks what there is.
    Data,
}

/// What a phone is told, in the words of the relay.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub push_type: Kind,
    /// `10`: at once.
    pub priority: &'static str,
    /// A later one of the same name takes the place of this one.
    pub collapse_id: String,
    /// The second from which on it is of no use any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration: Option<i64>,
    pub payload: Value,
}

impl Notification {
    pub fn alert(collapse_id: String, payload: Value) -> Self {
        Self {
            push_type: Kind::Alert,
            priority: "10",
            collapse_id,
            expiration: None,
            payload,
        }
    }

    pub fn call(collapse_id: String, expiration: i64, payload: Value) -> Self {
        Self {
            push_type: Kind::Voip,
            ..Self::alert(collapse_id, payload).until(expiration)
        }
    }

    /// The same, but of no use from this second on.
    pub fn until(self, expiration: i64) -> Self {
        Self {
            expiration: Some(expiration),
            ..self
        }
    }
}

/// What a phone is reached by.
#[derive(Debug, Clone, Copy)]
pub struct Address<'a> {
    /// The leave that the phone gave to the relay, or its token at Apple.
    pub address: &'a str,
    /// Whether the app is one under development.
    pub sandbox: bool,
}

/// What came of a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// The phone is not reached by this address any more.
    Gone,
    /// Nothing reached the phone. It may later, and not before this time is over.
    Later(Duration),
    /// It was not taken, or nobody knows what came of it. To send it again could tell a person
    /// twice.
    Refused(String),
}

pub type Sending<'a> = Pin<Box<dyn Future<Output = Outcome> + Send + 'a>>;

/// A way to a phone.
pub trait Push: Send + Sync {
    /// Whether a phone is reached by its token at Apple, and not by a leave of its own.
    fn by_token(&self) -> bool;
    fn send<'a>(&'a self, to: Address<'a>, push: &'a Notification) -> Sending<'a>;
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Mode {
    /// A service that holds the key of the app, and sends to phones that gave their leave.
    #[default]
    Relay,
    /// Apple itself, with a key of the operator's own. It reaches an app of the same team alone.
    ApnsDirect,
    Off,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    mode: Mode,
    url: Option<String>,
    key_file: Option<PathBuf>,
    key_id: Option<String>,
    team_id: Option<String>,
    bundle_id: Option<String>,
}

/// The way that `POD_ORG_PUSH` names. `None` where it names none, and then no phone is told
/// anything.
pub fn configured(raw: Option<String>) -> Result<Option<Arc<dyn Push>>, ApiError> {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return Ok(None);
    };
    let wrong = |what: String| ApiError::internal(format!("POD_ORG_PUSH: {what}"));
    let settings: Settings = serde_json::from_str(&raw).map_err(|err| wrong(err.to_string()))?;
    let way: Result<Arc<dyn Push>, ApiError> = match settings.mode {
        Mode::Off => return Ok(None),
        Mode::Relay => relay::Relay::new(&settings).map(|way| Arc::new(way) as _),
        Mode::ApnsDirect => apns::Apns::new(&settings).map(|way| Arc::new(way) as _),
    };
    way.map(Some).map_err(|err| wrong(err.message))
}

fn missing(field: &str) -> ApiError {
    ApiError::internal(format!("{field} is missing"))
}

/// What the other side calls something, as far as it is a word. It goes into the log.
fn word(said: &Value) -> String {
    let said = said.as_str().unwrap_or_default().chars();
    said.filter(|sign| sign.is_ascii_alphanumeric() || *sign == '_')
        .take(64)
        .collect()
}

/// What was refused, by the word for it or else by the status.
fn refused(status: u16, reason: String) -> Outcome {
    Outcome::Refused(if reason.is_empty() {
        status.to_string()
    } else {
        reason
    })
}

/// How long an answer says to wait.
fn wait(headers: &http::HeaderMap) -> Duration {
    let said = headers.get(http::header::RETRY_AFTER);
    let seconds = said.and_then(|said| said.to_str().ok()?.trim().parse().ok());
    Duration::from_secs(seconds.unwrap_or(0))
}

/// Has the phones of a room told that this message came: those of everybody but its writer. An
/// agent is not its owner, who hears of it like the others.
pub fn message_came(
    conn: &Connection,
    room_id: &str,
    seq: i64,
    ts_ms: i64,
    from_user_id: &str,
    by_agent: bool,
) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO push_queue (device_id, topic, id, mark, due_ms)
         SELECT p.device_id, 'message', ?1, ?2, ?3
         FROM push_devices p JOIN devices d ON d.id = p.device_id
         JOIN room_members m ON m.room_id = ?1 AND m.user_id = d.user_id
         WHERE p.alert IS NOT NULL AND (?5 OR d.user_id != ?4)
         ON CONFLICT (device_id, topic, id) DO UPDATE SET
             mark = excluded.mark, due_ms = min(due_ms, excluded.due_ms), tries = 0",
    )?
    .execute(params![
        room_id,
        seq,
        ts_ms + READ_WITHIN_MS,
        from_user_id,
        by_agent
    ])?;
    Ok(())
}

/// The same for a room that is no direct message. There each member says what they want to hear, and
/// where they have said nothing it is what is meant for them. Only an app is told that can open such
/// a room.
pub fn message_came_to_a_group(
    conn: &Connection,
    room_id: &str,
    seq: i64,
    ts_ms: i64,
    from_user_id: &str,
    by_agent: bool,
) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO push_queue (device_id, topic, id, mark, due_ms)
         SELECT p.device_id, 'message', ?1, ?2, ?3
         FROM push_devices p JOIN devices d ON d.id = p.device_id
         JOIN room_people m ON m.room_id = ?1 AND m.user_id = d.user_id
         LEFT JOIN room_prefs w ON w.room_id = ?1 AND w.user_id = d.user_id
         WHERE p.alert IS NOT NULL AND (?5 OR d.user_id != ?4)
           AND EXISTS (SELECT 1 FROM json_each(p.features_json) WHERE value = 'org_room/1')
           AND CASE coalesce(w.hears, 'mentions')
                   WHEN 'all' THEN 1
                   WHEN 'mentions' THEN EXISTS (SELECT 1 FROM room_mentions
                       WHERE room_id = ?1 AND user_id = d.user_id AND seq = ?2)
                   ELSE 0 END
         ON CONFLICT (device_id, topic, id) DO UPDATE SET
             mark = excluded.mark, due_ms = min(due_ms, excluded.due_ms), tries = 0",
    )?
    .execute(params![
        room_id,
        seq,
        ts_ms + READ_WITHIN_MS,
        from_user_id,
        by_agent
    ])?;
    Ok(())
}

/// Has the phones of those told who run the organization that something needs them. `id` is what.
pub fn administrators_needed(conn: &Connection, id: &str, now: i64) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO push_queue (device_id, topic, id, mark, due_ms)
         SELECT p.device_id, 'attention', ?1, ?2, ?2
         FROM push_devices p JOIN devices d ON d.id = p.device_id JOIN users u ON u.id = d.user_id
         WHERE p.alert IS NOT NULL AND u.role IN ('org_owner', 'org_admin')
         ON CONFLICT (device_id, topic, id) DO UPDATE SET
             mark = excluded.mark, due_ms = excluded.due_ms, tries = 0",
    )?
    .execute(params![id, now])?;
    Ok(())
}

/// Has the phones of this person told that something about a call of theirs changed. What there is
/// to say is looked up when it is said: that it rings, that they missed it, or nothing at all.
pub fn call_changed(
    conn: &Connection,
    call_id: &str,
    user_id: &str,
    revision: i64,
    now: i64,
) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO push_queue (device_id, topic, id, mark, due_ms)
         SELECT p.device_id, 'call', ?1, ?3, ?4
         FROM push_devices p JOIN devices d ON d.id = p.device_id WHERE d.user_id = ?2
         ON CONFLICT (device_id, topic, id) DO UPDATE SET
             mark = excluded.mark, due_ms = excluded.due_ms, tries = 0",
    )?
    .execute(params![call_id, user_id, revision, now])?;
    Ok(())
}
