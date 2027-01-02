//! Calls between the two people of a direct chat. The organization keeps what
//! becomes of a call; its sound and pictures go another way, which a
//! [`WayIn`] opens.

use std::fmt;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::chat_key::UserId;
use crate::json::{Object, array, boolean, integer, object, string};

use super::dms::RoomId;
use super::http::encode_segment;
use super::members::some;
use super::parse::opt_string;
use super::{OrgApiBuilder, OrgApiRequest, keeps_secrets};

/// Like a [`RoomId`], it has no way to become text outside this crate.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CallId(Arc<str>);

impl CallId {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self(text.into()))
    }

    fn path(&self, rest: &str) -> String {
        format!("/v1/calls/{}{rest}", encode_segment(&self.0))
    }

    /// For a note of this computer's own.
    pub fn saved(&self) -> Value {
        json!({"call": &*self.0})
    }

    pub fn restore(saved: &Value) -> Option<Self> {
        Self::new(saved.get("call")?.as_str()?)
    }
}

impl fmt::Debug for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CallId(#{})", &super::sha256_hex(self.0.as_bytes())[..8])
    }
}

/// A call as the organization has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub id: CallId,
    pub room: RoomId,
    pub video: bool,
    pub state: CallState,
    pub end: Option<CallEnd>,
    /// It is to ring here: this person is called, and wants to hear it.
    pub rings: bool,
    pub caller: UserId,
    pub callee: UserId,
    pub created_ms: i64,
    /// When it stops ringing by itself.
    pub expires_ms: i64,
    pub answered_ms: Option<i64>,
    pub active_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    pub people: Vec<CallPerson>,
    pub transcript: CallTranscript,
    /// One that is lower than what was seen is old.
    pub revision: i64,
    said: AsSaid,
}

/// The answer itself, to keep it. It names people, so no log has it.
#[derive(Clone, PartialEq, Eq)]
struct AsSaid(Object);

impl fmt::Debug for AsSaid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("..")
    }
}

impl Call {
    /// For what this computer keeps. None while it goes on.
    pub fn saved(&self) -> Option<Value> {
        self.state.is_over().then(|| Value::Object(self.said.0.clone()))
    }

    pub fn restore(saved: &Value) -> Option<Self> {
        read_call(saved.as_object()?).filter(|call| call.state.is_over())
    }

    /// It is over, and what was recorded of it has not become text yet. Until
    /// then either of the two can delete it, whatever it waits for.
    pub fn waits_for_text(&self) -> bool {
        self.state.is_over() && self.transcript.state == TranscriptState::Processing
    }

    /// The agent of the caller that asked their app to call, where it was not
    /// the caller's own idea.
    pub fn asked_by(&self) -> Option<&str> {
        self.said.0.get("started_by_agent")?.as_str().filter(|name| !name.is_empty())
    }

    pub fn person(&self, user: &UserId) -> Option<&CallPerson> {
        self.people.iter().find(|one| one.user == *user)
    }

    /// Whom `me` talks with.
    pub fn other(&self, me: &UserId) -> &UserId {
        if self.caller == *me { &self.callee } else { &self.caller }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Ringing,
    /// Answered, and not both are in yet.
    Connecting,
    Active,
    Declined,
    /// The caller gave up while it rang.
    Cancelled,
    /// Nobody answered in time.
    Missed,
    Ended,
    Failed,
}

impl CallState {
    /// Nothing for a word that a later server has.
    fn read(word: &str) -> Option<Self> {
        Some(match word {
            "ringing" => Self::Ringing,
            "connecting" => Self::Connecting,
            "active" => Self::Active,
            "declined" => Self::Declined,
            "cancelled" => Self::Cancelled,
            "missed" => Self::Missed,
            "ended" => Self::Ended,
            "failed" => Self::Failed,
            _ => return None,
        })
    }

    pub fn is_over(self) -> bool {
        !matches!(self, Self::Ringing | Self::Connecting | Self::Active)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallEnd {
    HangUp,
    ConnectionLost,
    /// Somebody else entered under the name of one of the two.
    Security,
    PersonRemoved,
    /// The two never heard each other.
    NoMedia,
    ServerLost,
    Other,
}

impl CallEnd {
    fn read(word: &str) -> Self {
        match word {
            "hangup" => Self::HangUp,
            "connection_lost" => Self::ConnectionLost,
            "security" => Self::Security,
            "person_removed" => Self::PersonRemoved,
            "no_media" => Self::NoMedia,
            "server_lost" => Self::ServerLost,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CallPerson {
    pub user: UserId,
    pub name: String,
    pub connected: bool,
    /// They have been in the call, if only for a while.
    pub was_in: bool,
    /// What they said to this call being written down.
    pub consent: CallConsent,
    /// Their device says that it shows that the call is written down.
    pub sign_shown: bool,
}

/// Without who they are: this ends up in messages.
impl fmt::Debug for CallPerson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallPerson").field("user", &self.user).field("connected", &self.connected).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallConsent {
    /// Also for whatever is no clear answer.
    Unasked,
    Yes,
    No,
    /// They said yes before, and stopped it.
    Withdrawn,
}

impl CallConsent {
    fn read(word: &str) -> Self {
        match word {
            "yes" => Self::Yes,
            "no" => Self::No,
            "withdrawn" => Self::Withdrawn,
            _ => Self::Unasked,
        }
    }
}

/// Whether a call is written down, and what becomes of that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallTranscript {
    pub state: TranscriptState,
    pub why: Option<TranscriptWhy>,
    /// The artifact that has it once it is there.
    pub artifact: Option<String>,
    /// False where the organization has nothing to write a call down with, or
    /// does not want it.
    pub available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptState {
    /// Also for a word that this app does not know: it shows no sign for it,
    /// and so confirms none.
    Off,
    /// Both agreed, and nothing is written down yet.
    Waiting,
    Recording,
    /// The call is over and the rest is being written.
    Processing,
    Ready,
    /// Ready, with holes in it.
    Partial,
    Failed,
    Deleted,
}

impl TranscriptState {
    fn read(word: &str) -> Self {
        match word {
            "waiting" => Self::Waiting,
            "recording" => Self::Recording,
            "processing" => Self::Processing,
            "ready" => Self::Ready,
            "partial" => Self::Partial,
            "failed" => Self::Failed,
            "deleted" => Self::Deleted,
            _ => Self::Off,
        }
    }

    /// Whether the sign has to be seen: while it runs, and already while it
    /// waits for the sign.
    pub fn wants_sign(self) -> bool {
        matches!(self, Self::Waiting | Self::Recording)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptWhy {
    Declined,
    Withdrawn,
    SignNotShown,
    Unavailable,
    WaitingForSign,
    WaitingForScribe,
    WaitingForTranscriber,
    TranscriberUnavailable,
    RecordingLost,
}

impl TranscriptWhy {
    fn read(word: &str) -> Option<Self> {
        Some(match word {
            "declined" => Self::Declined,
            "withdrawn" => Self::Withdrawn,
            "sign_not_shown" => Self::SignNotShown,
            "unavailable" => Self::Unavailable,
            "waiting_for_sign" => Self::WaitingForSign,
            "waiting_for_scribe" => Self::WaitingForScribe,
            "waiting_for_transcriber" => Self::WaitingForTranscriber,
            "transcriber_unavailable" => Self::TranscriberUnavailable,
            "recording_lost" => Self::RecordingLost,
            _ => return None,
        })
    }
}

/// The kind of media server that this app can enter.
const PROVIDER: &str = "livekit";

/// What lets this device into a call's sound and pictures, for a minute. It is
/// never saved, and no message tells it.
#[derive(Clone, PartialEq, Eq)]
pub struct WayIn {
    url: String,
    token: String,
    pub expires_ms: i64,
}

impl WayIn {
    /// For the media library alone.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// For the media library alone.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// For the process that has the media library, which reads it with
    /// [`parse_way_in`].
    pub fn to_json(&self) -> Value {
        json!({"provider": PROVIDER, "url": self.url, "token": self.token, "expires_at": self.expires_ms})
    }
}

impl fmt::Debug for WayIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WayIn(..)")
    }
}

/// What the organization says to whoever starts, answers or enters a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallAnswer {
    pub call: Call,
    pub way_in: Option<WayIn>,
    /// The other person called at the same moment. This is their call, and it
    /// is answered.
    pub crossed: bool,
}

/// Something about a call changed. What exactly has to be asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallNews {
    pub room: RoomId,
    pub call: CallId,
    /// Nothing for a word that a later server has.
    pub state: Option<CallState>,
    pub video: bool,
    pub caller: UserId,
    pub expires_ms: i64,
    pub transcript: TranscriptState,
    pub revision: i64,
}

/// Newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallPage {
    pub calls: Vec<Call>,
    /// What to ask for the calls before these with.
    pub next: Option<i64>,
}

/// An answer given within one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InCall {
    Yes,
    No,
    Withdrawn,
}

/// What a person answered once, for all their calls in the organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Always,
    /// They want to be asked in each call.
    Ask,
    Off,
}

impl Standing {
    fn word(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandingAnswer {
    /// Nothing until they answered the current text. That counts as no.
    pub answer: Option<Standing>,
    /// The text that is to be shown with the question.
    pub text: i64,
    /// The organization has something to write calls down with, and wants it.
    pub available: bool,
    /// It asks them nothing, for guests call nobody.
    pub guest: bool,
}

/// What was said in a call.
#[derive(Clone, PartialEq, Eq)]
pub struct Transcript {
    pub call: CallId,
    pub started_ms: i64,
    pub duration_ms: i64,
    pub speakers: Vec<(UserId, String)>,
    pub said: Vec<Said>,
    pub gaps: Vec<Gap>,
}

impl Transcript {
    pub fn name(&self, speaker: &UserId) -> Option<&str> {
        self.speakers.iter().find(|(user, _)| user == speaker).map(|(_, name)| name.as_str())
    }
}

/// Without what was said, and by whom.
impl fmt::Debug for Transcript {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transcript").field("call", &self.call).field("said", &self.said.len()).finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Said {
    pub speaker: UserId,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// A time of which nothing was written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub start_ms: i64,
    pub end_ms: i64,
}

// ---- answers

fn time(obj: &Object, key: &str) -> Option<i64> {
    obj.get(key).and_then(Value::as_i64)
}

fn read_call(obj: &Object) -> Option<Call> {
    let transcription = object(obj, "transcription");
    Some(Call {
        id: CallId::new(&string(obj, "call_id"))?,
        room: RoomId::new(&string(obj, "room_id"))?,
        video: string(obj, "media") == "video",
        state: CallState::read(&string(obj, "state"))?,
        end: opt_string(obj, "end_reason").map(|word| CallEnd::read(&word)),
        rings: boolean(obj, "ring"),
        caller: UserId::new(&string(obj, "caller_user_id"))?,
        callee: UserId::new(&string(obj, "callee_user_id"))?,
        created_ms: integer(obj, "created_at"),
        expires_ms: integer(obj, "expires_at"),
        answered_ms: time(obj, "answered_at"),
        active_ms: time(obj, "active_at"),
        ended_ms: time(obj, "ended_at"),
        people: array(obj, "people").iter().filter_map(|one| person(one.as_object()?)).collect(),
        transcript: CallTranscript {
            state: TranscriptState::read(&string(obj, "transcript_state")),
            why: TranscriptWhy::read(&string(obj, "transcript_detail")),
            artifact: opt_string(obj, "transcript_artifact_id"),
            available: boolean(&transcription, "available"),
        },
        revision: integer(obj, "revision"),
        said: AsSaid(obj.clone()),
    })
}

fn person(obj: &Object) -> Option<CallPerson> {
    Some(CallPerson {
        user: UserId::new(&string(obj, "user_id"))?,
        name: string(obj, "display_name"),
        connected: boolean(obj, "connected"),
        was_in: time(obj, "joined_at").is_some(),
        consent: CallConsent::read(&string(obj, "consent")),
        sign_shown: boolean(obj, "sign_shown"),
    })
}

/// The call in an answer about one.
pub fn parse_call(obj: &Object) -> Option<Call> {
    read_call(&object(obj, "call"))
}

/// Nothing for another kind of media server than this app can enter, and
/// nothing where somebody on the way could read along.
pub fn parse_way_in(join: &Object) -> Option<WayIn> {
    let way_in = WayIn { url: opt_string(join, "url")?, token: opt_string(join, "token")?, expires_ms: integer(join, "expires_at") };
    let address = way_in.url.strip_prefix("ws").map(|rest| format!("http{rest}"))?;
    (string(join, "provider") == PROVIDER && keeps_secrets(&address)).then_some(way_in)
}

pub fn parse_call_answer(obj: &Object) -> Option<CallAnswer> {
    Some(CallAnswer { call: parse_call(obj)?, way_in: parse_way_in(&object(obj, "join")), crossed: boolean(obj, "crossed") })
}

/// An event about a call, or the call that a list of chats says is going on.
pub(super) fn call_news(obj: &Object) -> Option<CallNews> {
    Some(CallNews {
        room: RoomId::new(&string(obj, "room_id"))?,
        call: CallId::new(&string(obj, "call_id"))?,
        state: CallState::read(&string(obj, "state")),
        video: string(obj, "media") == "video",
        caller: UserId::new(&string(obj, "caller_user_id"))?,
        expires_ms: integer(obj, "expires_at"),
        transcript: TranscriptState::read(&string(obj, "transcript_state")),
        revision: integer(obj, "revision"),
    })
}

pub fn parse_calls(obj: &Object) -> CallPage {
    CallPage {
        calls: array(obj, "calls").iter().filter_map(|row| read_call(row.as_object()?)).collect(),
        next: time(obj, "next_before"),
    }
}

pub fn parse_standing(obj: &Object) -> Option<StandingAnswer> {
    let text = time(obj, "current_text_version")?;
    let answer = match string(obj, "answer").as_str() {
        "always" => Some(Standing::Always),
        "ask" => Some(Standing::Ask),
        "off" => Some(Standing::Off),
        _ => None,
    };
    Some(StandingAnswer {
        // A yes is to the words that were read. A no needs none.
        answer: answer.filter(|answer| *answer == Standing::Off || time(obj, "text_version") == Some(text)),
        text,
        available: boolean(obj, "available"),
        guest: string(obj, "reason") == "not_for_guests",
    })
}

pub fn parse_transcript(obj: &Object) -> Option<Transcript> {
    if string(obj, "schema") != "pod.call-transcript/1" {
        return None;
    }
    let rows = |key: &str| array(obj, key).into_iter().filter_map(|row| row.as_object().cloned()).collect::<Vec<_>>();
    Some(Transcript {
        call: CallId::new(&string(obj, "call_id"))?,
        started_ms: integer(obj, "started_at"),
        duration_ms: integer(obj, "duration_ms"),
        speakers: rows("speakers").iter().filter_map(|one| Some((UserId::new(&string(one, "user_id"))?, string(one, "display_name")))).collect(),
        said: rows("segments").iter().filter_map(|one| Some(Said {
            speaker: UserId::new(&string(one, "speaker"))?,
            start_ms: integer(one, "start_ms"),
            end_ms: integer(one, "end_ms"),
            text: string(one, "text"),
        })).collect(),
        gaps: rows("gaps").iter().map(|one| Gap { start_ms: integer(one, "start_ms"), end_ms: integer(one, "end_ms") }).collect(),
    })
}

// ---- requests

impl OrgApiBuilder {
    /// `nonce` makes asking again harmless: the organization answers with the
    /// call it already has. `agent`: this person's agent that asked for it,
    /// which both people are told.
    pub fn start_call(&self, room: &RoomId, video: bool, nonce: &str, agent: Option<&str>) -> OrgApiRequest {
        let mut body = json!({"media": if video { "video" } else { "audio" }, "client_nonce": nonce});
        if let Some(agent) = agent {
            body["started_by_agent"] = agent.into();
        }
        self.send("POST", &room.path("/calls"), Some(body))
    }

    pub fn answer_call(&self, call: &CallId) -> OrgApiRequest {
        self.send("POST", &call.path("/answer"), Some(json!({})))
    }

    pub fn decline_call(&self, call: &CallId) -> OrgApiRequest {
        self.send("POST", &call.path("/decline"), Some(json!({})))
    }

    /// Gives up one's own call while it rings.
    pub fn cancel_call(&self, call: &CallId) -> OrgApiRequest {
        self.send("POST", &call.path("/cancel"), Some(json!({})))
    }

    /// Hangs up. `replaced`: somebody entered under this person's name and put
    /// this device out, which the organization has to know.
    pub fn end_call(&self, call: &CallId, replaced: bool) -> OrgApiRequest {
        self.send("POST", &call.path("/end"), Some(if replaced { json!({"reason": "replaced"}) } else { json!({}) }))
    }

    /// A new way into the call that this device is in.
    pub fn join_call(&self, call: &CallId) -> OrgApiRequest {
        self.send("POST", &call.path("/join"), Some(json!({})))
    }

    pub fn call(&self, call: &CallId) -> OrgApiRequest {
        self.get(self.endpoint(&call.path("")))
    }

    pub fn calls(&self, room: &RoomId, before: Option<i64>, limit: usize) -> OrgApiRequest {
        let before = before.map(|at| at.to_string()).unwrap_or_default();
        self.get(self.endpoint_with_query(&room.path("/calls"), &[("before", before), ("limit", some(limit))]))
    }

    /// Only the person's own answer, and a yes only from the device that is in
    /// the call.
    pub fn consent(&self, call: &CallId, answer: InCall) -> OrgApiRequest {
        let word = match answer {
            InCall::Yes => "yes",
            InCall::No => "no",
            InCall::Withdrawn => "withdrawn",
        };
        self.send("POST", &call.path("/consent"), Some(json!({"answer": word})))
    }

    /// Whether this device shows, right now, that the call is written down.
    pub fn sign(&self, call: &CallId, shown: bool) -> OrgApiRequest {
        self.send("POST", &call.path("/sign"), Some(json!({"shown": shown})))
    }

    /// What this person answered once for all calls.
    pub fn standing(&self) -> OrgApiRequest {
        self.get(self.endpoint("/v1/me/transcription-consent"))
    }

    /// `text` is the version of the text that they really saw.
    pub fn answer_standing(&self, answer: Standing, text: i64) -> OrgApiRequest {
        self.send("PUT", "/v1/me/transcription-consent", Some(json!({"answer": answer.word(), "text_version": text})))
    }

    pub fn transcript(&self, call: &CallId) -> OrgApiRequest {
        self.get(self.endpoint(&call.path("/transcript")))
    }

    /// For both people, and for good.
    pub fn delete_transcript(&self, call: &CallId) -> OrgApiRequest {
        self.send("DELETE", &call.path("/transcript"), None)
    }
}
