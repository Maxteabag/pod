//! Lossless trajectory and live worker snapshot assembly for the `ConversationDirector`.

use std::path::Path;

use clarp_actor::conversation::Which;
use clarp_kernel::conversation::{Entry, ToolCall};
use serde::Serialize;

use crate::fleet::Member;

use super::progress;
use super::workspace::{self, WorkspaceSnapshot};

const TRAJECTORY_LIMIT: usize = 24;
const STDOUT_TAIL_BYTES: usize = 2_000;
const RECENT_TOOLS_LIMIT: usize = 8;
const TOOL_OUTPUT_TAIL_BYTES: usize = 240;
const RECENT_COMMENTARY_LIMIT: usize = 4;
const COMMENTARY_TAIL_BYTES: usize = 400;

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
    pub running_tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_commentary: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edited_files: Vec<String>,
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
    running_tools: Vec<String>,
    include_workspace: bool,
) -> TrajectorySnapshot {
    let mut turns = Vec::new();
    let mut active_brief = None;
    let mut stdout_tail = String::new();
    let mut recent_tools = Vec::new();
    let mut recent_commentary = Vec::new();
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
                    if reply.turn == turn_id && !reply.text.trim().is_empty() {
                        stdout_tail.clone_from(&reply.text);
                        recent_commentary.push(progress::compact_tail(
                            reply.text.trim(),
                            COMMENTARY_TAIL_BYTES,
                        ));
                        if recent_commentary.len() > RECENT_COMMENTARY_LIMIT {
                            recent_commentary.remove(0);
                        }
                    }
                    turns.push(TrajectoryTurn {
                        role: "assistant".to_owned(),
                        text: reply.text.clone(),
                        ts_ms: item.ts_ms,
                    });
                }
                Entry::Tool(tool) => {
                    if tool.turn == turn_id {
                        recent_tools.push(format_tool_entry(tool));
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
    let edited_files = parse_edited_files(&git_status_short);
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
            running_tools,
            recent_tools,
            recent_commentary,
            edited_files,
            stdout_tail: progress::compact_tail(&stdout_tail, STDOUT_TAIL_BYTES),
            git_status_short,
        },
        workspace,
    }
}

pub(super) fn format_live_tool(tool: &clarp_actor::LiveTool) -> String {
    let target = if !tool.summary.trim().is_empty() {
        tool.summary.trim()
    } else if !tool.file_path.trim().is_empty() {
        tool.file_path.trim()
    } else {
        ""
    };
    if target.is_empty() {
        tool.name.clone()
    } else {
        format!("{}: {}", tool.name, progress::compact_tail(target, 120))
    }
}

fn format_tool_entry(tool: &ToolCall) -> String {
    let summed = clarp_kernel::tools::summarize(&tool.name, &tool.input);
    let target = if !summed.summary.trim().is_empty() {
        summed.summary.trim()
    } else if !summed.file_path.trim().is_empty() {
        summed.file_path.trim()
    } else {
        ""
    };
    let head = if target.is_empty() {
        format!("{} ({:?})", tool.name, tool.status)
    } else {
        format!(
            "{}: {} ({:?})",
            tool.name,
            progress::compact_tail(target, 120),
            tool.status
        )
    };
    match tool
        .output
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(out) => format!(
            "{head} -> {}",
            progress::compact_tail(out, TOOL_OUTPUT_TAIL_BYTES).replace('\n', " | ")
        ),
        None => head,
    }
}

pub(super) fn parse_edited_files(git_status_short: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in git_status_short.lines() {
        if line.len() < 4 {
            continue;
        }
        let path = line[3..].trim();
        let path = path
            .rsplit_once(" -> ")
            .map_or(path, |(_, dest)| dest.trim());
        if !path.is_empty() && !files.iter().any(|existing| existing == path) {
            files.push(path.to_owned());
        }
    }
    files
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use clarp_kernel::conversation::ToolStatus;
    use serde_json::json;

    #[test]
    fn parse_edited_files_extracts_modified_added_and_renamed_paths() {
        let status = " M auth.py\nM  checkout.ts\n?? cache.py\nR  old.py -> new.py\n";
        assert_eq!(
            parse_edited_files(status),
            vec!["auth.py", "checkout.ts", "cache.py", "new.py"]
        );
    }

    #[test]
    fn format_tool_entry_preserves_target_and_compact_output_tail() {
        let tool = ToolCall {
            id: "t1".into(),
            turn: 1,
            name: "Bash".into(),
            input: json!({"command": "python3 replay.py"}),
            status: ToolStatus::Ok,
            output: Some("Batch 8 ok\n4 failed, 1 passed".into()),
            ..ToolCall::default()
        };
        let formatted = format_tool_entry(&tool);
        assert!(formatted.contains("Bash"), "{formatted}");
        assert!(formatted.contains("python3 replay.py"), "{formatted}");
        assert!(formatted.contains("4 failed, 1 passed"), "{formatted}");
    }
}
