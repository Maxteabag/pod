//! The command queue carries the authenticated caller, independently of the
//! label supplied by the caller. No turn credential is stored with a command.
use super::*;
use crate::{bound_privacy::Reader, edge::Principal};
use clarp_kernel::control;
use clarp_kernel::conversation::{SCRIPT_AUTHOR, Sender};
use clarp_org::plain_name;
use std::collections::HashSet;

pub(super) fn unknown() -> Sender {
    Sender {
        name: SCRIPT_AUTHOR.into(),
        ..Default::default()
    }
}

pub(super) fn source(app: &App, reader: &Reader) -> Option<Sender> {
    if *reader == Reader::Owner {
        return None;
    }
    let roster = app.fleet.directory();
    Some(
        reader
            .agent_id()
            .and_then(|id| roster.by_id(id))
            .map(|m| Sender {
                session: m.record.session.clone(),
                name: m.record.persona.clone(),
                agent_id: m.record.agent_id.clone(),
            })
            .unwrap_or_else(unknown),
    )
}

/// The name of whoever has the app do something, where that is not its user. It is never empty:
/// an app would take that for nobody. It is one line that an organization takes for a name. What a
/// caller calls itself counts only where the Host knows no agent, and never as the user or as one
/// of `agents`: an organization would write down that it was that one.
pub(super) fn name(source: &Sender, actor: &str, agents: &HashSet<String>) -> String {
    let is_script = source.agent_id.is_empty();
    let called = if is_script {
        actor
    } else if source.name.trim().is_empty() {
        &source.session
    } else {
        &source.name
    };
    let is_somebody_else = |name: &str| {
        let mut others = agents.iter().map(String::as_str).chain([control::USER]);
        is_script && others.any(|other| other.eq_ignore_ascii_case(name))
    };
    let called = Some(called).filter(|name| !name.trim().is_empty());
    let called = called.map(plain_name);
    let called = called.filter(|name| !is_somebody_else(name));
    called.unwrap_or_else(|| SCRIPT_AUTHOR.to_owned())
}

/// A pairing can identify its own app without speaking for a person.
/// User authority is checked separately at dispatch and on each request.
pub(crate) fn sign_in(principal: &Principal, headers: &axum::http::HeaderMap) -> Option<String> {
    if principal.is_agent_request(headers) {
        return None;
    }
    Some(principal.device_id().unwrap_or_default().to_owned())
}

pub(super) fn app_key(p: &Principal, h: &axum::http::HeaderMap) -> Result<String> {
    sign_in(p, h).ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the app can report device state or receipts.",
        )
    })
}

use std::sync::Arc;
pub(crate) struct Stream {
    bus: Arc<Bus>,
    id: String,
}
impl Drop for Stream {
    fn drop(&mut self) {
        let mut all = self.bus.streams.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = all.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.id);
            }
        }
    }
}

// Caller holds the queue writer from registration through subscription,
// excluding a concurrent handout between those two operations.
pub(crate) fn stream_for(
    app: &App,
    p: &Principal,
    headers: &axum::http::HeaderMap,
) -> Option<Stream> {
    let id = sign_in(p, headers)?;
    let bus = app.client_control.clone();
    *bus.streams
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(id.clone())
        .or_default() += 1;
    Some(Stream { bus, id })
}
pub(super) fn connected(app: &App, id: &str) -> bool {
    app.client_control
        .streams
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains_key(id)
}

#[derive(Default)]
pub(super) struct Control {
    pub all: bool,
    pub marked_only: bool,
    pub key: Option<String>,
    pub commands: Vec<(Option<String>, Sender, Option<String>)>,
    /// The agent that has the app do this, where it is known which one that is.
    by: Option<Reader>,
}

impl Control {
    /// Finds out which agent has the app do this. None is named where a command does not say whose
    /// it is, where they are from more than one, and where that one is not on this computer any
    /// more: nobody can tell then what it may do.
    fn named(mut self, app: &App) -> Self {
        let mut ids = self.commands.iter().map(|(_, sender, _)| &sender.agent_id);
        let first = ids.next().filter(|_| self.all);
        if let Some(id) = first.filter(|first| ids.all(|id| id == *first)) {
            let directory = app.fleet.directory();
            let agent = directory.by_id(id);
            self.by = agent.map(|agent| Reader::agent(&agent.record));
        }
        self
    }
}

tokio::task_local! {static ACTIVE:Control;}

/// The absence of a mark never grants authority. This scope follows the
/// actual HTTP request, not a whole connection or another device.
pub(crate) fn controlled() -> bool {
    ACTIVE.try_with(|v| v.all).unwrap_or(false)
}

/// Does this as a request does it that an app marks as an agent's, while it is at work on a command
/// of each of the agents with these ids.
#[cfg(test)]
pub(crate) async fn driven<T>(app: &App, by: &[&str], work: impl Future<Output = T>) -> T {
    let command = |agent_id: &&str| {
        let by = Sender {
            agent_id: (*agent_id).to_owned(),
            ..Sender::default()
        };
        (None, by, None)
    };
    let marked = Control {
        all: true,
        commands: by.iter().map(command).collect(),
        ..Control::default()
    };
    ACTIVE.scope(marked.named(app), work).await
}

/// A positive attribution needs the command's actual words. An unmatched
/// message stays visibly the user's, even while it cannot authorize work.
pub(crate) async fn command_sender(
    app: &App,
    session: &str,
    words: &str,
) -> (bool, Option<Sender>) {
    let target = app
        .anyone(session.trim())
        .map(|m| m.record.agent_id.clone());
    let Ok((controlled, matched, key)) = ACTIVE.try_with(|v| {
        let mut marked = v.all;
        let mut matched = None;
        for (chat, actor, text) in &v.commands {
            if chat.is_some() && *chat != target {
                continue;
            }
            marked = true;
            if text
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty() && s.trim() == words.trim())
                && matched.is_none()
                && !actor.agent_id.is_empty()
            {
                matched = Some(actor.clone());
            }
        }
        (marked, matched, v.key.clone())
    }) else {
        return (false, None);
    };
    if let (Some(key), Some(chat)) = (key, target) {
        match queue::take_draft(app, &key, &chat, words).await {
            Ok((true, sender)) => return (true, sender.filter(|s| !s.agent_id.is_empty())),
            Err(_) => return (true, None),
            _ => {}
        }
    }
    (controlled, matched)
}

/// The access decision is about this chat, independently of the editor.
pub(crate) fn driven_chat(id: &str) -> bool {
    ACTIVE
        .try_with(|v| {
            v.all
                || v.commands
                    .iter()
                    .any(|(target, _, _)| target.as_deref() == Some(id))
        })
        .unwrap_or(false)
}

/// The agent that has the app do this, where it is known which one that is.
fn driving_agent() -> Option<Reader> {
    ACTIVE.try_with(|v| v.by.clone()).ok().flatten()
}

/// Who does what this reader asks for. Phone controls cannot lend their device authority to an
/// agent: where one has an app do something, it is the agent. Where nobody knows which one that is
/// ([`nameless`]) an ordinary personal chat is used only as the place to hold the Host's card, never
/// to authorize anything.
pub(crate) fn who_acts(app: &App, reader: &Reader) -> Reader {
    if *reader != Reader::Owner || !controlled() {
        return reader.clone();
    }
    if let Some(agent) = driving_agent() {
        return agent;
    }
    let directory = app.fleet.directory();
    let seat = directory
        .members
        .iter()
        .find(|m| m.record.org_id.is_none() && !m.record.bound() && !m.record.is_janitor);
    seat.map_or(Reader::Unknown, |m| Reader::agent(&m.record))
}

/// Who drives the app when an agent controls it: that exact agent when every active app-wide
/// command belongs to one known agent, and otherwise `Reader::Unknown`.
pub(crate) fn driving_reader(app: &App) -> Option<Reader> {
    if !controlled() {
        return None;
    }
    let id = ACTIVE
        .try_with(|v| {
            if v.marked_only {
                return None;
            }
            let mut ids = v.commands.iter().map(|(_, s, _)| s.agent_id.as_str());
            let first = ids.next().filter(|id| !id.is_empty())?;
            ids.all(|other| other == first).then(|| first.to_owned())
        })
        .ok()
        .flatten();
    let directory = app.fleet.directory();
    let issuer = id.as_deref().and_then(|id| directory.by_id(id));
    Some(issuer.map_or(Reader::Unknown, |m| Reader::agent(&m.record)))
}

/// What asks is called on a card where an app says only that an agent uses it: the card stands in
/// the chat of one that knows nothing of it.
pub(crate) fn nameless() -> Option<&'static str> {
    (controlled() && driving_agent().is_none()).then_some("An app command")
}

pub(crate) async fn scope_request(
    app: &App,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let Some(principal) = request.extensions().get::<Principal>() else {
        return next.run(request).await;
    };
    let headers = request.headers();
    let marked = headers.contains_key("x-pod-agent-action");
    let path = request.uri().path();
    let mut state = Control::default();
    if (!matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) || path == "/hotseat/desk")
        && (!path.starts_with("/client-control/") || path == "/client-control/commands")
        && let Some(id) = sign_in(principal, headers)
    {
        state = match queue::controls(app, &id, path).await {
            Ok(state) => state,
            Err(_) => {
                eprintln!(
                    "clarp-host: cannot read app commands, withholding authority for this request"
                );
                Control {
                    all: true,
                    ..Control::default()
                }
            }
        };
    }
    state.marked_only = marked && !state.all;
    state.all |= marked;
    ACTIVE.scope(state.named(app), next.run(request)).await
}
