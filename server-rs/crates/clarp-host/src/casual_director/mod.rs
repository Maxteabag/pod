//! The front desk of a chat: it answers the user in the agent's name while the agent's worker is
//! busy, and decides what a message of theirs means for the running work. It serves the chats in
//! Casual view, and those in Conversation view where the owner has conversation forks on
//! ([`crate::conversation_forks`]).
//!
//! The judgement is the model's ([`reader`]), and so are all words the user reads. It chooses
//! among a few actions ([`decision`]); what cannot be carried out is told back to it as a fact,
//! and it chooses again. The Host keeps what no judgement may bend: messages reach the worker
//! in the order they were sent, and each of them does unless it was answered here; what the
//! user writes in one go gets one judgement and one answer; an answer beside a turn is said
//! only while that turn runs; "stopped" is said once the turn is gone, an update only while it
//! is true; and another agent's turn is not stopped.
//!
//! The conversation's log is the only memory. The front desk reads the chat from it
//! ([`snapshot`]) and the worker is told from it what was said in its name
//! ([`clarp_kernel::front_desk`]); neither hands the other a paraphrase. The log also has which
//! messages are undecided: a Host that starts again gives them to the worker.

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
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use clarp_actor::DeskReply;
use clarp_kernel::chat_view::View;
use clarp_kernel::conversation::Message;
use clarp_kernel::front_desk;
use clarp_kernel::while_busy::WhileBusy;
use clarp_protocol::responses::SendResponse;
use serde_json::{Value, json};

use crate::agent::Busy;
use crate::edge::{ApiError, App};
use crate::fleet::Member;

use self::execute::{About, Work, carry_out, hand_over_in_order, is_settled, reply_to, say, waits};
use self::flights::{Flight, Flights};
use self::patience::patience;
use self::progress::WatchState;
use self::reader::{Question, Reader};

/// How often the front desk may choose for the same words before they go to the worker as they are.
const CHOICES: usize = 3;
/// How long a send waits for what the user wrote before it to reach the worker.
const MAKES_WAY_WITHIN: Duration = Duration::from_secs(10);
/// What a send is refused with then. Nothing of it is kept.
const STILL_BEFORE_IT: &str = "The agent has not taken your earlier message yet. Send this again.";
/// Said when the front desk gave no decision and the message waits for the running turn: its user
/// is told so instead of hearing nothing. Once a turn, however often the front desk fails in it.
const NO_DECISION_ACK: &str = "Got your message. I'll come back to it as soon as I can.";

/// What the front desks of all agents share. What was decided is carried out while the next words
/// are judged, so that a question never waits for a slow stop; what is done to a worker is done
/// one thing at a time.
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

    /// What the user wrote before goes to the worker, judged or not. `Err`: it is not there yet.
    async fn make_way(&self, app: &App, member: &Arc<Member>) -> Result<(), ApiError> {
        let agent_id = &member.record.agent_id;
        if let Some(flight) = self.flights.let_go(agent_id) {
            // It goes there also when nobody waits for that any more.
            let (app, member) = (app.clone(), Arc::clone(member));
            tokio::spawn(async move {
                if let Some(messages) = flight.messages() {
                    hand_over_in_order(&app, &member, &flight, &messages, Work::WhenItCan).await;
                }
            });
        }
        let landed = self.flights.all_landed(agent_id);
        tokio::time::timeout(MAKES_WAY_WITHIN.min(patience()), landed)
            .await
            .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, STILL_BEFORE_IT))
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

/// Whether the front desk takes this message, sent to an agent whose worker is busy. In
/// Conversation view the owner's setting decides, and a send that names what it does to the
/// running turn (`after_turn`, `take_over`) has decided already.
fn serves(app: &App, member: &Member, message: &Message, busy: Busy) -> bool {
    let directory = app.fleet.directory();
    let record = &member.record;
    match crate::chat_view::preference(&directory, &record.agent_id) {
        View::Casual => true,
        View::Conversation => {
            matches!(busy, Busy::Unasked | Busy::Asked(WhileBusy::Steer))
                && message.call.is_none()
                && message.fluid.is_none()
                && !message.text.trim().is_empty()
                && crate::conversation_forks::Named::read().allows(
                    &record.backend,
                    &record.agent_id,
                    &record.session,
                )
        }
        View::Session => false,
    }
}

/// Something the user says goes to the worker without passing the front desk, as in a call. What
/// they wrote before goes first. `Err`: it could not, and what is said now is not kept.
pub(crate) async fn on_words_past_it(app: &App, member: &Arc<Member>) -> Result<(), ApiError> {
    let desk = &app.casual_director;
    let admission = lock_of(&desk.admissions, &member.record.agent_id);
    let _in_order = admission.lock().await;
    desk.make_way(app, member).await
}

/// Ingress for a plain user `/send` to an agent whose worker is busy.
///
/// Returns `None` when the front desk does not take this message, or the agent is idle with
/// nothing before the message. Otherwise the send is the front desk's: it admits the message,
/// answers `200` promptly and judges it afterwards. Normal dispatch is never reached.
///
/// A dropped HTTP connection must not part a message from the judgement it is owed.
pub(crate) async fn on_user_message(
    app: &App,
    member: &Arc<Member>,
    message: &Message,
    trace_named: bool,
    busy: Busy,
) -> Option<Result<SendResponse, ApiError>> {
    let (app, member, message) = (app.clone(), Arc::clone(member), message.clone());
    let taken = tokio::spawn(async move { take(&app, &member, &message, trace_named, busy).await });
    match taken.await {
        Ok(taken) => taken,
        Err(why) => Some(Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            why.to_string(),
        ))),
    }
}

async fn take(
    app: &App,
    member: &Arc<Member>,
    message: &Message,
    trace_named: bool,
    busy: Busy,
) -> Option<Result<SendResponse, ApiError>> {
    let desk = &app.casual_director;
    let agent_id = &member.record.agent_id;
    let admission = lock_of(&desk.admissions, agent_id);
    let _in_order = admission.lock().await;
    if !serves(app, member, message, busy) {
        return desk.make_way(app, member).await.err().map(Err);
    }
    let live_turn = (member.agent.view().status.live.as_ref()).map(|live| live.turn.0);
    // An idle worker takes the message itself, unless the user's earlier words are not handed
    // over yet: then it goes behind them.
    if live_turn.is_none() && !desk.has_in_flight_user(agent_id) {
        return None;
    }
    let trace_id = message.trace_id.clone().unwrap_or_default();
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
    // Sent again, it is judged where nobody does so yet.
    let is_owed = written
        || (!desk.flights.has(agent_id, &message.id)
            && (member.agent.undecided().await).is_ok_and(|left| left.contains(&message.id)));
    if is_owed {
        if let Some(turn) = live_turn
            && is_casual(app, member)
        {
            app.casual_director
                .watch_turn(app.clone(), Arc::clone(member), turn);
        }
        app.casual_director
            .spawn_user(app.clone(), Arc::clone(member), message.clone());
    }
    let mut answer = ack_response(member, trace_id, false);
    if let Busy::Asked(asked) = busy {
        answer.while_busy = Some(asked.name().to_owned());
    }
    Some(Ok(answer))
}

async fn process_user_message(app: App, member: Arc<Member>, flight: Flight) {
    let started = Instant::now();
    let elapsed_ms = || started.elapsed().as_millis() as u64;
    let mut reader = Reader::of(&app, &member);
    let mut not_carried_out: Vec<String> = Vec::new();
    let mut no_decision: Option<String> = None;
    loop {
        // None: the user wrote more before anything was chosen, and all of it is judged there.
        let Some(messages) = flight.messages() else {
            return;
        };
        let (Some(newest), judged) = (messages.last(), messages.len()) else {
            return;
        };
        let runs = member
            .agent
            .view()
            .status
            .live
            .as_ref()
            .map(|live| live.turn);
        if runs.is_none() || no_decision.is_some() {
            if !flight.choose(judged) {
                continue;
            }
            let trace = Trace {
                decision: match no_decision {
                    Some(_) => "fallback_wait_then_switch",
                    None => "worker_became_idle_dispatch",
                },
                mode: no_decision.as_ref().map(|_| "wait_then_switch"),
                detail: no_decision.as_deref(),
                elapsed_ms: elapsed_ms(),
                ..Trace::default()
            };
            emit_trace(&app, &member, &reader, newest, trace);
            // Nobody read them, so it is not known that they can wait: a worker that takes words
            // while it runs is given them now.
            let handed =
                hand_over_in_order(&app, &member, &flight, &messages, Work::WhenItCan).await;
            if handed
                && no_decision.is_some()
                && let Some(turn) = runs
                && waits(&member, newest).await
            {
                let ack = DeskReply {
                    id: front_desk::reply_id(&format!("received-{}", turn.0)),
                    beside: runs,
                    ..reply_to(&app, &member, newest, NO_DECISION_ACK.to_owned())
                };
                say(&app, &member, ack).await;
            }
            return;
        }
        let question = Question {
            incoming: incoming(&messages),
            not_carried_out: &not_carried_out,
            schema: decision::MESSAGE_SCHEMA,
            about_files: true,
        };
        let answer = tokio::select! {
            biased;
            () = flight.outgrown(judged) => continue,
            answer = reader.ask(&app, &member, &question) => answer,
        };
        let refused = match answer {
            Err(why) => {
                no_decision = Some(why);
                None
            }
            Ok((said, snapshot)) => match (decision::decision(&said), snapshot.live) {
                (Err(why), _) => Some(why),
                // It ended before the question was asked: the message is the worker's own.
                (_, None) => continue,
                (Ok(decision), Some(live)) => {
                    if !flight.choose(judged) {
                        continue;
                    }
                    let about = About {
                        flight: &flight,
                        messages: &messages,
                        newest,
                        reader: &reader,
                        live_turn: live.turn,
                        live_message_id: live.message_id,
                        live_trace_id: live.trace_id,
                        worker: snapshot.worker,
                        chose_before: not_carried_out.len(),
                        started,
                    };
                    let chose = decision.act.name();
                    match carry_out(&app, &member, about, decision).await {
                        Ok(()) => return,
                        Err(why) => {
                            // Something else gave them to the worker: a move, or a new start.
                            if is_settled(&member, &messages).await {
                                return;
                            }
                            let why = format!("You chose `{chose}`. {why}");
                            // What the user wrote since goes to the worker, and this before it.
                            if flight.is_overtaken() {
                                no_decision = Some(why.clone());
                            }
                            flight.choose_again();
                            Some(why)
                        }
                    }
                }
            },
        };
        not_carried_out.extend(refused);
        if not_carried_out.len() == CHOICES {
            no_decision = Some(not_carried_out.join(" "));
        }
        if let Some(why) = &no_decision {
            eprintln!(
                "clarp-host: the front desk of session {} decided nothing: {why}; what the user \
                 sent goes to the worker",
                member.record.session
            );
        }
    }
}

/// What the user wrote, as the front desk is told it: their newest words, and before them what
/// they sent just before and nobody has answered.
fn incoming(messages: &[Message]) -> Value {
    let told = |message: &Message| json!({"client_msg_id": message.id, "text": message.text});
    let Some((newest, before)) = messages.split_last() else {
        return Value::Null;
    };
    let mut incoming = told(newest);
    incoming["event"] = json!("user_message");
    if !before.is_empty() {
        incoming["sent_just_before"] = before.iter().map(told).collect();
    }
    incoming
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
