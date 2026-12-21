//! Shift-Left Track C (`ConversationDirector`): fluid raw-compute conversation orchestration
//! over Pod's lossless trajectory log and deterministic single-writer Physics.
//!
//! Zero domain heuristics, zero English preamble scrubbers, zero hardcoded weak models:
//! inherits the agent's configured frontier backend/model and runs read-only via `once::read_on`.

pub mod actions;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use clarp_actor::conversation::Which;
use clarp_backend::Reading;
use clarp_kernel::chat_view::View;
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::turn::{Admission, Origin};
use clarp_kernel::while_busy::WhileBusy;
use clarp_protocol::responses::SendResponse;
use serde::Serialize;

use crate::agent::Busy;
use crate::edge::App;
use crate::fleet::Member;

use self::actions::{
    ACTION_SCHEMA, CancelOutcome, CancelSignal, DirectorAction, PivotMode, hard_cancel_ack,
    parse_director_action,
};

const SYSTEM_PROMPT: &str = include_str!("prompt.md");
const DIRECTOR_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_GRACE: Duration = Duration::from_millis(800);
const CANCEL_KILL_TIMEOUT: Duration = Duration::from_secs(2);
const TRAJECTORY_LIMIT: usize = 64;

/// Event handed to the `ConversationDirector`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DirectorEvent {
    UserMessage { client_msg_id: String, text: String },
    WorkerEvent { kind: String, detail: String },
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

/// Builds the read-only `Reading` that inherits the agent's configured frontier model.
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
        effort: None,
    }
}

/// Returns true when this agent is configured for Casual Conversation Mode (`View::Casual`).
pub(crate) fn is_casual(app: &App, member: &Member) -> bool {
    let directory = app.fleet.directory();
    crate::chat_view::preference(&directory, &member.record.agent_id) == View::Casual
}

/// Ingress for a plain user `/send` on a `View::Casual` agent while a worker turn is active.
///
/// Returns `Some(SendResponse)` when `ConversationDirector` handled the message cleanly, or
/// `None` to fall back to Pod's deterministic Physics queue/steer path (e.g., when idle or
/// when a non-JSON test backend cannot answer a read-only `Reading`).
pub(crate) async fn on_user_message(
    app: &App,
    member: &Member,
    message: &Message,
) -> Option<SendResponse> {
    if !is_casual(app, member) {
        return None;
    }
    let view = member.agent.view();
    let live = view.status.live.as_ref()?;
    let turn_id = live.turn.0;
    let message_id = live.message_id.clone();
    let snapshot = collect_snapshot(member, turn_id, &message_id).await;
    let event = DirectorEvent::UserMessage {
        client_msg_id: message.id.clone(),
        text: message.text.clone(),
    };
    let reading = build_reading(&snapshot, &event);
    let raw = crate::once::read_on(app, &member.record.backend, &reading, DIRECTOR_TIMEOUT)
        .await
        .ok()?;
    let action = parse_director_action(&raw).ok()?;
    execute_action(app, member, message, turn_id, action).await
}

async fn collect_snapshot(
    member: &Member,
    turn_id: u64,
    live_message_id: &str,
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
            turn_id: Some(turn_id),
            pid: None,
            active_brief,
            stdout_tail,
            git_status_short,
        },
    }
}

fn capture_git_status(cwd: &Path) -> String {
    Command::new("git")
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
    member: &Member,
    incoming: &Message,
    live_turn: u64,
    action: DirectorAction,
) -> Option<SendResponse> {
    let trace_id = incoming.trace_id.clone().unwrap_or_default();
    let note_id = format!("director-{}", incoming.id);
    match action {
        DirectorAction::ReplyNow { text } => {
            let _ = member.agent.note(note_id, text).await;
            Some(ack_response(member, trace_id, false))
        }
        DirectorAction::HoldSilent { .. } => Some(ack_response(member, trace_id, false)),
        DirectorAction::SurfaceUrgent { text, .. } => {
            let _ = member.agent.note(note_id, text).await;
            Some(ack_response(member, trace_id, false))
        }
        DirectorAction::SteerOrPivot {
            mode,
            updated_brief,
            user_ack,
        } => {
            match mode {
                PivotMode::Steer => {
                    if let Some(ack) = user_ack.filter(|s| !s.trim().is_empty()) {
                        let _ = member.agent.note(note_id, ack).await;
                    }
                    dispatch_worker(app, member, incoming, updated_brief, WhileBusy::Steer).await?;
                }
                PivotMode::WaitThenSwitch => {
                    if let Some(ack) = user_ack.filter(|s| !s.trim().is_empty()) {
                        let _ = member.agent.note(note_id, ack).await;
                    }
                    dispatch_worker(app, member, incoming, updated_brief, WhileBusy::AfterTurn)
                        .await?;
                }
                PivotMode::HardCancelAndRestart => {
                    let _ = member.agent.stop("casual-director".to_owned()).await;
                    let outcome =
                        wait_for_turn_exit(member, live_turn, CANCEL_GRACE + CANCEL_KILL_TIMEOUT)
                            .await;
                    if let Some(ack) = hard_cancel_ack(outcome, user_ack.as_deref()) {
                        let _ = member.agent.note(note_id, ack).await;
                    }
                    if outcome.is_exited() {
                        dispatch_worker(app, member, incoming, updated_brief, WhileBusy::TakeOver)
                            .await?;
                    }
                }
            }
            Some(ack_response(member, trace_id, true))
        }
    }
}

async fn wait_for_turn_exit(member: &Member, turn_id: u64, timeout: Duration) -> CancelOutcome {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let still_running = member
            .agent
            .view()
            .status
            .live
            .as_ref()
            .is_some_and(|live| live.turn.0 == turn_id);
        if !still_running {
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
    member: &Member,
    incoming: &Message,
    updated_brief: String,
    policy: WhileBusy,
) -> Option<()> {
    let mut forwarded = incoming.clone();
    forwarded.text = updated_brief;
    forwarded.origin = Origin::User;
    let marks = clarp_actor::Marks {
        coordination: None,
        trace_named: false,
        user_word: false,
        wait_for_turn: policy == WhileBusy::AfterTurn,
        helper_receipt: None,
    };
    app.fleet
        .send_with_handoff(
            member,
            forwarded,
            Admission::Queue,
            None,
            marks,
            Busy::Asked(policy),
        )
        .await
        .ok()?
        .ok()?;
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
        assert!(reading.asked.contains(&long_msg));
        assert!(reading.asked.contains("Batch 8 complete"));
        assert!(reading.instructions.contains("ConversationDirector"));
        assert!(!reading.instructions.to_lowercase().contains("haiku"));
        assert!(!reading.instructions.to_lowercase().contains("flash"));
        assert!(!reading.instructions.to_lowercase().contains("mini"));
    }
}
