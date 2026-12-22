//! Lossless trajectory and live worker snapshot assembly for the `ConversationDirector`.

use std::path::Path;

use clarp_actor::conversation::Which;
use clarp_kernel::conversation::Entry;
use serde::Serialize;

use crate::fleet::Member;

use super::progress;
use super::workspace::{self, WorkspaceSnapshot};

const TRAJECTORY_LIMIT: usize = 24;
const STDOUT_TAIL_BYTES: usize = 2_000;
const RECENT_TOOLS_LIMIT: usize = 8;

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
    pub tool_count: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_tools: Vec<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceSnapshot>,
}

pub(super) async fn collect_snapshot(
    member: &Member,
    turn_id: u64,
    live_message_id: &str,
    worker_steerable: bool,
    tool_count: u64,
    include_workspace: bool,
) -> TrajectorySnapshot {
    let mut turns = Vec::new();
    let mut active_brief = None;
    let mut stdout_tail = String::new();
    let mut recent_tools = Vec::new();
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
                Entry::Tool(tool) => {
                    if tool.turn == turn_id {
                        recent_tools.push(format!("{} ({:?})", tool.name, tool.status));
                        if recent_tools.len() > RECENT_TOOLS_LIMIT {
                            recent_tools.remove(0);
                        }
                    }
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
    let (git_status_short, workspace) = tokio::task::spawn_blocking(move || {
        let root = Path::new(&cwd);
        let status = progress::capture_git_status(root);
        let ws = include_workspace.then(|| workspace::capture_workspace(root));
        (status, ws)
    })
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
            tool_count,
            recent_tools,
            stdout_tail: progress::compact_tail(&stdout_tail, STDOUT_TAIL_BYTES),
            git_status_short,
        },
        workspace,
    }
}
