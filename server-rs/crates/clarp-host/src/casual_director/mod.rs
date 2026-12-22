//! Shift-Left Track C (`ConversationDirector`): fluid raw-compute conversation orchestration
//! over Pod's lossless trajectory log and deterministic single-writer Physics.
//!
//! Zero domain heuristics, zero English preamble scrubbers, zero hardcoded weak models:
//! inherits the agent's configured frontier backend/model and runs strictly read-only via
//! `once::read_on`. Read-only inference runs concurrently across bursts to eliminate head-of-line
//! blocking, while mutating worker actions (`steer_or_pivot`) are strictly serialized per session.

pub mod actions;
mod codex_warm;
pub mod config;
mod progress;
mod progress_dedup;
mod snapshot;
mod workspace;

use std::collections::HashMap;
use std::path::PathBuf;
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

use crate::agent::Busy;
use crate::edge::{ApiError, App};
use crate::fleet::Member;

use self::actions::{
    ACTION_SCHEMA, CancelOutcome, CancelSignal, DirectorAction, PivotMode, UrgentKind,
    hard_cancel_ack, parse_director_action,
};
use self::progress::WatchState;
pub use self::snapshot::{DirectorEvent, TrajectorySnapshot, TrajectoryTurn, WorkerSnapshot};
use self::snapshot::{collect_snapshot, format_live_tool};
pub use self::workspace::{WorkspaceFile, WorkspaceSnapshot};

pub(super) const SYSTEM_PROMPT: &str = include_str!("prompt.md");
pub(super) const DIRECTOR_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Per-session coordinator for busy `View::Casual` ConversationDirector turns and progress
/// heartbeats. Read-only `ConversationDirector` inference runs concurrently across user message
/// bursts so direct questions never suffer head-of-line queueing delays, while mutating worker
/// operations (`SteerOrPivot` / fallback dispatch) are strictly serialized per agent session.
#[derive(Default)]
pub struct Desk {
    /// Per-agent async mutex serializing mutating worker actions (`SteerOrPivot`, fallback).
    worker_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Number of in-flight user-message Director calls per agent so progress heartbeats yield.
    in_flight_users: Mutex<HashMap<String, usize>>,
    /// Tracks `(turn_id, last_visible, last_check)` per `agent_id` for the progress heartbeat.
    watched_turns: Mutex<HashMap<String, WatchState>>,
    /// Persistent strictly read-only `codex app-server` pool eliminating cold CLI boot on Codex.
    codex_warm: codex_warm::CodexWarmPool,
}

struct InFlightGuard {
    desk: Arc<Desk>,
    agent_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut map = self
            .desk
            .in_flight_users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = map.get_mut(&self.agent_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                map.remove(&self.agent_id);
            }
        }
    }
}

impl Desk {
    fn worker_lock(&self, agent_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .worker_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            locks
                .entry(agent_id.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    pub(super) fn has_in_flight_user(&self, agent_id: &str) -> bool {
        let map = self
            .in_flight_users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(agent_id).copied().unwrap_or(0) > 0
    }

    fn enter_user_flight(self: &Arc<Self>, agent_id: String) -> InFlightGuard {
        let mut map = self
            .in_flight_users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *map.entry(agent_id.clone()).or_insert(0) += 1;
        InFlightGuard {
            desk: Arc::clone(self),
            agent_id,
        }
    }

    fn spawn_user(self: &Arc<Self>, app: App, member: Arc<Member>, message: Message) {
        let agent_id = member.record.agent_id.clone();
        self.note_visible(&agent_id);
        let guard = self.enter_user_flight(agent_id);
        tokio::spawn(async move {
            let _guard = guard;
            process_user_message(app, member, message).await;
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
            .spawn_user(app.clone(), Arc::clone(member), message.clone());
    }
    Some(Ok(ack_response(member, trace_id, false)))
}

async fn process_user_message(app: App, member: Arc<Member>, message: Message) {
    let started = Instant::now();
    let view = member.agent.view();
    let Some(live) = view.status.live.as_ref() else {
        let lock = app.casual_director.worker_lock(&member.record.agent_id);
        let _guard = lock.lock().await;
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
    let live_trace_id = live.trace_id.clone();
    let live_tool_count = u64::from(live.tool_count);
    let running_tools: Vec<String> = live.tools.iter().map(format_live_tool).collect();
    let worker_steerable = member
        .agent
        .queue()
        .await
        .map(|(_, state)| state.steerable)
        .unwrap_or(false);
    let snapshot = collect_snapshot(
        &member,
        live_turn,
        &live_message_id,
        worker_steerable,
        live_tool_count,
        running_tools,
        true,
    )
    .await;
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
        .and_then(|raw| parse_director_action(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match decided {
        Ok(action) => {
            execute_action(
                &app,
                &member,
                &message,
                live_turn,
                live_trace_id,
                worker_steerable,
                action,
                elapsed_ms,
            )
            .await;
        }
        Err(why) => {
            let lock = app.casual_director.worker_lock(&member.record.agent_id);
            let _guard = lock.lock().await;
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

#[allow(clippy::too_many_arguments)]
async fn execute_action(
    app: &App,
    member: &Arc<Member>,
    incoming: &Message,
    live_turn: u64,
    live_trace_id: Option<String>,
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
            let lock = app.casual_director.worker_lock(&member.record.agent_id);
            let _guard = lock.lock().await;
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
                    // Wait until the interrupted turn ends (live clears), then immediately
                    // emit the ack and dispatch the replacement turn. `clarp-actor`'s lingering
                    // barrier guarantees two backend processes never run simultaneously while
                    // keeping the agent busy with zero spurious idle gap.
                    let outcome = wait_for_turn_stop(member, live_turn, CANCEL_WAIT_TIMEOUT).await;
                    let orig_trace = live_trace_id
                        .as_deref()
                        .filter(|orig| !orig.is_empty() && Some(*orig) != trace_id.as_deref());
                    let orig_needs_closure = match orig_trace {
                        Some(orig) => !trace_has_visible_reply(member, orig).await,
                        None => false,
                    };
                    let ack_trace = if orig_needs_closure {
                        orig_trace.map(str::to_owned)
                    } else {
                        trace_id.clone()
                    };
                    let ack = hard_cancel_ack(outcome, user_ack.as_deref()).or_else(|| {
                        (outcome.is_exited() && orig_needs_closure)
                            .then(|| "Stopped the previous task and switching now.".to_owned())
                    });
                    if let Some(ack) = ack {
                        app.casual_director.note_visible(&member.record.agent_id);
                        let _ = member.agent.casual_reply(reply_id, ack, ack_trace).await;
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

fn pivot_mode_name(mode: PivotMode) -> &'static str {
    match mode {
        PivotMode::Steer => "steer",
        PivotMode::WaitThenSwitch => "wait_then_switch",
        PivotMode::HardCancelAndRestart => "hard_cancel_and_restart",
    }
}

pub(super) fn urgent_kind_name(kind: UrgentKind) -> &'static str {
    match kind {
        UrgentKind::Milestone => "milestone",
        UrgentKind::Blocker => "blocker",
        UrgentKind::Decision => "decision",
        UrgentKind::Final => "final",
    }
}

async fn trace_has_visible_reply(member: &Member, trace: &str) -> bool {
    let Ok(page) = member
        .agent
        .tail(48, Which::All.conversation_view(false))
        .await
    else {
        return false;
    };
    page.entries.iter().any(|item| match &item.entry {
        Entry::Reply(reply) => {
            reply.trace_id.as_deref() == Some(trace) && !reply.text.trim().is_empty()
        }
        Entry::Note(note) => {
            note.trace_id.as_deref() == Some(trace) && !note.text.trim().is_empty()
        }
        _ => false,
    })
}

async fn wait_for_turn_stop(member: &Member, turn_id: u64, timeout: Duration) -> CancelOutcome {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let view = member.agent.view();
        let still_live = view
            .status
            .live
            .as_ref()
            .is_some_and(|live| live.turn.0 == turn_id);
        if !still_live {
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
                tool_count: 2,
                running_tools: vec!["Bash: python3 replay.py".into()],
                recent_tools: vec!["Bash: python3 replay.py (Running)".into()],
                recent_commentary: vec!["Checking replay failures.".into()],
                edited_files: vec!["limits.py".into()],
                stdout_tail: "Batch 8 complete".into(),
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
        assert!(reading.asked.contains("Batch 8 complete"));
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
