//! A call of the Oracle, on its socket (`GET /oracle/v2`).
//!
//! The rules of a call are the kernel's: the conversation between a phone and a voice
//! ([`clarp_kernel::oracle::conversation`]), the routing of what the user asked
//! ([`clarp_kernel::oracle::routing`]), the memory of the thread a call belongs to
//! ([`clarp_kernel::oracle::threads`]) and the tools of the fleet
//! ([`clarp_kernel::oracle::tools`]). Here is what a Host adds: who may open the socket and
//! how, one call a phone at a time, the voice and the router reached with the owner's key,
//! and one task that owns the conversation of a call and stands between its phone and its
//! voice. What takes time beside the talk (the router's thinking, a tool at work, a file
//! being written) is done apart and comes back to that task as something that happened, so
//! that sound goes both ways all the while.
//!
//! The voice is a provider's, reached over a socket of its own; the router is a provider's,
//! asked over the web. In a test both are stand-ins on this machine. The socket answers as
//! the Python Host's does (`oracle_live_stable.serve`).

#[cfg(test)]
mod contact_tests;
mod input;
mod pcm;
mod session;
mod tail;
pub(super) mod webrtc;

use session::carried;
pub(super) use session::routes;
pub(crate) use session::zone_of_this_machine;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use clarp_kernel::oracle::conversation::{
    Begin, Conversation, Hook, Ids, Now, Phoned, Strategy, Thread, Waiting, Wire,
};
use clarp_kernel::oracle::delegations::Delegation;
use clarp_kernel::oracle::handoffs::{self as handoff_rules, ToCall};
use clarp_kernel::oracle::routing::{self, Fed, Route, Step};
use clarp_kernel::oracle::threads::{self, Excerpt, Opened, Opening};
use clarp_kernel::oracle::voice::{self, Beginning};
use clarp_kernel::oracle::{self as rules, CONTACT_KEY, attention, phone};
use clarp_kernel::python;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use super::memory::with_memory;
use super::upstream::{Dial, Upstream};
use super::{agents, delegations, handoffs, port, router, tools};
use crate::calls::caller;
use crate::edge::{App, Principal};
use crate::fleet::{Directory, Member};
use crate::ids;
use crate::library;
use crate::line::{self, ENDED_WELL, Heard, Line, Socket, Told};
use crate::owner::{self, OwnerFile};

/// What names the file of a vocabulary the owner prepared for the Oracle's contact: this
/// variable of the Host's environment, else the owner's own file
/// (`[openai] oracle_voice_context_file`).
const VOCABULARY_FILE: &str = "CLARP_ORACLE_VOICE_CONTEXT_FILE";
/// How long a call that a phone still has is given to end, when the phone opens another. A
/// call whose session is kept waits up to 8 s for the provider to finish it, then up to 5 s
/// for the ways out to close.
const TAKES_OVER_WITHIN: Duration = Duration::from_secs(14);
/// How long a phone may say nothing: it streams its microphone, and asks whether the Host
/// is there while that is paused.
const PHONE_IDLE: Duration = Duration::from_secs(30);
/// How often time is told to pass in a call.
const TICK: Duration = Duration::from_millis(250);
/// How long the voice is given to say that it took the end of the call.
const VOICE_ENDS_WITHIN: Duration = Duration::from_secs(2);
const HANDOFF_FILES: &str = "oracle-handoffs";
/// Why there is no call with an agent behind the voice.
const MIND_NEEDS_THE_VOICE: &str = "This call needs OpenAI GPT-Live 1.2 as the Oracle's voice";
const MIND_KEEPS_OFF_THE_CLOUD: &str = "This agent's words stay off cloud voices";

// ---- one call a phone ------------------------------------------------------------------

/// A call that is open: the way to tell it to stop once its session runs, and whether it
/// is ending.
#[derive(Default)]
struct Open {
    stop: Option<mpsc::UnboundedSender<()>>,
    closing: bool,
}

/// The calls of the Oracle that are open, by the phone each is of. A phone has one voice at
/// a time, whatever it speaks with ([`crate::calls`] keeps whose voices are taken).
#[derive(Default)]
pub struct Calls {
    open: Mutex<HashMap<String, Open>>,
    freed: Notify,
    gemini_failed: Mutex<Option<Instant>>,
    webrtc: webrtc::Attempts,
    tickets: webrtc::Tickets,
}

impl Calls {
    /// Whether the second voice may be tried: it did not fail within the hold.
    pub(super) fn healthy(&self, hold: Duration) -> bool {
        let failed = self
            .gemini_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hold = hold.as_secs_f64();
        failed
            .is_none_or(|at| rules::gemini::healthy_for(at.elapsed().as_secs_f64(), Some(0.), hold))
    }
    pub(super) fn health(&self, well: bool) {
        *self
            .gemini_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = (!well).then(Instant::now);
    }
    fn open(&self) -> MutexGuard<'_, HashMap<String, Open>> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A phone takes the voice of a call. One phone runs one client, so a call it still has
    /// is stale: a dead path, an app that was put away. That call is told to stop and waited
    /// for, for a while; one that is ending is only waited for. A voice that another kind of
    /// call has, or a call that is not under way yet, is left alone. `None`: the phone has a
    /// voice. Whoever is given the claim lets go of it ([`Claimed`]).
    async fn claim(&self, app: &App, principal: &str) -> Option<Claimed> {
        let deadline = Instant::now() + TAKES_OVER_WITHIN;
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if app.calls.claim_voice(app, principal).await {
                self.open().insert(principal.to_string(), Open::default());
                return Some(Claimed {
                    app: app.clone(),
                    principal: principal.to_string(),
                });
            }
            match self.open().get_mut(principal) {
                Some(held) if held.closing => {}
                Some(held) => {
                    held.stop.as_ref()?.send(()).ok();
                }
                None => return None,
            }
            tokio::time::timeout_at(deadline, freed).await.ok()?;
        }
    }

    /// The session of a call runs: from now on a later call of the phone can end it.
    fn runs(&self, principal: &str, stop: mpsc::UnboundedSender<()>) {
        if let Some(held) = self.open().get_mut(principal) {
            held.stop = Some(stop);
        }
    }

    /// The call is ending by itself: a later call of the phone waits for it, and does not
    /// tell it to stop.
    fn closing(&self, principal: &str) {
        if let Some(held) = self.open().get_mut(principal) {
            held.closing = true;
        }
    }
}

/// A phone's claim on the voice of a call: let go of when the request is done with, however
/// that comes about, also where no socket was opened for it. From that moment the call is
/// ending, and a later call of the phone waits for the voice to be free.
struct Claimed {
    app: App,
    principal: String,
}

async fn release_voice(app: App, principal: String) {
    app.oracle.calls.open().remove(&principal);
    app.calls.release_voice(&principal).await;
    app.oracle.calls.freed.notify_waiters();
}

impl Claimed {
    async fn release(mut self) {
        let principal = std::mem::take(&mut self.principal);
        self.app.oracle.calls.closing(&principal);
        release_voice(self.app.clone(), principal).await;
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        if !self.principal.is_empty() {
            let (app, principal) = (self.app.clone(), std::mem::take(&mut self.principal));
            app.oracle.calls.closing(&principal);
            tokio::spawn(release_voice(app, principal));
        }
    }
}

// ---- what a phone asks a call with -----------------------------------------------------

/// What a phone asked its call with, as the Host takes it.
#[derive(Clone)]
struct Asked {
    transcription_language: Option<String>,
    strategy: Strategy,
    /// The Oracle's contact for this call, where there is one.
    contact: String,
    /// A selected direct session belongs to this agent for the whole call.
    /// Operator tools and the anonymous primary keep their own resolution rules.
    direct_agent_id: Option<String>,
    thread_id: Option<String>,
    fresh: bool,
    /// Its phone takes handoffs: the call can be put through to an agent.
    handoff: bool,
    /// The handoff this call is the way back of, when it is one.
    handoff_id: String,
    /// What the owner prepared of names and words for this call's contact, where a file of
    /// it is named: what the voice is told them from.
    vocabulary: Option<Value>,
}

/// As much of a file as may be read of it: its bytes, of which there are one more than
/// `most` where the file is larger. `None`: there is no such file to read.
fn read_at_most(path: &std::path::Path, most: u64) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut held = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(most + 1).read_to_end(&mut held).ok()?;
    Some(held)
}

/// The text a vocabulary was taken from, at the path its file names it by: its bytes, or
/// nothing where the path is not whole, names no file, or names one too large to be such a
/// text.
fn bound_text(path: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(path);
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    let held = read_at_most(path, voice::VOCABULARY_TEXT_MOST)?;
    (held.len() as u64 <= voice::VOCABULARY_TEXT_MOST).then_some(held)
}

/// The vocabulary the owner prepared for the contact of a call, read now: nothing where no
/// file of one is named. `Err`: why there is no call, in the words a phone is told: a file
/// that is named and is not as it must be for this contact refuses the call.
async fn vocabulary(app: &App, contact: &str) -> Result<Option<Value>, String> {
    let owners = OwnerFile::new(app.config.speech_keys.clone());
    let contact = contact.to_string();
    let read = move || {
        let named = std::env::var(VOCABULARY_FILE).ok();
        let named = named.filter(|path| !path.is_empty()).or_else(|| {
            let file = owners.read()?;
            owner::text_at(&file, &["openai", "oracle_voice_context_file"])
        });
        let Some(path) = named else {
            return Ok(None);
        };
        let most = voice::VOCABULARY_FILE_MOST as u64;
        let Some(file) = read_at_most(std::path::Path::new(&path), most) else {
            return Err(voice::NO_VOCABULARY.to_string());
        };
        voice::prepared(&contact, &file, bound_text).map(Some)
    };
    let read = tokio::task::spawn_blocking(read).await;
    read.unwrap_or_else(|_| Err(voice::NO_VOCABULARY.to_string()))
}

fn contact_for_call<'a>(
    directory: &'a Directory,
    strategy: Strategy,
    requested: &str,
) -> Result<Option<&'a Member>, &'static str> {
    let requested = python::strip(requested);
    if strategy != Strategy::Operator {
        let kept = python::strip(directory.setting(CONTACT_KEY).unwrap_or_default());
        // A phone can override the choice with another exact session. Echoing
        // the saved session is not a new choice of whoever now has that name.
        if !requested.is_empty() && requested != kept {
            let member = tools::live_contact(directory, requested).ok_or(rules::NO_SUCH_CONTACT)?;
            return Ok(Some(member.as_ref()));
        }
        let member = port::saved_contact(directory).map_err(|_| rules::NO_SUCH_CONTACT)?;
        if member.is_some_and(|member| member.record.session != kept) {
            return Err(rules::NO_SUCH_CONTACT);
        }
        return Ok(member);
    }

    // The operator prefers the Host's choice and still accepts a phone's
    // unambiguous alias when there is none. Only GET consumes a stale choice.
    let saved = port::saved_contact(directory);
    if let Ok(Some(member)) = saved {
        return Ok(Some(member));
    }
    let (session, _) = rules::contact_of_a_call("", &json!(requested), &agents(directory));
    if let Err(stale) = saved
        && (session == stale
            || python::casefold(requested) == python::casefold(stale)
            || (session.is_empty() && tools::live_contact(directory, stale).is_some()))
    {
        return Err(threads::OTHER_CONTACT);
    }
    Ok(tools::live_contact(directory, &session).map(|member| member.as_ref()))
}

impl Asked {
    fn contact_changed(&self) -> &'static str {
        match self.strategy {
            Strategy::DirectContact | Strategy::AgentMind => rules::NO_SUCH_CONTACT,
            Strategy::Operator => threads::OTHER_CONTACT,
        }
    }

    /// Both strategies open the thread for the selected agent. Only direct
    /// calls restrict every tool invocation to that agent.
    async fn read(
        app: &App,
        query: &[(String, String)],
        managed: bool,
    ) -> Result<(Self, Option<String>), String> {
        let identity = clarp_oracle::parse_call_identity_query(query)?;
        let strategy = match identity.strategy_name.as_deref() {
            None => Strategy::Operator,
            Some(one) => {
                Strategy::named(Some(one)).ok_or("Unsupported Oracle delegation strategy")?
            }
        };
        // The central profile delegates to the primary contact. It has no
        // personal operator credential. Announce the effective mode to the phone.
        if managed && strategy == Strategy::AgentMind {
            return Err(MIND_NEEDS_THE_VOICE.into());
        }
        let strategy = if managed {
            Strategy::DirectContact
        } else {
            strategy
        };
        let (contact, agent_id) = {
            let directory = app.fleet.directory();
            match contact_for_call(&directory, strategy, &identity.oracle_session)? {
                // What the agent writes goes to the voice's provider.
                Some(member)
                    if strategy == Strategy::AgentMind && !tools::permits_transcript(member) =>
                {
                    return Err(MIND_KEEPS_OFF_THE_CLOUD.into());
                }
                // The agent is in the call itself: it has to be one the user has.
                None if strategy == Strategy::AgentMind => {
                    return Err(rules::NO_SUCH_CONTACT.into());
                }
                Some(member) => (
                    member.record.session.clone(),
                    Some(member.record.agent_id.clone()),
                ),
                None => (rules::INTERNAL_PRIMARY_SESSION.to_string(), None),
            }
        };
        let direct_agent_id = match strategy {
            Strategy::DirectContact | Strategy::AgentMind => agent_id.clone(),
            Strategy::Operator => None,
        };
        // What the owner prepared for this contact is read before anything else is asked
        // of the call: a file that is not as it must be is told first.
        let vocabulary = vocabulary(app, &contact).await?;
        let options = clarp_oracle::parse_call_options_query(query, phone::handoff_id)?;
        let asked = Self {
            transcription_language: options.transcription_language,
            strategy,
            contact,
            direct_agent_id,
            thread_id: options.thread_id,
            fresh: options.fresh,
            handoff: options.handoff,
            handoff_id: options.handoff_id,
            vocabulary,
        };
        Ok((asked, agent_id))
    }
}

/// `GET /oracle/v2`: the socket of a call of the Oracle. A phone with all rights opens it,
/// one call at a time; the thread the call goes on in is taken and the voice is reached
/// before the socket is opened, so that a call that cannot be is refused in plain words.
async fn socket(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<Vec<(String, String)>>,
    headers: axum::http::HeaderMap,
    socket: Socket,
) -> Response {
    if !socket.asked() {
        return line::refused(StatusCode::UPGRADE_REQUIRED, "WebSocket upgrade required");
    }
    let Ok(owner) = caller(&principal) else {
        let words = "Oracle v2 requires full-device authentication";
        return line::refused(StatusCode::UNAUTHORIZED, words);
    };
    let (choice, access) = super::voice_plan(&app, &app.fleet.directory());
    if choice["selected"] == "muse" && choice["provider"] != "muse" {
        return line::refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Muse Realtime Voice unavailable on this computer",
        );
    }
    let dial = match access.selected(&choice) {
        Err(()) => return line::refused(StatusCode::FORBIDDEN, "Cloud voice unavailable"),
        Ok(Some(lease)) => Dial::Managed(lease),
        Ok(None) => {
            let Some(key) = app.ears.key("openai") else {
                let words = "Oracle v2 needs an OpenAI key on this Host";
                return line::refused(StatusCode::SERVICE_UNAVAILABLE, words);
            };
            Dial::Personal { key, choice }
        }
    };
    let managed = matches!(dial, Dial::Managed(_));
    let live = matches!(&dial, Dial::Personal { choice, .. } if webrtc::selected(choice));
    let (asked, agent_id) = match Asked::read(&app, &query, managed).await {
        Ok((asked, _)) if asked.strategy == Strategy::AgentMind && !live => {
            return line::refused(StatusCode::BAD_REQUEST, MIND_NEEDS_THE_VOICE);
        }
        Ok(asked) => asked,
        Err(why) => return line::refused(StatusCode::BAD_REQUEST, &why),
    };
    // Reading the vocabulary can wait. Recheck before ending the phone's
    // previous call and apply the managed policy to the same agent.
    if let Some(id) = agent_id.as_deref() {
        let Some(member) = tools::pinned_contact(&app, &asked.contact, id) else {
            return line::refused(StatusCode::BAD_REQUEST, asked.contact_changed());
        };
        if managed && !member.record.speaks_to_cloud() {
            return line::refused(
                StatusCode::FORBIDDEN,
                "Cloud speech disabled for this contact",
            );
        }
    }
    let Some(claimed) = app.oracle.calls.claim(&app, &owner).await else {
        return line::refused(StatusCode::CONFLICT, "An Oracle session is already active");
    };
    // The name of this connection: the thread of the call is its own under it.
    let token = ids::hex(16);
    let key = dial.router_key();
    let reached = reached(&app, (&owner, &token), &asked, agent_id.as_deref(), dial).await;
    let (thread_id, voice) = match reached {
        Ok(reached) => reached,
        Err((status, why)) => return line::refused(status, why),
    };
    // Taking over a call and reaching the voice can both wait. Do not
    // announce a selection that changed hands while the socket opened.
    if let Some(id) = agent_id.as_deref()
        && tools::pinned_contact(&app, &asked.contact, id).is_none()
    {
        return line::refused(StatusCode::BAD_REQUEST, asked.contact_changed());
    }
    let call = Call {
        binary_audio: pcm::requested(&headers),
        by_a_tool: ByATool::of(principal.may_be_an_agent(&app, &headers)),
        owner,
        token,
        thread_id,
        key,
        asked,
    };
    socket.open(move |line| async move {
        carried(&app, line, voice, call).await;
        drop(claimed);
    })
}

/// The thread a call goes on in is taken for its connection, and its voice is reached.
/// `Err`: what the phone is answered instead of a call, and in which words.
async fn reached(
    app: &App,
    (owner, token): (&str, &str),
    asked: &Asked,
    agent_id: Option<&str>,
    dial: Dial,
) -> Result<(String, Upstream), (StatusCode, &'static str)> {
    let thread_id = open_thread(app, (owner, token), asked, agent_id).await?;
    let voice = Upstream::open(
        app,
        dial,
        asked.strategy == Strategy::DirectContact,
        asked.transcription_language.as_deref(),
    )
    .await
    .ok_or((StatusCode::BAD_GATEWAY, "Oracle v2 upstream unavailable"))?;
    ensure_primary(app, asked).await?;
    Ok((thread_id, voice))
}

async fn open_thread(
    app: &App,
    (owner, token): (&str, &str),
    asked: &Asked,
    agent_id: Option<&str>,
) -> Result<String, (StatusCode, &'static str)> {
    let new_id = format!("oracle-{}", ids::hex(16));
    resolve_thread(app, (owner, token), asked, agent_id, Some(&new_id))
        .await
        .map(|thread| thread.unwrap_or(new_id))
}

async fn resolve_thread(
    app: &App,
    (owner, token): (&str, &str),
    asked: &Asked,
    agent_id: Option<&str>,
    new_id: Option<&str>,
) -> Result<Option<String>, (StatusCode, &'static str)> {
    let now_ms = app.clock.now_ms();
    let opened = with_memory(app, |memory| {
        let opening = Opening {
            owner,
            contact: &asked.contact,
            thread_id: asked.thread_id.as_deref(),
            connection: token,
            fresh: asked.fresh,
            new_id: new_id.unwrap_or_default(),
        };
        let mut contact = threads::ContactIdentity::default();
        if let Some(id) = agent_id {
            let directory = app.fleet.directory();
            if tools::live_contact(&directory, &asked.contact)
                .is_none_or(|member| member.record.agent_id != id)
            {
                return Err(asked.contact_changed());
            }
            contact = threads::ContactIdentity {
                agent_id: id,
                session_reused: port::session_reused(&directory, &asked.contact),
                selected: directory.setting(CONTACT_KEY) == Some(asked.contact.as_str())
                    && directory.setting(rules::CONTACT_AGENT_KEY) == Some(id),
            };
        }
        if new_id.is_some() {
            memory.open_for_agent(&opening, now_ms, contact).map(Some)
        } else {
            memory.preview(&opening, contact)
        }
    });
    match opened.await {
        Ok(Ok(thread_id)) => Ok(thread_id),
        Ok(Err(why)) => Err((StatusCode::BAD_REQUEST, why)),
        Err(_) => Err((StatusCode::BAD_GATEWAY, "Oracle v2 upstream unavailable")),
    }
}

async fn ensure_primary(app: &App, asked: &Asked) -> Result<(), (StatusCode, &'static str)> {
    if asked.contact == rules::INTERNAL_PRIMARY_SESSION
        && super::ensure_internal_primary(app).await.is_err()
    {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Oracle primary agent unavailable",
        ));
    }
    Ok(())
}

// ---- the session of a call -------------------------------------------------------------

/// Whether an agent's tool has a part in a call: it opened it, or wrote something into it. What
/// is said in such a call is not taken for the word of its user.
#[derive(Clone, Default)]
struct ByATool(Arc<AtomicBool>);

impl ByATool {
    fn of(by_a_tool: bool) -> Self {
        Self(Arc::new(AtomicBool::new(by_a_tool)))
    }

    /// Once it has a part, it keeps that.
    fn has_a_part(&self, by_a_tool: bool) {
        self.0.fetch_or(by_a_tool, Ordering::Relaxed);
    }

    fn is_so(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// What a call is: whose, on which connection, in which thread, and what it was asked with.
struct Call {
    binary_audio: bool,
    by_a_tool: ByATool,
    owner: String,
    token: String,
    thread_id: String,
    key: Option<String>,
    asked: Asked,
}

/// What a conversation tells the two sides of its call, in its order.
#[derive(Default)]
struct Said(Vec<Output>);
enum Output {
    Voice(Value),
    Phone(Value),
    Hook(Hook),
}

impl Wire for Said {
    fn hook(&mut self, hook: Hook) {
        self.0.push(Output::Hook(hook));
    }
    fn voice(&mut self, said: Value) {
        self.0.push(Output::Voice(said));
    }

    fn phone(&mut self, said: Value) {
        self.0.push(Output::Phone(said));
    }
}

/// Something that was done apart from the talk, for the routing that waits for it.
enum Came {
    /// The user may have been quiet for long enough.
    Quiet,
    /// The agents of the router's roster and the delegations of the call, once the user was
    /// quiet.
    Looked {
        roster: Value,
        contact_there: bool,
        rows: Vec<Delegation>,
    },
    /// What the router answered, with the delegations of the call; nothing where it did not.
    Answer(Option<(Value, Vec<Delegation>)>),
    /// Where the file of where a request came from was written; nothing where it was not.
    Written(Option<String>),
    /// What came of a tool.
    Done(tools::Done),
    /// The receipt of an action that was written down, with the delegations of the call.
    Recorded(Value, Vec<Delegation>),
    /// The agent behind the voice has the user's words, or why it does not.
    Asked(Result<(), String>),
}

/// How a call ended.
enum Ending {
    /// The phone went away; or the thread of the call is another call's now.
    Left,
    /// The voice ended it, or went away.
    VoiceGone,
    /// A later call of the same phone took its place: the voice is let go without a word.
    Replaced,
}
