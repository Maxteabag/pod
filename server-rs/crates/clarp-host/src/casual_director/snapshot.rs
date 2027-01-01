//! What the front desk is given: the chat as the user sees it, and apart from it the live state
//! of the worker, whose words of the running turn the user has not seen.

use std::path::Path;

use clarp_actor::conversation::Which;
use clarp_kernel::conversation::{Entry, ToolCall, ToolStatus};
use clarp_kernel::front_desk::{self, Became};
use clarp_kernel::turn::Origin;
use serde::Serialize;

use crate::fleet::Member;

use super::files::{Files, of_checkout};
use super::patience::{patience, until_it_answers};

/// How far back the visible chat and the running turn are read, in rows.
const CHAT_ROWS: usize = 400;
const TURN_ROWS: usize = 600;
/// The longest output of one tool. Its end is given, and how much stood before it.
const OUTPUT_MOST: usize = 16_000;

/// How much is given of each, in bytes. A row that begins within it is given whole.
struct Room {
    chat: usize,
    turn: usize,
}

/// A copy of the agent's session has all of this but the newest of the chat.
const BESIDE_THE_SESSION: Room = Room {
    chat: 16_000,
    turn: 12_000,
};
const ALL_THERE_IS: Room = Room {
    chat: 120_000,
    turn: 120_000,
};

#[derive(Debug, Clone, Serialize)]
pub(super) struct ChatTurn {
    role: &'static str,
    text: String,
    secs_ago: i64,
    /// What became of a message of the user's that the worker was given and has not finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    became: Option<Became>,
}

/// A request of the user's that waits its turn, by the id its message has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct QueuedRequest {
    pub(super) id: String,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Tool {
    tool: String,
    status: ToolStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    /// So much of the output stood before what is given of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    output_bytes_left_out: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(super) struct WorkerSnapshot {
    busy: bool,
    /// The running turn is work for this chat. `false`: another agent's coordination, which the
    /// user does not see, and of which nothing else is given here.
    pub(super) for_the_chat: bool,
    pub(super) takes_words_now: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    running_for_secs: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    running_tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recent_tools: Vec<Tool>,
    #[serde(skip_serializing_if = "is_none")]
    earlier_tools_left_out: u64,
    /// What the worker wrote in the running turn. The user has not been shown it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    in_flight_worker_commentary: Vec<String>,
    #[serde(skip_serializing_if = "is_none")]
    earlier_commentary_left_out: u64,
    /// What the user asked for that waits its turn, in the order it will run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) queued_requests: Vec<QueuedRequest>,
    git_status_short: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Snapshot {
    /// The chat as the user's app shows it, and nothing else.
    published_chat_turns: Vec<ChatTurn>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    older_chat_turns_left_out: bool,
    pub(super) worker: WorkerSnapshot,
    #[serde(flatten)]
    files: Files,
    /// The running turn all this is of.
    #[serde(skip)]
    pub(super) live: Option<clarp_actor::LiveStatus>,
    /// How far the conversation had got before any of this was read.
    #[serde(skip)]
    pub(super) seen: u64,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_none(count: &u64) -> bool {
    *count == 0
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
    live.origin.name() != "heartbeat"
        && (!matches!(live.origin, Origin::Agent { .. }) || member.record.is_helper_chat())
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

/// Takes `size` of the room that is left. `false`: there was none.
fn fits(room: &mut usize, size: usize) -> bool {
    let fits = *room > 0;
    *room = room.saturating_sub(size);
    fits
}

/// The newest of the visible chat, and whether there is more before it.
async fn published_chat(member: &Member, mut room: usize, now_ms: i64) -> (Vec<ChatTurn>, bool) {
    let chat = until_it_answers(patience(), || {
        member.agent.tail(CHAT_ROWS, published(member))
    });
    let Ok(page) = chat.await else {
        return (Vec::new(), true);
    };
    let mut kept = Vec::new();
    let mut left_out = page.has_more;
    for item in page.entries.iter().rev() {
        let Some((role, text)) = published_turn(&item.entry) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        if !fits(&mut room, text.len()) {
            left_out = true;
            break;
        }
        kept.push((item, role, text));
    }
    kept.reverse();
    let asked = kept
        .iter()
        .filter(|(item, ..)| matches!(item.entry, Entry::Message(_)))
        .map(|(item, ..)| item.entry.id().to_owned())
        .collect();
    let became = member.agent.became(asked).await.unwrap_or_default();
    let turns = kept
        .into_iter()
        .map(|(item, role, text)| ChatTurn {
            role,
            text: text.to_owned(),
            secs_ago: now_ms.saturating_sub(item.ts_ms).max(0) / 1_000,
            became: became
                .get(item.entry.id())
                .copied()
                .filter(|became| *became != Became::Finished),
        })
        .collect();
    (turns, left_out)
}

/// What the running turn did and wrote so far, the newest of it as far as there is room.
#[derive(Default)]
struct SoFar {
    tools: Vec<Tool>,
    words: Vec<String>,
    words_left_out: u64,
}

fn turn_so_far<'a>(
    rows: impl DoubleEndedIterator<Item = &'a Entry>,
    turn_id: u64,
    mut room: usize,
) -> SoFar {
    let mut so_far = SoFar::default();
    for entry in rows.rev() {
        match entry {
            Entry::Tool(tool) if tool.turn == turn_id => {
                let tool = told_tool(tool);
                let size = tool.tool.len() + tool.output.as_ref().map_or(0, String::len);
                if fits(&mut room, size) {
                    so_far.tools.push(tool);
                }
            }
            Entry::Reply(reply) if reply.turn == turn_id && !reply.text.trim().is_empty() => {
                if fits(&mut room, reply.text.len()) {
                    so_far.words.push(reply.text.trim().to_owned());
                } else {
                    so_far.words_left_out += 1;
                }
            }
            _ => {}
        }
    }
    so_far.tools.reverse();
    so_far.words.reverse();
    so_far
}

/// How things stand. `of_session`: the reader is a copy of the agent's session, and needs only
/// what that has not got. `status` says which turn runs, where one does.
pub(super) async fn collect_snapshot(
    member: &Member,
    status: &clarp_actor::Status,
    of_session: bool,
    with_files: bool,
    now_ms: i64,
) -> Snapshot {
    let room = if of_session {
        BESIDE_THE_SESSION
    } else {
        ALL_THERE_IS
    };
    let live = status.live.as_ref();
    let mut worker = WorkerSnapshot::default();
    if let Ok((waiting, state)) = until_it_answers(patience(), || member.agent.queue()).await {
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
        worker.takes_words_now = state.steerable && worker.queued_requests.is_empty();
    }
    if let Some(live) = live {
        worker.busy = true;
        worker.for_the_chat = for_the_chat(member, live);
    }
    if let Some(live) = live.filter(|_| worker.for_the_chat) {
        let turn_id = live.turn.0;
        worker.running_tools = live.tools.iter().map(live_tool).collect();
        // By its id: a long turn's own message lies far behind its newest rows.
        if let Ok(Some(row)) = member.agent.row(live.message_id.clone()).await
            && let Entry::Message(message) = row.entry
        {
            worker.running_for_secs = Some(now_ms.saturating_sub(row.ts_ms).max(0) / 1_000);
            worker.active_brief = Some(message.text);
        }
        if let Ok(page) = member.agent.tail(TURN_ROWS, Which::All).await {
            let rows = page.entries.iter().map(|item| &item.entry);
            let so_far = turn_so_far(rows, turn_id, room.turn);
            worker.earlier_tools_left_out =
                u64::from(live.tool_count).saturating_sub(so_far.tools.len() as u64);
            worker.recent_tools = so_far.tools;
            worker.in_flight_worker_commentary = so_far.words;
            worker.earlier_commentary_left_out = so_far.words_left_out;
        }
    }
    let (published_chat_turns, older_chat_turns_left_out) =
        published_chat(member, room.chat, now_ms).await;
    let cwd = member.record.cwd.clone();
    let (git, files) = tokio::task::spawn_blocking(move || {
        let cwd = Path::new(&cwd);
        let files = if with_files {
            of_checkout(cwd)
        } else {
            Files::default()
        };
        (git_status(cwd), files)
    })
    .await
    .unwrap_or_default();
    worker.git_status_short = git;
    Snapshot {
        published_chat_turns,
        older_chat_turns_left_out,
        worker,
        files,
        live: live.cloned(),
        seen: status.head_revision,
    }
}

fn git_status(cwd: &Path) -> String {
    clarp_child::command("git")
        .args(["status", "--short"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
        .unwrap_or_default()
}

fn named(tool: &str, summary: &str, file_path: &str) -> String {
    let target = if summary.trim().is_empty() {
        file_path.trim()
    } else {
        summary.trim()
    };
    if target.is_empty() {
        tool.to_owned()
    } else {
        format!("{tool}: {target}")
    }
}

fn live_tool(tool: &clarp_actor::LiveTool) -> String {
    named(&tool.name, &tool.summary, &tool.file_path)
}

fn told_tool(tool: &ToolCall) -> Tool {
    let summed = clarp_kernel::tools::summarize(&tool.name, &tool.input);
    let output = tool.output.as_deref().map(str::trim).unwrap_or_default();
    let mut from = output.len().saturating_sub(OUTPUT_MOST);
    while !output.is_char_boundary(from) {
        from += 1;
    }
    Tool {
        tool: named(&tool.name, &summed.summary, &summed.file_path),
        status: tool.status,
        output: (!output.is_empty()).then(|| output[from..].to_owned()),
        output_bytes_left_out: (from > 0).then_some(from),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ran(turn: u64, name: &str, output: &str) -> Entry {
        Entry::Tool(ToolCall {
            id: name.into(),
            turn,
            name: name.into(),
            input: json!({"command": "python3 replay.py"}),
            status: ToolStatus::Error,
            output: Some(output.into()),
            ..ToolCall::default()
        })
    }

    fn wrote(turn: u64, text: &str) -> Entry {
        Entry::Reply(clarp_kernel::conversation::Reply {
            id: text.into(),
            turn,
            text: text.into(),
            trace_id: None,
            origin: Origin::User,
            tools: Vec::new(),
            backend_session: None,
        })
    }

    #[test]
    fn the_running_turn_is_given_whole_with_what_failed_and_nothing_of_another() {
        let mut rows = vec![wrote(6, "an older turn's answer"), ran(6, "Older", "")];
        rows.extend((0..40).map(|n| ran(7, &format!("T{n}"), "4 failed, 1 passed")));
        rows.push(wrote(0, "the front desk's own reply"));
        rows.extend((0..6).map(|n| wrote(7, &format!("word {n}"))));
        let so_far = turn_so_far(rows.iter(), 7, 100_000);
        assert_eq!((so_far.tools.len(), so_far.words.len()), (40, 6));
        assert_eq!(so_far.tools[0].tool, "T0: python3 replay.py");
        assert_eq!(
            so_far.tools[0].output.as_deref(),
            Some("4 failed, 1 passed")
        );
        assert_eq!(so_far.words[0], "word 0");
    }

    #[test]
    fn what_does_not_fit_is_the_oldest_and_is_counted() {
        let rows = [
            wrote(7, "first"),
            ran(7, "Early", "x"),
            wrote(7, &"l".repeat(90)),
            wrote(7, "last"),
        ];
        let so_far = turn_so_far(rows.iter(), 7, 50);
        assert_eq!(
            so_far.words.len(),
            2,
            "a row that begins within it is whole"
        );
        assert_eq!((so_far.words_left_out, so_far.tools.len()), (1, 0));
    }

    #[test]
    fn a_long_output_says_how_much_of_it_is_missing() {
        let Entry::Tool(call) = ran(7, "Bash", &format!("{}END", "å".repeat(OUTPUT_MOST))) else {
            unreachable!()
        };
        let told = told_tool(&call);
        let given = told.output.unwrap();
        assert!(given.ends_with("END") && given.len() <= OUTPUT_MOST);
        let whole = 2 * OUTPUT_MOST + 3;
        assert_eq!(told.output_bytes_left_out, Some(whole - given.len()));
    }
}
