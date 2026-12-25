//! Shift-Left Track C (`ConversationDirector`): fluid raw-compute conversation orchestration
//! over Pod's lossless trajectory log and deterministic single-writer Physics.
//!
//! Zero domain heuristics, zero English preamble scrubbers, zero hardcoded weak models:
//! inherits the agent's configured frontier backend/model and runs strictly read-only via
//! `once::read_on`. Read-only inference runs concurrently across bursts to eliminate head-of-line
//! blocking, while what they decide reaches the worker in the order the user wrote.
//!
//! The conversation's log is the only memory. The front desk reads the chat from it
//! ([`snapshot`]) and the worker is told from it what was said in its name
//! ([`clarp_kernel::front_desk`]); neither hands the other a paraphrase.

pub mod actions;
mod codex_warm;
pub mod config;
mod execute;
mod flights;
mod patience;
mod policy;
mod progress;
mod progress_dedup;
mod snapshot;
mod workspace;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use clarp_backend::Reading;
use clarp_kernel::chat_view::View;
use clarp_kernel::conversation::Message;
use clarp_protocol::responses::SendResponse;

use crate::edge::{ApiError, App};
use crate::fleet::Member;

use self::actions::{ACTION_SCHEMA, UrgentKind, parse_director_decision};
use self::execute::{About, TakenBack, Work, execute_action, hand_over_in_order, say, withdraw};
use self::flights::{Flight, Flights};
use self::policy::{NOT_TAKEN_BACK_ACK, Running, TOO_LATE_ACK, settle_not_taken_back, settle_user};
use self::progress::WatchState;
use self::snapshot::collect_snapshot;
pub use self::snapshot::{
    DirectorEvent, QueuedRequest, TrajectorySnapshot, TrajectoryTurn, WorkerSnapshot,
};
pub use self::workspace::{WorkspaceFile, WorkspaceSnapshot};

pub(super) const SYSTEM_PROMPT: &str = include_str!("prompt.md");
pub(super) const DIRECTOR_TIMEOUT: Duration = Duration::from_secs(20);
/// Said when the front desk gave no decision: the message waits for the worker, and its user
/// is told so instead of hearing nothing.
const NO_DECISION_ACK: &str = "Got your message. I'll come back to it as soon as I can.";

/// Per-session coordinator for busy `View::Casual` ConversationDirector turns and progress
/// heartbeats. Read-only `ConversationDirector` inference runs concurrently across user message
/// bursts so direct questions never suffer head-of-line queueing delays, while mutating worker
/// operations (`SteerOrPivot` / fallback dispatch) are strictly serialized per agent session.
#[derive(Default)]
pub struct Desk {
    /// Per-agent async mutex: one attempt to hand a message to the worker, or giving one up.
    /// Never held while anything is waited for: the agent itself does one thing at a time.
    worker_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Per-agent async mutex: messages are numbered in the order the log took them.
    admissions: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The user's messages that are not dealt with yet; progress heartbeats yield to them.
    flights: Arc<Flights>,
    /// Tracks `(turn_id, last_visible, last_check)` per `agent_id` for the progress heartbeat.
    watched_turns: Mutex<HashMap<String, WatchState>>,
    /// Persistent strictly read-only `codex app-server` pool eliminating cold CLI boot on Codex.
    codex_warm: codex_warm::CodexWarmPool,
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

pub(super) struct Trace<'a> {
    pub(super) turn_id: Option<u64>,
    pub(super) worker_steerable: bool,
    pub(super) decision: &'a str,
    pub(super) mode: Option<&'a str>,
    pub(super) degraded_from: Option<&'a str>,
    pub(super) detail: Option<&'a str>,
    pub(super) elapsed_ms: u64,
}

/// Builds the read-only `Reading` for `ConversationDirector`, applying any explicit
/// `CLARP_CASUAL_DIRECTOR_*` / `CASUAL_DIRECTOR_*` override or fast front-desk defaults.
pub fn build_reading(snapshot: &TrajectorySnapshot, event: &DirectorEvent) -> Reading {
    let target = config::DirectorTarget::from_env(&snapshot.backend, &snapshot.model, false);
    build_reading_for_target(snapshot, event, &target)
}

pub(super) fn build_reading_for_target(
    snapshot: &TrajectorySnapshot,
    event: &DirectorEvent,
    target: &config::DirectorTarget,
) -> Reading {
    let payload = serde_json::json!({
        "snapshot": snapshot,
        "incoming": event,
    });
    Reading {
        instructions: SYSTEM_PROMPT.to_owned(),
        asked: payload.to_string(),
        schema: ACTION_SCHEMA.to_owned(),
        model: target.model.clone(),
        effort: target.effort.clone(),
        read_dir: None,
        web: false,
    }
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
/// message cleanly, returns HTTP `200` promptly, and runs the `ConversationDirector` asynchronously
/// — NEVER falling through to normal dispatch's destructive `take_over`.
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
    let view = member.agent.view();
    let Some(live) = view.status.live.as_ref() else {
        emit_trace(
            &app,
            &member,
            message,
            Trace {
                turn_id: None,
                worker_steerable: false,
                decision: "worker_became_idle_dispatch",
                mode: None,
                degraded_from: None,
                detail: None,
                elapsed_ms: started.elapsed().as_millis() as u64,
            },
        );
        hand_over_in_order(&app, &member, &flight, Work::WhenItCan).await;
        return;
    };
    let live_turn = live.turn.0;
    let live_message_id = live.message_id.clone();
    let live_trace_id = live.trace_id.clone();
    let snapshot = collect_snapshot(&member, live, true).await;
    let running = Running {
        for_the_chat: snapshot.worker.for_the_chat,
        steerable: snapshot.worker.worker_steerable,
    };
    let event = DirectorEvent::UserMessage {
        client_msg_id: message.id.clone(),
        text: message.text.clone(),
    };
    let target = config::DirectorTarget::from_env(
        &member.record.backend,
        &member.record.model,
        member.record.bound(),
    );
    let mut reading = build_reading_for_target(&snapshot, &event, &target);
    let cwd = PathBuf::from(&member.record.cwd);
    // Only enable read-only workspace tools (e.g. Claude `Read,Glob,Grep` in `plan` mode) when
    // the workspace snapshot was truncated; when every text file is already inlined, omitting
    // tool schemas eliminates redundant tool-call roundtrips and keeps direct answers sub-5s.
    if cwd.is_dir() && snapshot.workspace.as_ref().is_none_or(|ws| ws.truncated) {
        reading.read_dir = Some(cwd);
    }
    let decided = run_director_read(&app, &member, &target, &reading, DIRECTOR_TIMEOUT)
        .await
        .and_then(|raw| parse_director_decision(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match decided {
        Ok(mut decision) => {
            // Only what the front desk was shown to wait can be taken back. A request that has
            // been taken up since is running work, and the user does not want it.
            let queued = &snapshot.worker.queued_requests;
            decision
                .takes_back
                .retain(|id| queued.iter().any(|one| one.id == *id));
            let mut about = About {
                flight: &flight,
                live_turn,
                live_message_id,
                live_trace_id,
                running,
            };
            let taken_back = if decision.takes_back.is_empty() {
                TakenBack::Done
            } else {
                withdraw(&member, &decision.takes_back).await
            };
            let settled = match taken_back {
                TakenBack::Done => settle_user(decision, about.running),
                TakenBack::InWork(turn) => {
                    decision.corrects_running_work = true;
                    about.live_turn = turn;
                    // Of that turn, or of none if it has ended since: never of the one before.
                    let view = member.agent.view();
                    let live = view.status.live.as_ref().filter(|l| l.turn.0 == turn);
                    about.live_message_id = live.map_or_else(String::new, |l| l.message_id.clone());
                    about.live_trace_id = live.and_then(|l| l.trace_id.clone());
                    if let Some(live) = live {
                        about.running.for_the_chat = snapshot::for_the_chat(&member, live);
                    }
                    settle_user(decision, about.running)
                }
                TakenBack::TooLate => {
                    settle_not_taken_back(&decision, TOO_LATE_ACK, "taken_back_too_late")
                }
                TakenBack::Unavailable => {
                    settle_not_taken_back(&decision, NOT_TAKEN_BACK_ACK, "take_back_unavailable")
                }
            };
            execute_action(&app, &member, about, settled, elapsed_ms).await;
        }
        Err(why) => {
            eprintln!(
                "clarp-host: casual-director error for session {} (turn {}, steerable={}): {why}; the message goes to the worker",
                member.record.session, live_turn, running.steerable
            );
            emit_trace(
                &app,
                &member,
                message,
                Trace {
                    turn_id: Some(live_turn),
                    worker_steerable: running.steerable,
                    decision: "fallback_wait_then_switch",
                    mode: Some("wait_then_switch"),
                    degraded_from: None,
                    detail: Some(&why),
                    elapsed_ms,
                },
            );
            let ack = NO_DECISION_ACK.to_owned();
            say(&app, &member, message, ack, message.trace_id.clone()).await;
            // Nobody read it, so it is not known to be able to wait: a worker that takes words
            // while it runs is given it now.
            hand_over_in_order(&app, &member, &flight, Work::WhenItCan).await;
        }
    }
}

pub(super) async fn run_director_read(
    app: &App,
    member: &Member,
    target: &config::DirectorTarget,
    reading: &Reading,
    timeout: Duration,
) -> Result<String, String> {
    if target.backend == "codex"
        && !member.record.bound()
        && let Ok(answer) = app
            .casual_director
            .codex_warm
            .read(app, &member.record.agent_id, reading, timeout)
            .await
    {
        return Ok(answer);
    }
    crate::once::read_on(app, &target.backend, reading, timeout)
        .await
        .map_err(|why| why.words())
}

fn emit_trace(app: &App, member: &Member, incoming: &Message, trace: Trace<'_>) {
    emit_trace_raw(
        app,
        member,
        incoming.client_id(),
        incoming.trace_id.as_deref().unwrap_or(""),
        trace,
    );
}

pub(super) fn emit_trace_raw(
    app: &App,
    member: &Member,
    client_msg_id: &str,
    trace_id: &str,
    trace: Trace<'_>,
) {
    let target = config::DirectorTarget::from_env(
        &member.record.backend,
        &member.record.model,
        member.record.bound(),
    );
    app.hub.publish(
        serde_json::json!({
            "type": "casual-director-decision",
            "agent_id": member.record.agent_id,
            "session": member.record.session,
            "client_msg_id": client_msg_id,
            "trace_id": trace_id,
            "turn_id": trace.turn_id,
            "worker_steerable": trace.worker_steerable,
            "director_backend": target.backend,
            "director_model": target.model,
            "director_effort": target.effort,
            "decision": trace.decision,
            "mode": trace.mode,
            "degraded_from": trace.degraded_from,
            "detail": trace.detail,
            "elapsed_ms": trace.elapsed_ms,
        }),
        app.clock.now_ms(),
    );
}

pub(super) fn urgent_kind_name(kind: UrgentKind) -> &'static str {
    match kind {
        UrgentKind::Milestone => "milestone",
        UrgentKind::Blocker => "blocker",
        UrgentKind::Decision => "decision",
        UrgentKind::Final => "final",
    }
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn reading_inherits_configured_frontier_model_and_preserves_lossless_trajectory() {
        let long_msg = "x".repeat(1_200);
        let snapshot = TrajectorySnapshot {
            session: "shop".into(),
            backend: "codex".into(),
            model: "gpt-6.3-astra".into(),
            published_chat_turns: vec![TrajectoryTurn {
                role: "user".into(),
                text: long_msg.clone(),
                ts_ms: 1_700_000_000_000,
                became: None,
            }],
            worker: WorkerSnapshot {
                busy: true,
                for_the_chat: true,
                worker_steerable: false,
                turn_id: Some(7),
                pid: Some(4242),
                active_brief: Some("Run replay".into()),
                tool_count: 2,
                running_tools: vec!["Bash: python3 replay.py".into()],
                recent_tools: vec!["Bash: python3 replay.py (Running)".into()],
                in_flight_worker_commentary: vec!["Batch 8 complete".into()],
                queued_requests: vec![QueuedRequest {
                    id: "u-readme".into(),
                    text: "Then the README.".into(),
                }],
                edited_files: vec!["limits.py".into()],
                git_status_short: "M limits.py".into(),
            },
            workspace: Some(WorkspaceSnapshot {
                files: vec!["auth.py".into()],
                inline_files: vec![WorkspaceFile {
                    path: "auth.py".into(),
                    lines: 1,
                    content: "1: return token[\"expires\"] >= now".into(),
                }],
                truncated: false,
            }),
        };
        let event = DirectorEvent::UserMessage {
            client_msg_id: "msg-1".into(),
            text: "which batch is it on?".into(),
        };
        let reading = build_reading(&snapshot, &event);
        assert_eq!(reading.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(reading.effort.as_deref(), Some("low"));
        assert!(reading.asked.contains(&long_msg));
        let asked: serde_json::Value = serde_json::from_str(&reading.asked).unwrap();
        let given = &asked["snapshot"];
        assert_eq!(given["published_chat_turns"].as_array().unwrap().len(), 1);
        assert!(
            !given["published_chat_turns"]
                .to_string()
                .contains("Batch 8 complete"),
            "what the user has not seen is never given as part of the chat"
        );
        assert_eq!(
            given["worker"]["in_flight_worker_commentary"][0],
            "Batch 8 complete"
        );
        assert!(reading.asked.contains("\"worker_steerable\":false"));
        assert!(reading.asked.contains("auth.py"));
        assert!(reading.instructions.contains("ConversationDirector"));
        let model_lower = reading.model.as_deref().unwrap_or_default().to_lowercase();
        assert!(!model_lower.contains("haiku"));
        assert!(!model_lower.contains("flash"));
        assert!(!model_lower.contains("mini"));
        assert_eq!(progress::compact_tail("hello", 10), "hello");
        assert_eq!(progress::compact_tail("abcdef", 3), "def");
    }
}
