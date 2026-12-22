//! Shift-Left Track C (`ConversationDirector`): fluid raw-compute conversation orchestration
//! over Pod's lossless trajectory log and deterministic single-writer Physics.
//!
//! Zero domain heuristics, zero English preamble scrubbers, zero hardcoded weak models:
//! inherits the agent's configured frontier backend/model and runs read-only via `once::read_on`.

pub mod actions;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use clarp_actor::conversation::Which;
use clarp_backend::Reading;
use clarp_kernel::chat_view::View;
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::turn::{Admission, Origin};
use clarp_kernel::while_busy::WhileBusy;
use clarp_protocol::responses::SendResponse;
use serde::Serialize;
use tokio::sync::mpsc;

use crate::agent::Busy;
use crate::edge::{ApiError, App};
use crate::fleet::Member;

use self::actions::{
    ACTION_SCHEMA, CancelOutcome, CancelSignal, DirectorAction, PivotMode, UrgentKind,
    hard_cancel_ack, parse_director_action,
};

const SYSTEM_PROMPT: &str = include_str!("prompt.md");
const DIRECTOR_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const TRAJECTORY_LIMIT: usize = 24;
const STDOUT_TAIL_BYTES: usize = 2_000;
const DEFAULT_PROGRESS_INTERVAL_MS: u64 = 22_000;

enum QueuedJob {
    UserMessage {
        app: App,
        member: Arc<Member>,
        message: Message,
    },
    ProgressCheck {
        app: App,
        member: Arc<Member>,
        turn_id: u64,
        trace_id: Option<String>,
        elapsed_secs: u64,
        tool_count: u64,
        seq: u64,
    },
}

/// Per-session serialized async queue and progress-heartbeat coordinator for busy `View::Casual`
/// ConversationDirector turns. Keeps HTTP `/send` snappy while preserving strict FIFO ordering
/// per agent session and emitting periodic progress updates on long-running turns.
#[derive(Default)]
pub struct Desk {
    sessions: Mutex<HashMap<String, mpsc::UnboundedSender<QueuedJob>>>,
    /// Tracks `(turn_id, last_user_visible_instant)` per `agent_id` so each live turn has at most
    /// one progress-heartbeat watcher and any visible message resets the heartbeat clock.
    watched_turns: Mutex<HashMap<String, (u64, Instant)>>,
}

impl Desk {
    fn enqueue_job(&self, agent_id: String, job: QueuedJob) {
        let mut job = Some(job);
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tx) = sessions.get(&agent_id)
            && let Some(item) = job.take()
        {
            match tx.send(item) {
                Ok(()) => return,
                Err(mpsc::error::SendError(returned)) => job = Some(returned),
            }
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        if let Some(item) = job {
            let _ = tx.send(item);
        }
        sessions.insert(agent_id, tx);
        drop(sessions);
        tokio::spawn(async move {
            while let Some(next) = rx.recv().await {
                match next {
                    QueuedJob::UserMessage {
                        app,
                        member,
                        message,
                    } => process_queued(app, member, message).await,
                    QueuedJob::ProgressCheck {
                        app,
                        member,
                        turn_id,
                        trace_id,
                        elapsed_secs,
                        tool_count,
                        seq,
                    } => {
                        process_progress_check(
                            app,
                            member,
                            turn_id,
                            trace_id,
                            elapsed_secs,
                            tool_count,
                            seq,
                        )
                        .await;
                    }
                }
            }
        });
    }

    fn enqueue(&self, app: App, member: Arc<Member>, message: Message) {
        let agent_id = member.record.agent_id.clone();
        self.note_visible(&agent_id);
        self.enqueue_job(
            agent_id,
            QueuedJob::UserMessage {
                app,
                member,
                message,
            },
        );
    }

    /// Resets the progress-heartbeat quiet timer whenever a user-visible message is admitted or
    /// emitted for this agent.
    pub(crate) fn note_visible(&self, agent_id: &str) {
        let mut watched = self
            .watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, last_visible)) = watched.get_mut(agent_id) {
            *last_visible = Instant::now();
        }
    }

    /// Starts a pure deterministic progress-heartbeat timer for a busy `View::Casual` turn.
    /// Idempotent per `(agent_id, turn_id)`: at most one watcher runs for a given live turn.
    pub(crate) fn watch_turn(&self, app: App, member: Arc<Member>, turn_id: u64) {
        let agent_id = member.record.agent_id.clone();
        let started_at = Instant::now();
        {
            let mut watched = self
                .watched_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if watched.get(&agent_id).is_some_and(|(t, _)| *t == turn_id) {
                return;
            }
            watched.insert(agent_id.clone(), (turn_id, started_at));
        }
        let interval = progress_heartbeat_interval();
        let poll_step = (interval / 4).clamp(Duration::from_millis(50), Duration::from_secs(2));
        tokio::spawn(async move {
            let (mut last_revision, mut last_tools) = {
                let initial_view = member.agent.view();
                let initial_status = &initial_view.status;
                (
                    initial_status.head_revision,
                    initial_status
                        .live
                        .as_ref()
                        .map_or(0, |live| live.tool_count),
                )
            };
            let mut seq = 0u64;
            loop {
                tokio::time::sleep(poll_step).await;
                if !is_casual(&app, &member) {
                    break;
                }
                let view = member.agent.view();
                let status = &view.status;
                let Some(live) = status.live.as_ref() else {
                    break;
                };
                if live.turn.0 != turn_id {
                    break;
                }
                let last_visible = {
                    let watched = app
                        .casual_director
                        .watched_turns
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match watched.get(&agent_id) {
                        Some((t, at)) if *t == turn_id => *at,
                        _ => break,
                    }
                };
                if last_visible.elapsed() < interval {
                    continue;
                }
                let has_new_activity =
                    status.head_revision > last_revision || live.tool_count > last_tools;
                if !has_new_activity {
                    continue;
                }
                last_revision = status.head_revision;
                last_tools = live.tool_count;
                seq += 1;
                app.casual_director.note_visible(&agent_id);
                app.casual_director.enqueue_job(
                    agent_id.clone(),
                    QueuedJob::ProgressCheck {
                        app: app.clone(),
                        member: Arc::clone(&member),
                        turn_id,
                        trace_id: live.trace_id.clone(),
                        elapsed_secs: started_at.elapsed().as_secs(),
                        tool_count: u64::from(live.tool_count),
                        seq,
                    },
                );
            }
            let mut watched = app
                .casual_director
                .watched_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if watched.get(&agent_id).is_some_and(|(t, _)| *t == turn_id) {
                watched.remove(&agent_id);
            }
        });
    }
}

fn progress_heartbeat_interval() -> Duration {
    std::env::var("CLARP_CASUAL_PROGRESS_INTERVAL_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms >= 50)
        .map_or_else(
            || Duration::from_millis(DEFAULT_PROGRESS_INTERVAL_MS),
            Duration::from_millis,
        )
}

/// Event handed to the `ConversationDirector`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DirectorEvent {
    UserMessage {
        client_msg_id: String,
        text: String,
    },
    WorkerEvent {
        kind: String,
        detail: String,
    },
    ProgressCheck {
        mode: &'static str,
        elapsed_secs: u64,
        tool_count: u64,
    },
}

/// Lossless trajectory turn (never truncated at 600 chars).
#[derive(Debug, Clone, Serialize)]
pub struct TrajectoryTurn {
    pub role: String,
    pub text: String,
    pub ts_ms: i64,
}

/// Snapshot of the single-writer worker's live state.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkerSnapshot {
    pub busy: bool,
    pub worker_steerable: bool,
    pub turn_id: Option<u64>,
    pub pid: Option<u32>,
    pub active_brief: Option<String>,
    pub stdout_tail: String,
    pub git_status_short: String,
}

/// Full read-only context passed to the frontier model.
#[derive(Debug, Clone, Serialize)]
pub struct TrajectorySnapshot {
    pub session: String,
    pub backend: String,
    pub model: String,
    pub turns: Vec<TrajectoryTurn>,
    pub worker: WorkerSnapshot,
}

struct Trace<'a> {
    turn_id: Option<u64>,
    worker_steerable: bool,
    decision: &'a str,
    mode: Option<&'a str>,
    degraded_from: Option<&'a str>,
    detail: Option<&'a str>,
    elapsed_ms: u64,
}

/// Builds the read-only `Reading` that inherits the agent's configured frontier model
/// with low reasoning effort so busy routing decisions stay fast without swapping to a weak model.
pub fn build_reading(snapshot: &TrajectorySnapshot, event: &DirectorEvent) -> Reading {
    let payload = serde_json::json!({
        "snapshot": snapshot,
        "incoming": event,
    });
    let model = (!snapshot.model.trim().is_empty()).then(|| snapshot.model.clone());
    Reading {
        instructions: SYSTEM_PROMPT.to_owned(),
        asked: payload.to_string(),
        schema: ACTION_SCHEMA.to_owned(),
        model,
        effort: Some("low".to_owned()),
    }
}

/// Returns true when this agent is configured for Casual Conversation Mode (`View::Casual`).
pub(crate) fn is_casual(app: &App, member: &Member) -> bool {
    let directory = app.fleet.directory();
    crate::chat_view::preference(&directory, &member.record.agent_id) == View::Casual
}

/// Ingress for a plain user `/send` on a `View::Casual` agent while a worker turn is active.
///
/// Returns `None` only when the agent is not in `View::Casual` or is currently idle.
/// Once a `View::Casual` agent is busy, this ingress ALWAYS owns the send: it admits the user
/// message cleanly, returns HTTP `200` promptly, and runs the `ConversationDirector` asynchronously
/// in strict per-session order — NEVER falling through to normal dispatch's destructive `take_over`.
pub(crate) async fn on_user_message(
    app: &App,
    member: &Arc<Member>,
    message: &Message,
    trace_named: bool,
) -> Option<Result<SendResponse, ApiError>> {
    if !is_casual(app, member) {
        return None;
    }
    let live_turn = member.agent.view().status.live.as_ref()?.turn.0;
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
    if written {
        app.casual_director
            .watch_turn(app.clone(), Arc::clone(member), live_turn);
        app.casual_director
            .enqueue(app.clone(), Arc::clone(member), message.clone());
    }
    Some(Ok(ack_response(member, trace_id, false)))
}

async fn process_queued(app: App, member: Arc<Member>, message: Message) {
    let started = Instant::now();
    let view = member.agent.view();
    let Some(live) = view.status.live.as_ref() else {
        emit_trace(
            &app,
            &member,
            &message,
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
        let _ = dispatch_worker(&app, &member, &message, message.text.clone(), Busy::Unasked).await;
        return;
    };
    let live_turn = live.turn.0;
    let live_message_id = live.message_id.clone();
    let worker_steerable = member
        .agent
        .queue()
        .await
        .map(|(_, state)| state.steerable)
        .unwrap_or(false);
    let snapshot = collect_snapshot(&member, live_turn, &live_message_id, worker_steerable).await;
    let event = DirectorEvent::UserMessage {
        client_msg_id: message.id.clone(),
        text: message.text.clone(),
    };
    let reading = build_reading(&snapshot, &event);
    let decided = crate::once::read_on(&app, &member.record.backend, &reading, DIRECTOR_TIMEOUT)
        .await
        .map_err(|why| why.words())
        .and_then(|raw| parse_director_action(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match decided {
        Ok(action) => {
            execute_action(
                &app,
                &member,
                &message,
                live_turn,
                worker_steerable,
                action,
                elapsed_ms,
            )
            .await;
        }
        Err(why) => {
            eprintln!(
                "clarp-host: casual-director error for session {} (turn {}, steerable={}): {why}; degrading to wait_then_switch",
                member.record.session, live_turn, worker_steerable
            );
            emit_trace(
                &app,
                &member,
                &message,
                Trace {
                    turn_id: Some(live_turn),
                    worker_steerable,
                    decision: "fallback_wait_then_switch",
                    mode: Some("wait_then_switch"),
                    degraded_from: None,
                    detail: Some(&why),
                    elapsed_ms,
                },
            );
            let _ = dispatch_worker(
                &app,
                &member,
                &message,
                message.text.clone(),
                Busy::Asked(WhileBusy::AfterTurn),
            )
            .await;
        }
    }
}

async fn process_progress_check(
    app: App,
    member: Arc<Member>,
    turn_id: u64,
    trace_id: Option<String>,
    elapsed_secs: u64,
    tool_count: u64,
    seq: u64,
) {
    let started = Instant::now();
    if !is_casual(&app, &member) {
        return;
    }
    let view = member.agent.view();
    let Some(live) = view.status.live.as_ref().filter(|l| l.turn.0 == turn_id) else {
        return;
    };
    let live_message_id = live.message_id.clone();
    let worker_steerable = member
        .agent
        .queue()
        .await
        .map(|(_, state)| state.steerable)
        .unwrap_or(false);
    let snapshot = collect_snapshot(&member, turn_id, &live_message_id, worker_steerable).await;
    let event = DirectorEvent::ProgressCheck {
        mode: "progress_check",
        elapsed_secs,
        tool_count,
    };
    let reading = build_reading(&snapshot, &event);
    let decided = crate::once::read_on(&app, &member.record.backend, &reading, DIRECTOR_TIMEOUT)
        .await
        .map_err(|why| why.words())
        .and_then(|raw| parse_director_action(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    // Re-check that the turn is still live before emitting an interim progress update.
    if !member
        .agent
        .view()
        .status
        .live
        .as_ref()
        .is_some_and(|l| l.turn.0 == turn_id)
    {
        return;
    }
    let synthetic_client_id = format!("progress-{turn_id}-{seq}");
    let reply_id = format!("director-progress-{turn_id}-{seq}");
    match decided {
        Ok(DirectorAction::SurfaceUrgent { text, kind }) => {
            app.casual_director.note_visible(&member.record.agent_id);
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_surface_urgent",
                    mode: Some(urgent_kind_name(kind)),
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
            let _ = member.agent.casual_reply(reply_id, text, trace_id).await;
        }
        Ok(DirectorAction::ReplyNow { text }) => {
            app.casual_director.note_visible(&member.record.agent_id);
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_reply_now",
                    mode: None,
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
            let _ = member.agent.casual_reply(reply_id, text, trace_id).await;
        }
        Ok(DirectorAction::HoldSilent { reason }) => {
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_hold_silent",
                    mode: None,
                    degraded_from: None,
                    detail: Some(&reason),
                    elapsed_ms,
                },
            );
        }
        Ok(DirectorAction::SteerOrPivot { .. }) => {
            // Progress checks are strictly read-only and never steer or cancel the worker.
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_ignored_steer",
                    mode: None,
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
        }
        Err(why) => {
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_error",
                    mode: None,
                    degraded_from: None,
                    detail: Some(&why),
                    elapsed_ms,
                },
            );
        }
    }
}

async fn collect_snapshot(
    member: &Member,
    turn_id: u64,
    live_message_id: &str,
    worker_steerable: bool,
) -> TrajectorySnapshot {
    let mut turns = Vec::new();
    let mut active_brief = None;
    let mut stdout_tail = String::new();
    if let Ok(page) = member.agent.tail(TRAJECTORY_LIMIT, Which::All).await {
        for item in &page.entries {
            match &item.entry {
                Entry::Message(msg) => {
                    if msg.id == live_message_id {
                        active_brief = Some(msg.text.clone());
                    }
                    turns.push(TrajectoryTurn {
                        role: "user".to_owned(),
                        text: msg.text.clone(),
                        ts_ms: item.ts_ms,
                    });
                }
                Entry::Reply(reply) => {
                    if reply.turn == turn_id && !reply.text.is_empty() {
                        stdout_tail.clone_from(&reply.text);
                    }
                    turns.push(TrajectoryTurn {
                        role: "assistant".to_owned(),
                        text: reply.text.clone(),
                        ts_ms: item.ts_ms,
                    });
                }
                Entry::Note(note) => {
                    turns.push(TrajectoryTurn {
                        role: "assistant".to_owned(),
                        text: note.text.clone(),
                        ts_ms: item.ts_ms,
                    });
                }
                Entry::Notice(notice) => {
                    turns.push(TrajectoryTurn {
                        role: "assistant".to_owned(),
                        text: notice.text.clone(),
                        ts_ms: item.ts_ms,
                    });
                }
                _ => {}
            }
        }
    }
    let cwd = member.record.cwd.clone();
    let git_status_short = tokio::task::spawn_blocking(move || capture_git_status(Path::new(&cwd)))
        .await
        .unwrap_or_default();
    TrajectorySnapshot {
        session: member.record.session.clone(),
        backend: member.record.backend.clone(),
        model: member.record.model.clone(),
        turns,
        worker: WorkerSnapshot {
            busy: true,
            worker_steerable,
            turn_id: Some(turn_id),
            pid: None,
            active_brief,
            stdout_tail: compact_tail(&stdout_tail, STDOUT_TAIL_BYTES),
            git_status_short,
        },
    }
}

fn compact_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn capture_git_status(cwd: &Path) -> String {
    clarp_child::command("git")
        .args(["status", "--short"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

async fn execute_action(
    app: &App,
    member: &Arc<Member>,
    incoming: &Message,
    live_turn: u64,
    worker_steerable: bool,
    action: DirectorAction,
    elapsed_ms: u64,
) {
    let reply_id = format!("director-{}", incoming.id);
    let trace_id = incoming.trace_id.clone();
    match action {
        DirectorAction::ReplyNow { text } => {
            app.casual_director.note_visible(&member.record.agent_id);
            emit_trace(
                app,
                member,
                incoming,
                Trace {
                    turn_id: Some(live_turn),
                    worker_steerable,
                    decision: "reply_now",
                    mode: None,
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
            let _ = member.agent.casual_reply(reply_id, text, trace_id).await;
        }
        DirectorAction::HoldSilent { reason } => {
            emit_trace(
                app,
                member,
                incoming,
                Trace {
                    turn_id: Some(live_turn),
                    worker_steerable,
                    decision: "hold_silent",
                    mode: None,
                    degraded_from: None,
                    detail: Some(&reason),
                    elapsed_ms,
                },
            );
        }
        DirectorAction::SurfaceUrgent { text, kind } => {
            app.casual_director.note_visible(&member.record.agent_id);
            emit_trace(
                app,
                member,
                incoming,
                Trace {
                    turn_id: Some(live_turn),
                    worker_steerable,
                    decision: "surface_urgent",
                    mode: Some(urgent_kind_name(kind)),
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
            let _ = member.agent.casual_reply(reply_id, text, trace_id).await;
        }
        DirectorAction::SteerOrPivot {
            mode,
            updated_brief,
            user_ack,
        } => {
            // Hard Safety Invariant: if the worker is not steerable, NEVER forward a `steer`
            // request into `WhileBusy::Steer` (which degrades to destructive `take_over`).
            let (effective_mode, degraded_from) = if mode == PivotMode::Steer && !worker_steerable {
                (PivotMode::WaitThenSwitch, Some("steer"))
            } else {
                (mode, None)
            };
            emit_trace(
                app,
                member,
                incoming,
                Trace {
                    turn_id: Some(live_turn),
                    worker_steerable,
                    decision: "steer_or_pivot",
                    mode: Some(pivot_mode_name(effective_mode)),
                    degraded_from,
                    detail: None,
                    elapsed_ms,
                },
            );
            match effective_mode {
                PivotMode::Steer => {
                    if let Some(ack) = user_ack.filter(|s| !s.trim().is_empty()) {
                        app.casual_director.note_visible(&member.record.agent_id);
                        let _ = member
                            .agent
                            .casual_reply(reply_id, ack, trace_id.clone())
                            .await;
                    }
                    // `Busy::Unasked` steers into the running turn while steerable and queues
                    // non-destructively if steerability flips in the meantime — never `TakeOver`.
                    let _ =
                        dispatch_worker(app, member, incoming, updated_brief, Busy::Unasked).await;
                }
                PivotMode::WaitThenSwitch => {
                    if let Some(ack) = user_ack.filter(|s| !s.trim().is_empty()) {
                        app.casual_director.note_visible(&member.record.agent_id);
                        let _ = member
                            .agent
                            .casual_reply(reply_id, ack, trace_id.clone())
                            .await;
                    }
                    let _ = dispatch_worker(
                        app,
                        member,
                        incoming,
                        updated_brief,
                        Busy::Asked(WhileBusy::AfterTurn),
                    )
                    .await;
                }
                PivotMode::HardCancelAndRestart => {
                    let _ = member.agent.stop("casual-director".to_owned()).await;
                    let outcome = wait_for_turn_exit(member, live_turn, CANCEL_WAIT_TIMEOUT).await;
                    if let Some(ack) = hard_cancel_ack(outcome, user_ack.as_deref()) {
                        app.casual_director.note_visible(&member.record.agent_id);
                        let _ = member
                            .agent
                            .casual_reply(reply_id, ack, trace_id.clone())
                            .await;
                    }
                    if outcome.is_exited() {
                        let _ = dispatch_worker(
                            app,
                            member,
                            incoming,
                            updated_brief,
                            Busy::Asked(WhileBusy::TakeOver),
                        )
                        .await;
                    }
                }
            }
        }
    }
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

fn emit_trace_raw(
    app: &App,
    member: &Member,
    client_msg_id: &str,
    trace_id: &str,
    trace: Trace<'_>,
) {
    app.hub.publish(
        serde_json::json!({
            "type": "casual-director-decision",
            "agent_id": member.record.agent_id,
            "session": member.record.session,
            "client_msg_id": client_msg_id,
            "trace_id": trace_id,
            "turn_id": trace.turn_id,
            "worker_steerable": trace.worker_steerable,
            "decision": trace.decision,
            "mode": trace.mode,
            "degraded_from": trace.degraded_from,
            "detail": trace.detail,
            "elapsed_ms": trace.elapsed_ms,
        }),
        app.clock.now_ms(),
    );
}

fn pivot_mode_name(mode: PivotMode) -> &'static str {
    match mode {
        PivotMode::Steer => "steer",
        PivotMode::WaitThenSwitch => "wait_then_switch",
        PivotMode::HardCancelAndRestart => "hard_cancel_and_restart",
    }
}

fn urgent_kind_name(kind: UrgentKind) -> &'static str {
    match kind {
        UrgentKind::Milestone => "milestone",
        UrgentKind::Blocker => "blocker",
        UrgentKind::Decision => "decision",
        UrgentKind::Final => "final",
    }
}

async fn wait_for_turn_exit(member: &Member, turn_id: u64, timeout: Duration) -> CancelOutcome {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let view = member.agent.view();
        let status = &view.status;
        let still_live = status
            .live
            .as_ref()
            .is_some_and(|live| live.turn.0 == turn_id);
        let still_lingering = status
            .lingering_turn
            .is_some_and(|lingering| lingering.0 == turn_id);
        if !still_live && !still_lingering {
            return CancelOutcome::Exited {
                signal: CancelSignal::SigTerm,
                elapsed_ms: started.elapsed().as_millis() as u64,
            };
        }
        if Instant::now() >= deadline {
            return CancelOutcome::TimedOut {
                elapsed_ms: started.elapsed().as_millis() as u64,
            };
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn dispatch_worker(
    app: &App,
    member: &Arc<Member>,
    incoming: &Message,
    updated_brief: String,
    busy: Busy,
) -> Option<()> {
    let mut forwarded = incoming.clone();
    forwarded.id = format!("director-work-{}", incoming.id);
    forwarded.marked = false;
    forwarded.unminted = true;
    forwarded.text = updated_brief;
    // Internal worker steering/follow-up brief: never emitted as a second visible User bubble
    // in `/log?view=casual` or `/log?view=conversation`.
    forwarded.origin = Origin::Trigger {
        name: "casual-director".to_owned(),
    };
    let marks = clarp_actor::Marks {
        coordination: None,
        trace_named: false,
        user_word: false,
        wait_for_turn: matches!(busy, Busy::Asked(WhileBusy::AfterTurn)),
        helper_receipt: None,
    };
    let sent = app
        .fleet
        .send_with_handoff(member, forwarded, Admission::Queue, None, marks, busy)
        .await
        .ok()?
        .ok()?;
    if let Some(turn) = sent.turn
        && is_casual(app, member)
    {
        app.casual_director
            .watch_turn(app.clone(), Arc::clone(member), turn.0);
    }
    Some(())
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
            turns: vec![TrajectoryTurn {
                role: "user".into(),
                text: long_msg.clone(),
                ts_ms: 1_700_000_000_000,
            }],
            worker: WorkerSnapshot {
                busy: true,
                worker_steerable: false,
                turn_id: Some(7),
                pid: Some(4242),
                active_brief: Some("Run replay".into()),
                stdout_tail: "Batch 8 complete".into(),
                git_status_short: "M limits.py".into(),
            },
        };
        let event = DirectorEvent::UserMessage {
            client_msg_id: "msg-1".into(),
            text: "which batch is it on?".into(),
        };
        let reading = build_reading(&snapshot, &event);
        assert_eq!(reading.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(reading.effort.as_deref(), Some("low"));
        assert!(reading.asked.contains(&long_msg));
        assert!(reading.asked.contains("Batch 8 complete"));
        assert!(reading.asked.contains("\"worker_steerable\":false"));
        assert!(reading.instructions.contains("ConversationDirector"));
        let model_lower = reading.model.as_deref().unwrap_or_default().to_lowercase();
        assert!(!model_lower.contains("haiku"));
        assert!(!model_lower.contains("flash"));
        assert!(!model_lower.contains("mini"));
        assert_eq!(compact_tail("hello", 10), "hello");
        assert_eq!(compact_tail("abcdef", 3), "def");
    }
}
