//! The front desk of a casual chat: it answers the user in the agent's name while the agent's
//! worker is busy, and decides what a message of theirs means for the running work.
//!
//! The judgement is the model's ([`reader`]), and so are all words the user reads. It chooses
//! among a few actions ([`decision`]); what cannot be carried out is told back to it as a fact,
//! and it chooses again. The Host keeps what no judgement may bend: messages reach the worker
//! in the order they were sent, "stopped" is said once the turn is gone, an update is said only
//! while it is true, and another agent's turn is not stopped.
//!
//! The conversation's log is the only memory. The front desk reads the chat from it
//! ([`snapshot`]) and the worker is told from it what was said in its name
//! ([`clarp_kernel::front_desk`]); neither hands the other a paraphrase.

mod decision;
mod execute;
mod files;
mod flights;
mod patience;
mod progress;
mod reader;
mod snapshot;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::http::StatusCode;
use clarp_kernel::chat_view::View;
use clarp_kernel::conversation::Message;
use clarp_protocol::responses::SendResponse;
use serde_json::json;

use crate::edge::{ApiError, App};
use crate::fleet::Member;

use self::execute::{About, Work, carry_out, hand_over_in_order, say};
use self::flights::{Flight, Flights};
use self::progress::WatchState;
use self::reader::{Question, Reader};

/// How often the front desk may choose for one message before it goes to the worker as it is.
const CHOICES: usize = 3;
/// Said when the front desk gave no decision: the message waits for the worker, and its user
/// is told so instead of hearing nothing.
const NO_DECISION_ACK: &str = "Got your message. I'll come back to it as soon as I can.";

/// What the front desks of all agents share. Messages are judged side by side, so that a question
/// never waits for the one before it; what is done to a worker is done one thing at a time.
#[derive(Default)]
pub struct Desk {
    /// Per-agent async mutex: one attempt to hand a message to the worker, or giving one up.
    /// Never held while anything is waited for: the agent itself does one thing at a time.
    worker_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Per-agent async mutex: messages are numbered in the order the log took them.
    admissions: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The user's messages that are not dealt with yet; progress heartbeats yield to them.
    flights: Arc<Flights>,
    /// The turn that is watched for each agent, and when the front desk looks at it next.
    watched_turns: Mutex<HashMap<String, WatchState>>,
}

fn lock_of(
    locks: &Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    agent_id: &str,
) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(locks.entry(agent_id.to_owned()).or_default())
}

impl Desk {
    fn worker_lock(&self, agent_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock_of(&self.worker_locks, agent_id)
    }

    pub(super) fn has_in_flight_user(&self, agent_id: &str) -> bool {
        self.flights.any(agent_id)
    }

    fn spawn_user(&self, app: App, member: Arc<Member>, message: Message) {
        let agent_id = &member.record.agent_id;
        self.note_visible(agent_id);
        let flight = self.flights.enter(agent_id, message);
        tokio::spawn(async move {
            process_user_message(app, member, flight).await;
        });
    }
}

#[derive(Default)]
struct Trace<'a> {
    turn_id: Option<u64>,
    worker_steerable: bool,
    decision: &'a str,
    mode: Option<&'a str>,
    detail: Option<&'a str>,
    elapsed_ms: u64,
}

/// Returns true when this agent is configured for Casual Conversation Mode (`View::Casual`).
pub(crate) fn is_casual(app: &App, member: &Member) -> bool {
    let directory = app.fleet.directory();
    crate::chat_view::preference(&directory, &member.record.agent_id) == View::Casual
}

/// Ingress for a plain user `/send` on a `View::Casual` agent while a worker turn is active.
///
/// Returns `None` only when the agent is not in `View::Casual` or is idle with nothing before it.
/// Once a `View::Casual` agent is busy, this ingress ALWAYS owns the send: it admits the user
/// message cleanly, returns HTTP `200` promptly, and has the front desk judge it afterwards:
/// normal dispatch, which takes the running turn over, is never reached.
pub(crate) async fn on_user_message(
    app: &App,
    member: &Arc<Member>,
    message: &Message,
    trace_named: bool,
) -> Option<Result<SendResponse, ApiError>> {
    if !is_casual(app, member) {
        return None;
    }
    let live_turn = (member.agent.view().status.live.as_ref()).map(|live| live.turn.0);
    // An idle worker takes the message itself, unless the user's earlier words are not handed
    // over yet: then it goes behind them.
    if live_turn.is_none()
        && !app
            .casual_director
            .has_in_flight_user(&member.record.agent_id)
    {
        return None;
    }
    let trace_id = message.trace_id.clone().unwrap_or_default();
    let admission = lock_of(&app.casual_director.admissions, &member.record.agent_id);
    let _in_order = admission.lock().await;
    let written = match member
        .agent
        .admit_casual_message(message.clone(), trace_named)
        .await
    {
        Ok(Ok(written)) => written,
        Ok(Err(clarp_actor::TraceTaken)) => {
            return Some(Err(ApiError::new(
                StatusCode::CONFLICT,
                clarp_actor::TRACE_TAKEN,
            )));
        }
        Err(why) => return Some(Err(why.into())),
    };
    if written {
        if let Some(turn) = live_turn {
            app.casual_director
                .watch_turn(app.clone(), Arc::clone(member), turn);
        }
        app.casual_director
            .spawn_user(app.clone(), Arc::clone(member), message.clone());
    }
    Some(Ok(ack_response(member, trace_id, false)))
}

async fn process_user_message(app: App, member: Arc<Member>, flight: Flight) {
    let message = &flight.message;
    let started = Instant::now();
    let elapsed_ms = || started.elapsed().as_millis() as u64;
    let mut reader = Reader::of(&app, &member);
    let mut not_carried_out: Vec<String> = Vec::new();
    let incoming = json!({
        "event": "user_message", "client_msg_id": message.id, "text": message.text,
    });
    let why = loop {
        if member.agent.view().status.live.is_none() {
            let trace = Trace {
                decision: "worker_became_idle_dispatch",
                elapsed_ms: elapsed_ms(),
                ..Trace::default()
            };
            emit_trace(&app, &member, &reader, message, trace);
            hand_over_in_order(&app, &member, &flight, Work::WhenItCan).await;
            return;
        }
        let question = Question {
            incoming: incoming.clone(),
            not_carried_out: &not_carried_out,
            schema: decision::MESSAGE_SCHEMA,
            about_files: true,
        };
        let refused = match reader.ask(&app, &member, &question).await {
            Err(why) => break why,
            Ok((said, snapshot)) => match (decision::decision(&said), snapshot.live) {
                (Err(why), _) => why,
                // It ended before the question was asked: the message is the worker's own.
                (_, None) => continue,
                (Ok(decision), Some(live)) => {
                    let about = About {
                        flight: &flight,
                        reader: &reader,
                        live_turn: live.turn.0,
                        live_message_id: live.message_id,
                        live_trace_id: live.trace_id,
                        worker: snapshot.worker,
                        chose_before: not_carried_out.len(),
                        started,
                    };
                    let chose = decision.act.name();
                    match carry_out(&app, &member, about, decision).await {
                        Ok(()) => return,
                        Err(why) => format!("You chose `{chose}`. {why}"),
                    }
                }
            },
        };
        not_carried_out.push(refused);
        if not_carried_out.len() == CHOICES {
            break not_carried_out.join(" ");
        }
    };
    eprintln!(
        "clarp-host: the front desk of session {} decided nothing: {why}; the message goes to the worker",
        member.record.session
    );
    let trace = Trace {
        decision: "fallback_wait_then_switch",
        mode: Some("wait_then_switch"),
        detail: Some(&why),
        elapsed_ms: elapsed_ms(),
        ..Trace::default()
    };
    emit_trace(&app, &member, &reader, message, trace);
    let ack = NO_DECISION_ACK.to_owned();
    say(&app, &member, message, ack, message.trace_id.clone()).await;
    // Nobody read it, so it is not known to be able to wait: a worker that takes words while it
    // runs is given it now.
    hand_over_in_order(&app, &member, &flight, Work::WhenItCan).await;
}

fn emit_trace(app: &App, member: &Member, reader: &Reader, incoming: &Message, trace: Trace<'_>) {
    emit_trace_raw(
        app,
        member,
        reader,
        incoming.client_id(),
        incoming.trace_id.as_deref().unwrap_or(""),
        trace,
    );
}

fn emit_trace_raw(
    app: &App,
    member: &Member,
    reader: &Reader,
    client_msg_id: &str,
    trace_id: &str,
    trace: Trace<'_>,
) {
    app.hub.publish(
        json!({
            "type": "casual-director-decision",
            "agent_id": member.record.agent_id,
            "session": member.record.session,
            "client_msg_id": client_msg_id,
            "trace_id": trace_id,
            "turn_id": trace.turn_id,
            "worker_steerable": trace.worker_steerable,
            "director_backend": reader.backend,
            "director_model": reader.model,
            "director_effort": reader.effort,
            "decision": trace.decision,
            "mode": trace.mode,
            "detail": trace.detail,
            "elapsed_ms": trace.elapsed_ms,
        }),
        app.clock.now_ms(),
    );
}

fn ack_response(member: &Member, trace_id: String, queued: bool) -> SendResponse {
    SendResponse {
        ok: true,
        session: member.record.session.clone(),
        dispatch: member.record.backend.clone(),
        trace_id,
        queued: Some(queued),
        ..SendResponse::default()
    }
}
