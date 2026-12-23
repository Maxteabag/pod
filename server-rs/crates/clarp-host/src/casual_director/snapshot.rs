//! What the `ConversationDirector` is given: the chat as the user sees it, and apart from it the
//! live state of the worker, whose words of the running turn the user has not seen.

use std::path::Path;

use clarp_actor::conversation::Which;
use clarp_kernel::conversation::{Entry, ToolCall, ToolStatus};
use clarp_kernel::front_desk::{self, Became};
use clarp_kernel::turn::Origin;
use serde::Serialize;

use crate::fleet::Member;

use super::progress;
use super::workspace::{self, WorkspaceSnapshot};

/// The newest turns of the visible chat: counted in what the user sees, whatever the worker
/// and other agents wrote between them.
const PUBLISHED_TURNS: usize = 24;
/// How far back the running turn's own rows are looked for.
const WORKER_ROWS: usize = 160;
const RECENT_TOOLS_LIMIT: usize = 8;
const TOOL_OUTPUT_TAIL_BYTES: usize = 240;
const RECENT_COMMENTARY_LIMIT: usize = 4;
const COMMENTARY_TAIL_BYTES: usize = 400;
/// What the worker wrote last is given at more length: it is where an answer would stand.
const LAST_COMMENTARY_TAIL_BYTES: usize = 2_000;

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
    /// What became of a message of the user's that the worker was given and has not finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub became: Option<Became>,
}

/// A request of the user's that waits its turn, by the id its message has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueuedRequest {
    pub id: String,
    pub text: String,
}

/// Snapshot of the single-writer worker's live state.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkerSnapshot {
    pub busy: bool,
    /// The running turn is work for this chat. `false`: another agent's coordination, which the
    /// user does not see, and of which nothing else is given here.
    pub for_the_chat: bool,
    pub worker_steerable: bool,
    pub turn_id: Option<u64>,
    pub pid: Option<u32>,
    pub active_brief: Option<String>,
    pub tool_count: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub running_tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_tools: Vec<String>,
    /// What the worker wrote in the running turn. The user has not been shown it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub in_flight_worker_commentary: Vec<String>,
    /// What the user asked for that waits its turn, in the order it will run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queued_requests: Vec<QueuedRequest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edited_files: Vec<String>,
    pub git_status_short: String,
}

/// Full read-only context passed to the frontier model.
#[derive(Debug, Clone, Serialize)]
pub struct TrajectorySnapshot {
    pub session: String,
    pub backend: String,
    pub model: String,
    /// The chat as the user's app shows it, and nothing else.
    pub published_chat_turns: Vec<TrajectoryTurn>,
    pub worker: WorkerSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceSnapshot>,
}

/// The rows of an agent's chat its user sees in Casual view: what they said, the answers and
/// notes they were shown, and the front desk's own replies. No tool, no turn of another agent's
/// (whether or not the user chose to have those shown), and nothing of a turn that still runs.
pub(super) fn published(member: &Member) -> Which {
    Which::chat(false)
        .of_helper(member.record.is_helper_chat())
        .hide_coordination()
        .conversation_view(true)
}

/// Whether the running turn is work for this chat, and not another agent's coordination, which
/// its user does not see. A helper's chat is the turns other agents give it.
pub(super) fn for_the_chat(member: &Member, live: &clarp_actor::LiveStatus) -> bool {
    !matches!(live.origin, Origin::Agent { .. }) || member.record.is_helper_chat()
}

/// A row of the visible chat, as who said what.
fn published_turn(entry: &Entry) -> Option<(&'static str, &str)> {
    let (role, text) = match entry {
        Entry::Message(message) => ("user", &message.text),
        Entry::Reply(reply) => ("assistant", &reply.text),
        Entry::Note(note) => ("assistant", &note.text),
        Entry::Notice(notice) => ("assistant", &notice.text),
        Entry::Imported(import) => {
            let role = if import.row["role"] == "user" {
                "user"
            } else {
                "assistant"
            };
            return import.row["text"].as_str().map(|text| (role, text));
        }
        _ => return None,
    };
    Some((role, text))
}

async fn published_chat_turns(member: &Member) -> Vec<TrajectoryTurn> {
    let Ok(page) = member.agent.tail(PUBLISHED_TURNS, published(member)).await else {
        return Vec::new();
    };
    let asked: Vec<String> = page
        .entries
        .iter()
        .filter(|item| matches!(item.entry, Entry::Message(_)))
        .map(|item| item.entry.id().to_owned())
        .collect();
    let became = member.agent.became(asked).await.unwrap_or_default();
    page.entries
        .iter()
        .filter_map(|item| {
            let (role, text) = published_turn(&item.entry)?;
            (!text.trim().is_empty()).then(|| TrajectoryTurn {
                role: role.to_owned(),
                text: text.to_owned(),
                ts_ms: item.ts_ms,
                became: became
                    .get(item.entry.id())
                    .copied()
                    .filter(|became| *became != Became::Finished),
            })
        })
        .collect()
}

/// What the running turn did and wrote so far: its newest tools, and its newest words. What a
/// failed tool printed is given only where it may help to answer the user (`errors`).
fn turn_so_far<'a>(
    rows: impl DoubleEndedIterator<Item = &'a Entry>,
    turn_id: u64,
    errors: bool,
) -> (Vec<String>, Vec<String>) {
    let (mut tools, mut words) = (Vec::new(), Vec::new());
    for entry in rows.rev() {
        match entry {
            Entry::Tool(tool) if tool.turn == turn_id && tools.len() < RECENT_TOOLS_LIMIT => {
                tools.push(format_tool_entry(tool, errors));
            }
            Entry::Reply(reply)
                if reply.turn == turn_id
                    && !reply.text.trim().is_empty()
                    && words.len() < RECENT_COMMENTARY_LIMIT =>
            {
                let most = if words.is_empty() {
                    LAST_COMMENTARY_TAIL_BYTES
                } else {
                    COMMENTARY_TAIL_BYTES
                };
                words.push(progress::compact_tail(reply.text.trim(), most));
            }
            _ => {}
        }
    }
    tools.reverse();
    words.reverse();
    (tools, words)
}

/// Everything the front desk is given: to answer the user (`for_an_answer`), or to say by itself
/// how the work goes, for which the files and what failed tools printed are left out.
pub(super) async fn collect_snapshot(
    member: &Member,
    live: &clarp_actor::LiveStatus,
    for_an_answer: bool,
) -> TrajectorySnapshot {
    let turn_id = live.turn.0;
    let for_the_chat = for_the_chat(member, live);
    let mut worker = WorkerSnapshot {
        busy: true,
        for_the_chat,
        turn_id: Some(turn_id),
        ..WorkerSnapshot::default()
    };
    if let Ok((waiting, state)) = member.agent.queue().await {
        worker.queued_requests = waiting
            .into_iter()
            .filter(|item| item.origin.is_user_send())
            .map(|item| QueuedRequest {
                id: front_desk::handed_over(&item.message_id)
                    .unwrap_or(&item.message_id)
                    .to_owned(),
                text: item.text,
            })
            .collect();
        // The running turn reads nothing ahead of what the user asked for before.
        worker.worker_steerable = state.steerable && worker.queued_requests.is_empty();
    }
    if for_the_chat {
        worker.tool_count = u64::from(live.tool_count);
        worker.running_tools = live.tools.iter().map(format_live_tool).collect();
        // By its id: a long turn's own message lies far behind its newest rows.
        if let Ok(Some(row)) = member.agent.row(live.message_id.clone()).await
            && let Entry::Message(message) = row.entry
        {
            worker.active_brief = Some(message.text);
        }
        if let Ok(page) = member.agent.tail(WORKER_ROWS, Which::All).await {
            (worker.recent_tools, worker.in_flight_worker_commentary) = turn_so_far(
                page.entries.iter().map(|item| &item.entry),
                turn_id,
                for_an_answer,
            );
        }
    }
    let published_chat_turns = published_chat_turns(member).await;
    let cwd = member.record.cwd.clone();
    let (git_status_short, workspace) = tokio::task::spawn_blocking(move || {
        let root = Path::new(&cwd);
        let status = progress::capture_git_status(root);
        let ws = for_an_answer.then(|| workspace::capture_workspace(root));
        (status, ws)
    })
    .await
    .unwrap_or_default();
    worker.edited_files = parse_edited_files(&git_status_short);
    worker.git_status_short = git_status_short;
    TrajectorySnapshot {
        session: member.record.session.clone(),
        backend: member.record.backend.clone(),
        model: member.record.model.clone(),
        published_chat_turns,
        worker,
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

fn format_tool_entry(tool: &ToolCall, errors: bool) -> String {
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
        .filter(|s| !s.is_empty() && (errors || tool.status != ToolStatus::Error))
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
    fn the_running_turns_words_and_tools_are_its_own_and_its_newest() {
        let reply = |turn, text: &str| {
            Entry::Reply(clarp_kernel::conversation::Reply {
                id: text.into(),
                turn,
                text: text.into(),
                trace_id: None,
                origin: Origin::User,
                tools: Vec::new(),
                backend_session: None,
            })
        };
        let tool = |turn, name: &str| {
            Entry::Tool(ToolCall {
                id: name.into(),
                turn,
                name: name.into(),
                status: ToolStatus::Ok,
                ..ToolCall::default()
            })
        };
        let mut rows = vec![reply(6, "an older turn's answer"), tool(6, "Older")];
        rows.extend((0..12).map(|n| tool(7, &format!("T{n}"))));
        rows.push(reply(0, "the front desk's own reply"));
        rows.extend((0..6).map(|n| reply(7, &format!("word {n}"))));
        let (tools, words) = turn_so_far(rows.iter(), 7, true);
        assert_eq!(tools.len(), RECENT_TOOLS_LIMIT);
        assert!(tools[0].starts_with("T4") && tools[7].starts_with("T11"));
        assert_eq!(words, ["word 2", "word 3", "word 4", "word 5"]);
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
        let formatted = format_tool_entry(&tool, false);
        assert!(formatted.contains("Bash"), "{formatted}");
        assert!(formatted.contains("python3 replay.py"), "{formatted}");
        assert!(formatted.contains("4 failed, 1 passed"), "{formatted}");

        let failed = ToolCall {
            status: ToolStatus::Error,
            ..tool
        };
        assert!(format_tool_entry(&failed, true).contains("4 failed, 1 passed"));
        let withheld = format_tool_entry(&failed, false);
        assert!(!withheld.contains("4 failed"), "{withheld}");
        assert!(withheld.contains("(Error)"), "{withheld}");
    }
}
