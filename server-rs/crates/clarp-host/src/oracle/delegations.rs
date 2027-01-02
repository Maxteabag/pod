//! The Oracle's delegations on this Host: what it handed to agents, and what came of it.
//!
//! A delegation is a turn of an agent's that the Oracle asked for (`POST
//! /oracle/delegations`): sent as the Oracle's, without speech, waiting where the agent is
//! busy. The record of it is the kernel's book ([`clarp_kernel::oracle::delegations`]), kept
//! with the Host row by row. Every request has the book in one way ([`with_book`]): looked
//! at again before the request, and written after it, before anybody is told. What became
//! of a turn is asked of the agent it was handed to, by the id of the message that began
//! it, each time the book is looked at: an agent's conversation is the one record of its
//! turns, and it is there after a restart, so a delegation is never ended by a guess.
//!
//! The routes answer as the Python Host's (`server/lib/routes/oracle.py`).

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use clarp_actor::TurnFate;
use clarp_kernel::conversation::Message;
use clarp_kernel::oracle::delegations::{
    Agent, Asked, Book, Delegation, Fate, Refused, Taken, normalize_id,
};
use clarp_kernel::python;
use clarp_protocol::requests::SendRequest;
use serde_json::Value;

use super::owed::Owing;
use crate::agent::Unavailable;
use crate::edge::{self, ApiError, App, OracleDestination as Destination};

/// What this desk keeps, declared once (`kept.rs`). Listed whole at the first question, not at
/// the start (a delegation is kept for ever): judged when read, as the delegation it reads.
pub(crate) const KINDS: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    KEPT,
    crate::kept::Key::Plain,
    crate::kept::fits::<Delegation>,
)
.when_read()];

/// The kind of thing a delegation is, among what is left with the fleet.
pub(super) const KEPT: &str = "oracle-delegation";
/// Why a delegation failed whose turn ended with nothing said.
const SAID_NOTHING: &str = clarp_oracle::SAID_NOTHING;

pub(super) fn refusal(refused: &Refused) -> ApiError {
    let status = StatusCode::from_u16(refused.status).unwrap_or(StatusCode::BAD_REQUEST);
    ApiError::new(status, refused.why)
}

/// The book, read from what was kept the first time it is asked for.
async fn opened<'a>(app: &App, held: &'a mut Option<Book>) -> Result<&'a mut Book, Unavailable> {
    if held.is_none() {
        let kept = app.fleet.kept_listed(KEPT).await?;
        let rows = kept
            .iter()
            .filter_map(|(_, row)| serde_json::from_slice::<Delegation>(row).ok());
        *held = Some(Book::kept(rows.collect()));
    }
    Ok(held.get_or_insert_with(Book::default))
}

/// How long an agent has to say what became of a turn of its own.
const FATE_ANSWERS_WITHIN: Duration = Duration::from_secs(1);

/// What became of the turn of a delegation, as the agent it was handed to says, and the
/// session of that agent's tool as it is now. An agent that is no longer there has no
/// turns.
async fn fate_of(app: &App, row: &Delegation) -> Result<(TurnFate, String), Unavailable> {
    let directory = app.fleet.directory();
    let Some(member) = directory
        .named(&row.agent_id)
        .or_else(|| directory.oracle_internal_named(&row.agent_id))
    else {
        return Ok((TurnFate::Gone, String::new()));
    };
    let (message_id, _) = Message::filed(&row.client_msg_id);
    let mut fate = member.agent.fate(message_id).await?;
    // The Oracle speaks what it is handed through a voice in the cloud: of an agent whose words
    // stay off the cloud (`cloud_speech` off) it is told that it answered, not what.
    if let TurnFate::Ended { text, .. } = &mut fate {
        clarp_oracle::redact_cloud_speech(member.record.speaks_to_cloud(), text);
    }
    let tool_session = member.agent.view().status.backend_session.clone();
    Ok((fate, tool_session.unwrap_or_default()))
}

/// The delegations that are not over are held against what became of their turns: one
/// whose turn began is under way; one whose turn ended is ended at the moment the turn
/// was, with its answer, or as failed with the words its failure was told in; and one
/// whose turn is gone failed. One whose agent cannot say now stays as it stands: an agent
/// that does not open, or that a slow disk holds, is no reason to refuse the others' work.
async fn looked_again(app: &App, book: &mut Book) {
    let open = book.rows().iter().filter(|row| row.status.active());
    let open: Vec<Delegation> = open.cloned().collect();
    // Each agent answers from its own thread: they are asked together.
    let asked = open.into_iter().map(|row| async move {
        let said = tokio::time::timeout(FATE_ANSWERS_WITHIN, fate_of(app, &row)).await;
        (row, said)
    });
    let mut fates = Vec::new();
    for (row, said) in futures_util::future::join_all(asked).await {
        let Ok(Ok((fate, tool_session))) = said else {
            continue;
        };
        // A delegation taken before the agent's tool had a session is told with it from
        // the moment the tool has one.
        book.tool_session(&row.delegation_id, &tool_session);
        fates.push((row, fate));
    }
    let now = app.clock.now_ms();
    let mut became = HashMap::new();
    for (row, fate) in fates {
        let fate = match fate {
            TurnFate::Unknown | TurnFate::Waits => Fate::NotAdmitted,
            TurnFate::Runs => {
                book.started(&row.trace_id, now);
                Fate::Live
            }
            TurnFate::Gone => Fate::Lost,
            TurnFate::Ended {
                status,
                closes,
                text,
                ended_at_ms,
            } => {
                // No delegation changes before the moment it was last written.
                let at_ms = ended_at_ms.max(row.updated_at);
                if status != "completed" {
                    // Why, in the tool's own words where the Host has them: they stand
                    // below the sentence a user is told.
                    let why = clarp_oracle::extract_delegation_failure_reason(&text);
                    book.failed_for_trace(&row.trace_id, why, at_ms);
                } else if python::strip(&text).is_empty() {
                    book.failed_for_trace(&row.trace_id, SAID_NOTHING, at_ms);
                }
                Fate::Said {
                    message_id: closes,
                    text,
                    at_ms,
                }
            }
        };
        became.insert(row.delegation_id, fate);
    }
    // What is still open is ended by the book's own rule: with the answer its turn left,
    // or as failed where the turn is gone.
    book.orphans(
        |row| {
            let fate = became.get(&row.delegation_id);
            fate.cloned().unwrap_or(Fate::NotAdmitted)
        },
        now,
    );
}

/// The book for one request: looked at again, handed to the request, and written once the
/// request is done with it, whatever it answers. One request has the book at a time.
async fn with_book<T>(
    app: &App,
    request: impl AsyncFnOnce(&mut Book) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let mut held = app.oracle.delegations.lock().await;
    let book = opened(app, &mut held).await?;
    let owing = Owing::of(book);
    looked_again(app, &mut *owing.book).await;
    let answered = request(&mut *owing.book).await;
    // What changed is written before anybody is told of it.
    owing.written(app).await?;
    answered
}

/// Work is handed to an agent under a name, for the one who asks (`asker`: whose it is, and
/// whether an agent's tool has a part in it): a turn of the agent's, sent as the Oracle's. Taken
/// once however often it is asked. Says the delegation as it is told.
pub(crate) async fn handed(
    app: &App,
    asker: (&str, bool),
    work: (&str, &str, &str),
) -> Result<Value, ApiError> {
    handed_with(app, asker, work, Destination::Public).await
}

/// Same as [`handed`], also permitting dispatch to the anonymous internal Oracle primary agent.
pub(super) async fn handed_internal(
    app: &App,
    asker: (&str, bool),
    work: (&str, &str, &str),
    direct_agent_id: Option<&str>,
) -> Result<Value, ApiError> {
    let destination = direct_agent_id.map_or(Destination::Tool, Destination::Direct);
    handed_with(app, asker, work, destination).await
}

#[cfg(test)]
std::thread_local! {
    // The current-thread call fixture can suspend its own next handoff
    // after actor acceptance, while the worker still holds the book.
    pub(super) static BEFORE_OPERATION_WRITE: std::cell::Cell<Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>> = const { std::cell::Cell::new(None) };
}

async fn handed_with(
    app: &App,
    (owner, by_a_tool): (&str, bool),
    (id, session, request): (&str, &str, &str),
    destination: Destination<'_>,
) -> Result<Value, ApiError> {
    let stripped = python::strip(session);
    let selected = |id: &str| {
        super::tools::pinned_contact(app, stripped, id)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown agent"))
    };
    let member = match destination {
        Destination::Direct(id) | Destination::Mind(id, _) => Some(selected(id)?),
        Destination::Public => app.anyone(stripped),
        Destination::Tool => app
            .anyone(stripped)
            .or_else(|| app.oracle_internal_named(stripped)),
    };
    if let Some(member) = &member {
        member.agent.require_here()?;
    }
    // A message of the delegation's own id in the agent's conversation: its turn was
    // admitted, and is the agent's to run, also after a restart.
    let has_message = match (&member, normalize_id(id)) {
        (Some(member), Ok(id)) => {
            let (message_id, _) = Message::filed(&format!("oracle-{id}"));
            member.agent.fate(message_id).await? != TurnFate::Unknown
        }
        _ => false,
    };
    with_book(app, async |book| {
        // The fate lookup and the book lock can both wait across a roster
        // change. Refuse before recording even an accepted delegation.
        if let Destination::Direct(id) = destination {
            selected(id)?;
        }
        let asked = Asked {
            delegation_id: id,
            session,
            request,
            owner,
        };
        let agent = member.as_ref().map(|member| Agent {
            agent_id: &member.record.agent_id,
            janitor: member.record.is_janitor,
        });
        let taken = book.take(&asked, agent, has_message, app.clock.now_ms());
        let admit = match taken.map_err(|refused| refusal(&refused))? {
            Taken::AsItIs(row) => return Ok(row.told()),
            Taken::ToAdmit(admit) => admit,
        };
        let turn = SendRequest {
            session: admit.session.clone(),
            text: admit.text.clone(),
            client_msg_id: Some(admit.client_msg_id.clone()),
            trace_id: Some(admit.trace_id.clone()),
            synthesize_audio: Some(false),
            queue_if_busy: Some(true),
            origin: Some("oracle".to_string()),
            ..SendRequest::default()
        };
        let speaker = edge::OracleSpeaker {
            by_a_tool,
            ..Default::default()
        };
        let sent = match edge::send_oracle_message(app, turn, destination, speaker).await {
            Ok(sent) => sent,
            Err(refused) => {
                // A turn that cannot be admitted: the delegation failed, in the words of that.
                book.fail(&admit.delegation_id, refused.message(), app.clock.now_ms());
                // The delegation route uses the reference's JSON error envelope for
                // the size refusal, even though /send returns those words as plain text.
                return Err(if refused.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::new(refused.status(), refused.message())
                } else {
                    refused
                });
            }
        };
        let tool_session = member
            .as_ref()
            .and_then(|member| member.agent.view().status.backend_session.clone());
        let waits = sent.queued == Some(true);
        let row = book.dispatched(
            &admit.delegation_id,
            tool_session.as_deref().unwrap_or(""),
            waits,
            app.clock.now_ms(),
        );
        #[cfg(test)]
        if let Some((accepted, resume)) = BEFORE_OPERATION_WRITE.take() {
            let _ = accepted.send(());
            let _ = resume.await;
        }
        Ok(row.map_or(Value::Null, Delegation::told))
    })
    .await
}

pub(super) async fn list_for_app(
    app: &App,
    owner: &str,
    limit: i64,
    all: bool,
) -> Result<Vec<Value>, ApiError> {
    with_book(app, async |book| {
        let rows = if all {
            book.recent(owner, limit)
        } else {
            book.undelivered(owner, limit)
        };
        Ok(rows.into_iter().map(Delegation::told).collect())
    })
    .await
}

pub(super) async fn acknowledge_for_app(
    app: &App,
    owner: &str,
    id: &str,
) -> Result<bool, ApiError> {
    with_book(app, async |book| {
        Ok(book.acknowledge(id, owner, app.clock.now_ms()))
    })
    .await
}

pub(super) async fn cancel_by_id_for_app(
    app: &App,
    owner: &str,
    id: &str,
) -> Result<Option<Value>, ApiError> {
    with_book(app, async |book| {
        let found = book
            .cancel(id, owner)
            .map_err(|refused| refusal(&refused))?;
        Ok(found.map(Delegation::told))
    })
    .await
}

/// An agent is stopped, and what the one who asks handed it and was not over is called off.
/// Says what was called off, as it is told.
pub(super) async fn called_off(
    app: &App,
    owner: &str,
    session: &str,
) -> Result<Vec<Value>, ApiError> {
    with_book(app, async |book| {
        let found = book.to_call_off(session, owner);
        let found = found.map_err(|refused| refusal(&refused))?;
        // The agent is stopped first: its turn ends, and what waits for it is held. Only
        // then is anything called off, so that a stop that fails leaves every delegation
        // as it was. What was not over before the stop is called off, whatever the stop
        // made of its turn.
        let member = app
            .member(session)
            .or_else(|| app.oracle_internal_named(session));
        if let Some(member) = &member {
            let stopped = member.agent.stop("user".to_string()).await;
            let failed = || ApiError::new(StatusCode::BAD_GATEWAY, "agent cancellation failed");
            stopped.map_err(|_| failed())?;
        }
        let ids: Vec<String> = found.iter().map(|one| one.delegation_id.clone()).collect();
        let called_off = book.called_off(&ids, app.clock.now_ms());
        // And what waited for the agent of these is taken out of its queue: what anybody
        // else left there stays.
        if let Some(member) = &member {
            let (waiting, _) = member.agent.queue().await?;
            let of_these = |client_id: &str| found.iter().any(|one| one.client_msg_id == client_id);
            for waits in waiting.iter().filter(|waits| of_these(&waits.client_id)) {
                let withdrawn = member.agent.withdraw(waits.turn, "user".to_string());
                withdrawn.await?;
            }
        }
        Ok(called_off.iter().map(Delegation::told).collect())
    })
    .await
}

/// The delegations of these names, as the book has them now: in the order they ended, or
/// were taken where they are not over. What a call of the Oracle tells of its own work.
pub(crate) async fn rows_of(
    app: &App,
    ids: &BTreeSet<String>,
) -> Result<Vec<Delegation>, ApiError> {
    with_book(app, async |book| {
        let own = book
            .rows()
            .iter()
            .filter(|row| ids.contains(&row.delegation_id));
        let mut rows: Vec<Delegation> = own.cloned().collect();
        rows.sort_by(|one, other| {
            let ended = one.updated_at.cmp(&other.updated_at);
            ended.then_with(|| one.delegation_id.cmp(&other.delegation_id))
        });
        Ok(rows)
    })
    .await
}

/// A returned stop or handoff has already refreshed and written its rows.
/// Only the immutable owner and the stopped agent's terminal rows matter
/// here. Never wait for a later worker holding the book during takeover.
pub(super) async fn receipt_rows(
    app: &App,
    owner: &str,
    ids: &BTreeSet<&str>,
) -> Result<Vec<Delegation>, Unavailable> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(held) = app.oracle.delegations.try_lock()
        && let Some(book) = held.as_ref()
    {
        let relevant = book
            .rows()
            .iter()
            .filter(|row| row.owner_principal == owner && ids.contains(row.delegation_id.as_str()));
        return Ok(relevant.cloned().collect());
    }
    let mut rows = Vec::new();
    for &id in ids {
        if let Some(bytes) = app.fleet.kept_book(KEPT, id.to_owned()).await?
            && let Ok(row) = serde_json::from_slice::<Delegation>(&bytes)
            && row.delegation_id == id
            && row.owner_principal == owner
        {
            rows.push(row);
        }
    }
    Ok(rows)
}

pub(crate) async fn acknowledge_live(app: &App, id: &str, owner: &str) -> Result<bool, ApiError> {
    with_book(app, async |book| {
        Ok(book.acknowledge(id, owner, app.clock.now_ms()))
    })
    .await
}

/// Every delegation of the book, as it has them now.
pub(super) async fn all(app: &App) -> Result<Vec<Delegation>, ApiError> {
    with_book(app, async |book| Ok(book.rows().to_vec())).await
}

/// A queued setup only needs the immutable identities of this thread's
/// work. Do not collect turns again or copy their answers into a new book.
pub(super) async fn result_authors(
    app: &App,
    owner: &str,
    ids: &BTreeSet<String>,
) -> HashMap<String, String> {
    if ids.is_empty() {
        return HashMap::new();
    }
    let held = app.oracle.delegations.lock().await;
    let Some(book) = held.as_ref() else {
        return HashMap::new();
    };
    book.rows()
        .iter()
        .filter(|row| row.owner_principal == owner && ids.contains(&row.delegation_id))
        .map(|row| (row.delegation_id.clone(), row.agent_id.clone()))
        .collect()
}

pub(super) fn routes() -> Router<App> {
    super::delegations_port::routes_for::<App>()
}
