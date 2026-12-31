//! A live browser, handed to its owner: an agent that drives a private browser meets a gate only a
//! person can pass (a CAPTCHA, an approval on a phone), and its owner takes the mouse for
//! a moment, from the chat, wherever they are.
//!
//! ```text
//!   the agent    POST /browser-handoffs                 names the VNC server its browser is shown on
//!   the Host     a `browser_handoff` card in the chat its user reads ([`shown_to_the_user`])
//!   the owner    GET  /browser-handoffs/<id>/ws         sees the browser and works it ([`stream`])
//!   the owner    POST /browser-handoffs/<id>/done       and says so, or /cancel
//!   the agent    is told, and goes on in the same browser with whatever the owner did in it
//! ```
//!
//! What holds, whoever asks:
//!
//! - The Host carries bytes to this machine's own loopback and nowhere else. The address is judged
//!   when it is given and again when it is dialled ([`Record::address`]): a record is a file.
//! - An agent opens a handoff and reads how it stands. Only the owner looks at the browser, works
//!   it, or says that they are done: they may be signed in there. The relay, where one is used, can
//!   read what it carries, so this is no way to hand over a password.
//! - An agent may cancel a handoff in its own name, where it may read the agent that opened it and
//!   no organization manages the Host. The record, the card and the agent that waits are told that
//!   an agent did, and never that the user did ([`Record::cancelled_by`]).
//! - A browser that is gone is said to be gone, to the owner who came for it and to its agent,
//!   which can show it at the same port again ([`dialled`]).
//! - A handoff has a time. Its end, by the owner's word or by the clock, ends every stream of it at
//!   once, and tells the agent.
//!
//! - A helper's card is in the chat of the agent it works for: the user does not read the
//!   helper's. What came of it is told to the helper, whose browser it is.
//!
//! A record is written before anything is told of it, and says whether its agent was told
//! ([`Record::told`]): a Host stopped in between tells at its next start ([`recover`]).

mod routes;
mod stream;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::http::StatusCode;
use clarp_kernel::artifacts::browser_handoffs::{self, End};
use clarp_kernel::control;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::edge::{ApiError, App, Principal};
use crate::fleet::{Directory, Member};
use crate::ids;
use crate::library::handoffs::{Ended, end_handoff, tell_opener};

pub use routes::routes;

/// What the desk keeps of a handoff is filed under this kind, by its id.
const KIND: &str = "browser-handoff";
pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    KIND,
    crate::kept::Key::Plain,
    crate::kept::fits::<Record>,
)];

/// How long a handoff stands where the agent does not say, and the least and most it may say.
/// An hour where it does not: people come to a card like this half an hour later and more.
const STANDS_SECS: u64 = 3600;
const STANDS_BETWEEN: std::ops::RangeInclusive<u64> = 30..=3600;
/// Ports below this belong to the machine's own services.
const PORT_LEAST: u16 = 1024;
/// How long a ticket opens a socket.
const TICKET_MS: i64 = 30_000;
/// The longest the clock of the machine is trusted to a timer: a machine that slept wakes with its
/// timers late and its clock right.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// How long what could not be written or told waits before it is tried again.
const AGAIN_AFTER: Duration = Duration::from_secs(15);
/// How long the record of a handoff that is over is kept. Its card stays in the chat.
const KEPT_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Where a handoff stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Active,
    Done,
    Cancelled,
    Expired,
}

impl Status {
    pub(crate) const fn word(self) -> &'static str {
        match self.end() {
            None => "active",
            Some(end) => end.word(),
        }
    }

    const fn end(self) -> Option<End> {
        match self {
            Self::Active => None,
            Self::Done => Some(End::Done),
            Self::Cancelled => Some(End::Cancelled),
            Self::Expired => Some(End::Expired),
        }
    }
}

impl From<End> for Status {
    fn from(end: End) -> Self {
        match end {
            End::Done => Self::Done,
            End::Cancelled => Self::Cancelled,
            End::Expired => Self::Expired,
        }
    }
}

/// The agent whose chat has the card, where it is not the agent whose browser it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CardAt {
    agent_id: String,
    session: String,
}

/// A handoff, as the desk keeps it. `agent_id` and `session` are the agent whose browser it is,
/// which is told what comes of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub handoff_id: String,
    pub artifact_id: String,
    pub agent_id: String,
    pub session: String,
    pub title: String,
    pub reason: String,
    pub status: Status,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
    /// The agent that cancelled it (`agent:<session>`); `None` where the user did, or where it
    /// was not cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cancelled_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card: Option<CardAt>,
    vnc_host: IpAddr,
    vnc_port: u16,
    /// The card and the agent have been told how it ended.
    told: bool,
}

impl Record {
    fn ws_path(&self) -> String {
        format!("/browser-handoffs/{}/ws", self.handoff_id)
    }

    /// Where it stands at this moment: one whose time is up is over, whether or not the desk has
    /// come to write it down.
    pub(crate) fn stands(&self, now: i64) -> Status {
        match self.status {
            Status::Active if now >= self.expires_at_ms => Status::Expired,
            status => status,
        }
    }

    /// The VNC server it is shown on, which is on this machine's loopback or is not dialled.
    fn address(&self) -> Option<SocketAddr> {
        (self.vnc_host.is_loopback() && self.vnc_port >= PORT_LEAST)
            .then(|| SocketAddr::new(self.vnc_host, self.vnc_port))
    }

    /// The handoff as whoever asks is shown it. Where the browser is shown is the Host's to know.
    pub(crate) fn shown(&self, now: i64) -> Value {
        json!({
            "handoff_id": self.handoff_id,
            "artifact_id": self.artifact_id,
            "session": self.session,
            "card_session": self.card.as_ref().map_or(&self.session, |card| &card.session),
            "title": self.title,
            "reason": self.reason,
            "status": self.stands(now).word(),
            "created_at_ms": self.created_at_ms,
            "expires_at_ms": self.expires_at_ms,
            "resolved_at_ms": self.resolved_at_ms,
            "cancelled_by": (self.status == Status::Cancelled)
                .then(|| self.cancelled_by.as_deref().unwrap_or(control::USER)),
            "ws_path": self.ws_path(),
        })
    }

    /// What its card carries.
    fn payload(&self) -> Value {
        json!({
            "handoff_id": self.handoff_id,
            "title": self.title,
            "reason": self.reason,
            "status": self.status.word(),
            "expires_at_ms": self.expires_at_ms,
            "ws_path": self.ws_path(),
        })
    }
}

/// What an agent asks for, checked.
#[derive(Debug, PartialEq)]
struct Asked {
    title: String,
    reason: String,
    vnc_host: IpAddr,
    vnc_port: u16,
    stands_secs: u64,
}

/// Reads what an agent asks for. `Err`: why it is refused, in words for the agent.
fn asked(body: &serde_json::Map<String, Value>) -> Result<Asked, String> {
    let text = |name: &str, most: usize| {
        let said = body.get(name).and_then(Value::as_str).unwrap_or("").trim();
        match said.chars().count() {
            0 => Err(format!("{name} required")),
            count if count > most => Err(format!("{name} takes at most {most} characters")),
            _ => Ok(said.to_owned()),
        }
    };
    let (title, reason) = (text("title", 300)?, text("reason", 2_000)?);
    // Two spellings of one place, and no name: a name is looked up, and what it is found to be
    // may change between the check and the call.
    let vnc_host = match body.get("vnc_host") {
        None | Some(Value::Null) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some(Value::String(host)) if host == "127.0.0.1" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some(Value::String(host)) if host == "::1" => IpAddr::V6(Ipv6Addr::LOCALHOST),
        Some(_) => return Err("vnc_host must be 127.0.0.1 or ::1".to_owned()),
    };
    let vnc_port = body
        .get("vnc_port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port >= PORT_LEAST)
        .ok_or("vnc_port must be a port from 1024 to 65535")?;
    let stands_secs = match body.get("expires_in_secs") {
        None | Some(Value::Null) => STANDS_SECS,
        Some(secs) => secs
            .as_u64()
            .filter(|secs| STANDS_BETWEEN.contains(secs))
            .ok_or("expires_in_secs must be from 30 to 3600")?,
    };
    Ok(Asked {
        title,
        reason,
        vnc_host,
        vnc_port,
        stands_secs,
    })
}

/// The right to open one socket, given to the owner for a client that cannot say who it is while
/// it opens one (a web view).
struct Ticket {
    handoff_id: String,
    owner: Principal,
    expires_at_ms: i64,
}

/// The desk: the handoffs that are open, and the tickets that are out.
#[derive(Default)]
pub struct Desk {
    /// The handoffs that are open. What serves a stream of one holds the other end, and the
    /// stream is over when this end is dropped: no stream outlives its handoff.
    open: Mutex<HashMap<String, watch::Sender<()>>>,
    tickets: Mutex<HashMap<String, Ticket>>,
    /// The open handoffs whose browser did not answer when it was last dialled.
    unseen: Mutex<HashSet<String>>,
    /// Held while the end of a handoff is written: it has one.
    ending: tokio::sync::Mutex<()>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    fn opened(&self, handoff_id: &str) -> watch::Receiver<()> {
        let (open, over) = watch::channel(());
        held(&self.open).insert(handoff_id.to_owned(), open);
        over
    }

    /// The end of a handoff, to be waited for while something of it is served. `None`: it is not
    /// open. Taken before its record is read, so that an end written in between is heard.
    fn over(&self, handoff_id: &str) -> Option<watch::Receiver<()>> {
        held(&self.open)
            .get(handoff_id)
            .map(watch::Sender::subscribe)
    }

    /// Ends every stream of a handoff.
    fn closed(&self, handoff_id: &str) {
        held(&self.open).remove(handoff_id);
        self.answers(handoff_id);
    }

    /// The browser of a handoff answers, or is not asked for any more.
    fn answers(&self, handoff_id: &str) {
        held(&self.unseen).remove(handoff_id);
    }

    /// The browser of a handoff does not answer. True the first time since it last did.
    fn silent(&self, handoff_id: &str) -> bool {
        held(&self.unseen).insert(handoff_id.to_owned())
    }

    fn is_silent(&self, handoff_id: &str) -> bool {
        held(&self.unseen).contains(handoff_id)
    }

    fn ticket(&self, handoff_id: &str, owner: Principal, now: i64) -> (String, i64) {
        let (ticket, expires_at_ms) = (ids::hex(32), now + TICKET_MS);
        let mut tickets = held(&self.tickets);
        tickets.retain(|_, ticket| ticket.expires_at_ms > now);
        tickets.insert(
            ticket.clone(),
            Ticket {
                handoff_id: handoff_id.to_owned(),
                owner,
                expires_at_ms,
            },
        );
        (ticket, expires_at_ms)
    }

    /// Takes a ticket: it is gone, whether or not it opens this handoff now.
    fn redeemed(&self, handoff_id: &str, ticket: &str, now: i64) -> Option<Principal> {
        let ticket = held(&self.tickets).remove(ticket)?;
        (ticket.handoff_id == handoff_id && ticket.expires_at_ms > now).then_some(ticket.owner)
    }
}

/// Who a request for a handoff's socket comes from, by the ticket in its address. Asked by the
/// guard of every route where a request says nothing else of who it is ([`crate::edge`]).
pub(crate) fn ticket_holder(
    app: &App,
    method: &axum::http::Method,
    uri: &axum::http::Uri,
) -> Option<Principal> {
    if method != axum::http::Method::GET {
        return None;
    }
    let handoff_id = uri
        .path()
        .strip_prefix("/browser-handoffs/")?
        .strip_suffix("/ws")?;
    let ticket = url::form_urlencoded::parse(uri.query()?.as_bytes())
        .find(|(name, _)| name == "ticket")?
        .1;
    app.handoffs
        .redeemed(handoff_id, &ticket, app.clock.now_ms())
}

fn unknown() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "unknown browser handoff")
}

/// What a handoff that is over is answered with.
fn gone(status: Status) -> ApiError {
    let status = status.word();
    let why = format!("this browser handoff is {status}");
    ApiError::custom(
        StatusCode::GONE,
        why.clone(),
        json!({ "error": why, "status": status }),
    )
}

pub(crate) async fn record(app: &App, handoff_id: &str) -> Result<Record, ApiError> {
    let kept = app.fleet.kept_book(KIND, handoff_id.to_owned()).await?;
    kept.and_then(|kept| serde_json::from_slice(&kept).ok())
        .ok_or_else(unknown)
}

async fn keep(app: &App, record: &Record) -> Result<(), ApiError> {
    let kept = serde_json::to_vec(record)
        .map_err(|why| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why.to_string()))?;
    app.fleet
        .keep(KIND, record.handoff_id.clone(), Some(kept))
        .await?;
    Ok(())
}

/// Dials the browser of a handoff that is open. `None`: it does not answer, and its agent has been
/// told, once until it answers again. The handoff stays open: the agent can show the browser at the
/// same port again, and the owner's next try sees it.
async fn dialled(app: &App, record: &Record) -> Option<TcpStream> {
    let id = &record.handoff_id;
    let why = match record.address() {
        None => "it is not shown on this machine".to_owned(),
        Some(address) => match stream::dialled(address).await {
            Ok(screen) => {
                app.handoffs.answers(id);
                return Some(screen);
            }
            Err(why) => why.to_string(),
        },
    };
    // One that ended meanwhile has nobody waiting for its browser.
    if app.handoffs.over(id).is_some() && app.handoffs.silent(id) {
        eprintln!("clarp-host: the browser of handoff {id} does not answer: {why}");
        tokio::spawn(told_of_silence(app.clone(), record.clone()));
    }
    None
}

/// Tells the agent that its user came to a browser that is not there.
async fn told_of_silence(app: App, record: Record) {
    let directory = app.fleet.directory();
    let Some(member) = directory.by_id(&record.agent_id) else {
        return;
    };
    let message = Message {
        id: format!("browser-handoff-silent-{}", ids::hex(8)),
        text: browser_handoffs::silent(&record.title, &record.handoff_id, record.vnc_port),
        origin: Origin::Trigger {
            name: "automation".to_owned(),
        },
        trace_id: Some(ids::hex(8)),
        sender: None,
        client: None,
        ..Message::default()
    };
    if let Err(why) = member.agent.send(message, Admission::Queue).await {
        eprintln!(
            "clarp-host: the agent of browser handoff {} was not told that its browser is gone: {}",
            record.handoff_id, why.0
        );
        // The owner's next try tells it.
        app.handoffs.answers(&record.handoff_id);
    }
}

/// Whether the browser of an open handoff is known to be gone, for an agent that waits: it is
/// asked for again first, since the agent may have brought it back.
pub(crate) async fn is_gone(app: &App, record: &Record) -> bool {
    app.handoffs.is_silent(&record.handoff_id) && dialled(app, record).await.is_none()
}

/// The agents above this one, its maker first.
fn above<'a>(directory: &'a Directory, member: &'a Member) -> impl Iterator<Item = &'a Member> {
    let maker = |member: &Member| directory.by_id(member.record.parent_agent_id.as_deref()?);
    // No line of makers is longer than the roster: one that goes round ends too.
    std::iter::successors(maker(member), move |member| maker(member)).take(directory.members.len())
}

/// The agent in whose chat the user sees a card of this one: the nearest agent above a helper that
/// the user talks to, and any other agent itself. A helper keeps its card where nobody above it is
/// in the user's list, or where who may read that agent may not read the helper.
fn shown_to_the_user<'a>(directory: &'a Directory, member: &'a Member) -> &'a Member {
    if !member.record.is_helper() {
        return member;
    }
    above(directory, member)
        .find(|above| {
            let record = &above.record;
            !record.is_helper() && !record.is_quiet() && record.archived_at_ms.is_none()
        })
        .filter(|above| crate::bound_privacy::read_with(&member.record, &above.record))
        .unwrap_or(member)
}

/// The agent whose browser is handed over: the one that is named, or the helper whose turn asks
/// where it names an agent above it. A helper that names its user's chat means where the card
/// goes; the browser is its own, and so is the word that the user is done.
async fn opener(app: &App, session: &str, turn: Option<&str>) -> Result<Arc<Member>, ApiError> {
    let unknown = || ApiError::new(StatusCode::NOT_FOUND, "unknown agent session");
    let named = app.member(session).ok_or_else(unknown)?;
    let Some((caller, _)) = crate::coordination::token_of(app, turn).await? else {
        return Ok(named);
    };
    let directory = app.fleet.directory();
    let helper = directory.members.iter().find(|member| {
        member.record.agent_id == caller
            && member.record.is_helper()
            && above(&directory, member).any(|it| it.record.agent_id == named.record.agent_id)
    });
    Ok(helper.cloned().unwrap_or(named))
}

/// Opens a handoff for an agent: its record, its card, and the clock on it.
async fn create(
    app: &App,
    session: &str,
    asked: Asked,
    turn: Option<&str>,
) -> Result<Record, ApiError> {
    let member = opener(app, session, turn).await?;
    let directory = app.fleet.directory();
    let shown = shown_to_the_user(&directory, &member);
    let (id, now) = (ids::hex(16), app.clock.now_ms());
    let record = Record {
        handoff_id: format!("bh_{id}"),
        artifact_id: format!("browser-handoff-{id}"),
        agent_id: member.record.agent_id.clone(),
        session: member.record.session.clone(),
        title: asked.title,
        reason: asked.reason,
        status: Status::Active,
        created_at_ms: now,
        expires_at_ms: now + i64::try_from(asked.stands_secs * 1000).unwrap_or(i64::MAX - now),
        resolved_at_ms: None,
        cancelled_by: None,
        card: (shown.record.agent_id != member.record.agent_id).then(|| CardAt {
            agent_id: shown.record.agent_id.clone(),
            session: shown.record.session.clone(),
        }),
        vnc_host: asked.vnc_host,
        vnc_port: asked.vnc_port,
        told: false,
    };
    keep(app, &record).await?;
    let over = app.handoffs.opened(&record.handoff_id);
    let card = crate::library::handoffs::publish_handoff(
        app,
        shown,
        &record.artifact_id,
        record.payload(),
        turn,
    );
    if let Err(why) = card.await {
        // Nobody was shown it: there is nothing to end.
        app.handoffs.closed(&record.handoff_id);
        app.fleet
            .keep_said(KIND, record.handoff_id.clone(), None)
            .await;
        return Err(why);
    }
    watched(app.clone(), record.clone(), over);
    Ok(record)
}

/// Ends a handoff: written, its streams ended, its card and its agent told, in that order. The
/// same end asked for again is answered as it was; another one is refused. `agent`: the agent that
/// cancels it, where neither the user nor the clock ends it.
async fn end(
    app: &App,
    handoff_id: &str,
    end: End,
    agent: Option<&str>,
) -> Result<Record, ApiError> {
    let mut ended = {
        let _one = app.handoffs.ending.lock().await;
        let mut kept = record(app, handoff_id).await?;
        let now = app.clock.now_ms();
        if kept.status == Status::Active {
            // The owner's word that comes after its time is too late: the agent is told that.
            kept.status = match kept.stands(now) {
                Status::Active => end.into(),
                over => over,
            };
            kept.resolved_at_ms = Some(now);
            if kept.status == Status::Cancelled {
                kept.cancelled_by = agent.map(str::to_owned);
            }
            let written = keep(app, &kept).await;
            // The streams end also where the disk refuses: whoever said it is over is not looked
            // at any longer.
            app.handoffs.closed(handoff_id);
            if written.is_err() {
                let agent = agent.map(str::to_owned);
                again(app.clone(), handoff_id.to_owned(), end, agent);
            }
            written?;
        }
        kept
    };
    if !ended.told {
        match tell(app, &ended).await {
            Ok(()) => ended.told = true,
            Err(why) => {
                eprintln!(
                    "clarp-host: the end of browser handoff {handoff_id} is told later: {why}"
                );
                let agent = agent.map(str::to_owned);
                again(app.clone(), handoff_id.to_owned(), end, agent);
            }
        }
    }
    if ended.status == Status::from(end) {
        Ok(ended)
    } else {
        Err(gone(ended.status))
    }
}

/// Tells the card and the agent how a handoff ended, and writes that they were told. Told twice
/// says it once ([`crate::library::handoffs::end_handoff`]).
async fn tell(app: &App, record: &Record) -> Result<(), String> {
    let Some(end) = record.status.end() else {
        return Ok(());
    };
    let directory = app.fleet.directory();
    let ended = Ended {
        title: &record.title,
        handoff_id: &record.handoff_id,
        end,
        cancelled_by: record.cancelled_by.as_deref(),
    };
    let shown = record.card.as_ref().map(|card| &card.agent_id);
    if let Some(member) = directory.by_id(shown.unwrap_or(&record.agent_id)) {
        let (card, tells) = (&record.artifact_id, shown.is_none());
        let told = end_handoff(member, card, ended, tells).await;
        // A refusal is a card that was never made: the Host stopped before it was shown.
        let _ = told.map_err(|why| why.0)?;
    }
    if shown.is_some()
        && let Some(member) = directory.by_id(&record.agent_id)
    {
        tell_opener(member, ended).await.map_err(|why| why.0)?;
    }
    let told = Record {
        told: true,
        ..record.clone()
    };
    keep(app, &told)
        .await
        .map_err(|why| why.message().to_owned())
}

/// Tries again to write and to tell the end of a handoff, until it is.
fn again(app: App, handoff_id: String, how: End, agent: Option<String>) {
    tokio::spawn(async move {
        tokio::time::sleep(AGAIN_AFTER).await;
        if let Err(why) = end(&app, &handoff_id, how, agent.as_deref()).await
            && why.status().is_server_error()
        {
            again(app, handoff_id, how, agent);
        }
    });
}

/// Waits for the time of a handoff to run out, or for it to end before.
fn watched(app: App, record: Record, mut over: watch::Receiver<()>) {
    tokio::spawn(async move {
        loop {
            let left = record.expires_at_ms - app.clock.now_ms();
            let Ok(left) = u64::try_from(left) else {
                break;
            };
            if left == 0 {
                break;
            }
            let look = Duration::from_millis(left).min(LOOK_EVERY);
            tokio::select! {
                _ = over.changed() => return,
                () = tokio::time::sleep(look) => {}
            }
        }
        if let Err(why) = end(&app, &record.handoff_id, End::Expired, None).await
            && why.status().is_server_error()
        {
            again(app, record.handoff_id, End::Expired, None);
        }
    });
}

/// Takes the handoffs up where the last run of this Host left them: those that are open are open
/// again (the agent's browser outlived the Host), those whose time ran out meanwhile end, and what
/// was not told is. Once, at the start.
pub async fn recover(app: &App) {
    let kept = match app.fleet.kept_listed(KIND).await {
        Ok(kept) => kept,
        Err(why) => return app.fleet.unread(KIND, &why.0),
    };
    let now = app.clock.now_ms();
    for (key, stored) in kept {
        let Ok(record) = serde_json::from_slice::<Record>(&stored) else {
            continue;
        };
        match record.status.end() {
            None => {
                let over = app.handoffs.opened(&record.handoff_id);
                watched(app.clone(), record, over);
            }
            Some(how) if !record.told => {
                let (app, id) = (app.clone(), record.handoff_id);
                tokio::spawn(async move {
                    // What the end was, and whose, is written: this only tells it.
                    let _ = end(&app, &id, how, None).await;
                });
            }
            Some(_) if record.resolved_at_ms.is_some_and(|at| at < now - KEPT_MS) => {
                app.fleet.keep_said(KIND, key, None).await;
            }
            Some(_) => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
