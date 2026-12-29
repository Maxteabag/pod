//! A chat's rows as the exchanges the user had: what the user said, the agent's answer to it,
//! and the tools the agent used on the way. Plumbing only: nothing here judges what was said.
//!
//! Two lessons of the eval of 25 Dec 2026 are kept here. An answer belongs to the turn(s) the
//! user's message started, so rapid messages before one answer are one exchange, and the turns
//! another agent or a trigger started are no answer to the user (an extractor that got this wrong
//! produced convincing "you never got an answer" taps). And a check is shown the tools the agent
//! used and what they gave back, so that it never takes work that was done for work that was
//! skipped.

use clarp_actor::conversation::Versioned;
use clarp_kernel::conversation::{Entry, ToolCall, ToolStatus};
use clarp_speech::markup::clean_for_display;
use serde_json::Value;

/// The most tool calls kept of one exchange: the newest. A long turn ends with its tests, its
/// commit and its push, and the reader is told how many calls came before those it is shown.
pub(crate) const TOOLS_KEPT: usize = 100;
/// How much of a tool's input and of what it gave back is kept, in characters.
const TOOL_INPUT_CHARS: usize = 200;
const TOOL_OUTPUT_CHARS: usize = 300;

/// One exchange of the user with the agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Exchange {
    /// The turns the user's words started or were read into.
    pub turns: Vec<u64>,
    /// When the user said the first of its words.
    pub ts_ms: i64,
    /// What the user said, each message on a line of its own.
    pub user: String,
    /// The agent's answer, turn by turn: the last thing each turn said that was no remark on the
    /// way to tool work, else the last remark.
    replies: Vec<(u64, String, bool)>,
    /// The tools the agent used, one line each.
    pub tools: Vec<String>,
    /// How many calls before those in `tools` were left out.
    pub tools_before: usize,
    /// The newest revision of any of its rows: a reader that read up to a revision below it has
    /// not read all of it.
    pub revision: u64,
}

impl Exchange {
    /// The agent's answer: each turn's, in the order they were said.
    pub(crate) fn reply(&self) -> String {
        self.replies
            .iter()
            .map(|(_, text, _)| text.as_str())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub(crate) fn has_turn(&self, turn: u64) -> bool {
        self.turns.contains(&turn)
    }

    fn answered(&self) -> bool {
        !self.replies.is_empty() || !self.tools.is_empty()
    }

    fn said(&mut self, turn: u64, text: String, remark: bool) {
        match self.replies.iter_mut().find(|(at, _, _)| *at == turn) {
            // A remark on the way never takes the place of what the turn said in the end.
            Some(said) if remark && !said.2 => {}
            Some(said) => *said = (turn, text, remark),
            None => self.replies.push((turn, text, remark)),
        }
    }
}

/// The exchanges of `rows`, oldest first, as a page of the conversation has them (oldest first).
/// Rows still being written and rows of a turn that answers another agent are left out.
pub(crate) fn pair(rows: &[Versioned]) -> Vec<Exchange> {
    let mut out: Vec<Exchange> = Vec::new();
    for row in rows
        .iter()
        .filter(|row| !row.live && row.coordination.is_none())
    {
        match &row.entry {
            Entry::Message(message)
                if message.sender.is_none()
                    && !message.unminted
                    && message.origin.is_users_words()
                    && !clarp_kernel::artifacts::forms::is_answer_row(&message.id) =>
            {
                let text = clean_for_display(&message.text, false).trim().to_owned();
                if text.is_empty() {
                    continue;
                }
                let turn = row
                    .read_into
                    .as_ref()
                    .map(|into| into.turn)
                    .or(row.turn_number);
                // Words read into a turn that already has its exchange belong to it; words
                // sent again before any answer came are the same exchange.
                let at = match turn {
                    Some(turn) => out.iter().rposition(|exchange| exchange.has_turn(turn)),
                    None => None,
                }
                .or_else(|| {
                    out.last()
                        .filter(|last| !last.answered())
                        .map(|_| out.len() - 1)
                });
                let exchange = match at {
                    Some(at) => &mut out[at],
                    None => {
                        out.push(Exchange {
                            ts_ms: row.ts_ms,
                            ..Exchange::default()
                        });
                        let at = out.len() - 1;
                        &mut out[at]
                    }
                };
                if !exchange.user.is_empty() {
                    exchange.user.push('\n');
                }
                exchange.user.push_str(&text);
                if let Some(turn) = turn.filter(|turn| !exchange.has_turn(*turn)) {
                    exchange.turns.push(turn);
                }
                exchange.revision = exchange.revision.max(row.revision);
            }
            Entry::Reply(reply) if reply.origin.is_user_send() => {
                let Some(exchange) = out.iter_mut().rev().find(|ex| ex.has_turn(reply.turn)) else {
                    continue;
                };
                let text = clean_for_display(&reply.text, false).trim().to_owned();
                if !text.is_empty() {
                    exchange.said(reply.turn, text, row.commentary);
                }
                for tool in &row.tools {
                    used(exchange, tool);
                }
                exchange.revision = exchange.revision.max(row.revision);
            }
            Entry::Tool(tool) if tool.origin.is_user_send() => {
                if let Some(exchange) = out.iter_mut().rev().find(|ex| ex.has_turn(tool.turn)) {
                    used(exchange, tool);
                    exchange.revision = exchange.revision.max(row.revision);
                }
            }
            _ => {}
        }
    }
    out
}

fn used(exchange: &mut Exchange, tool: &ToolCall) {
    if tool.status == ToolStatus::Running || !exchange.has_turn(tool.turn) {
        return;
    }
    let status = match tool.status {
        ToolStatus::Ok => "ok",
        ToolStatus::Error => "error",
        ToolStatus::Interrupted => "interrupted",
        ToolStatus::Running => "running",
    };
    let mut line = format!(
        "{} [{status}]: {}",
        tool.name,
        cut(&one_line(&brief(&tool.input)), TOOL_INPUT_CHARS)
    );
    if let Some(output) = tool
        .output
        .as_deref()
        .map(one_line)
        .filter(|o| !o.is_empty())
    {
        line.push_str(" -> ");
        line.push_str(&cut(&output, TOOL_OUTPUT_CHARS));
    }
    if exchange.tools.len() >= TOOLS_KEPT {
        exchange.tools.remove(0);
        exchange.tools_before += 1;
    }
    exchange.tools.push(line);
}

/// What a tool was asked, in short: the field that says it where there is one.
fn brief(input: &Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "query",
        "url",
        "pattern",
        "skill",
        "prompt",
    ] {
        if let Some(text) = input.get(key).and_then(Value::as_str) {
            return text.to_owned();
        }
    }
    match input {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` up to `n` characters, saying how much was cut.
pub(crate) fn cut(text: &str, n: usize) -> String {
    let count = text.chars().count();
    if count <= n {
        return text.to_owned();
    }
    let kept: String = text.chars().take(n).collect();
    format!("{kept} […{} chars cut]", count - n)
}

/// How many exchanges before the one checked a Second Thought is shown.
pub(crate) const CONTEXT_EXCHANGES: usize = 10;

/// The conversation a Second Thought reads: up to [`CONTEXT_EXCHANGES`] exchanges before the one
/// at `at`, shortened, then that one whole with its tool calls. `when` writes a time.
pub(crate) fn transcript(
    exchanges: &[Exchange],
    at: usize,
    when: impl Fn(i64) -> String,
) -> String {
    let mut lines = Vec::new();
    for before in &exchanges[at.saturating_sub(CONTEXT_EXCHANGES)..at] {
        lines.push(shortened(before, &when));
    }
    let this = &exchanges[at];
    lines.push(format!("[{}] User: {}", when(this.ts_ms), this.user));
    lines.extend(tools_told(this));
    lines.push(format!("Agent (the quick reply): {}", this.reply()));
    lines.join("\n\n")
}

/// The tools the agent used in an exchange, as a part of what is told of it; `None` for none.
fn tools_told(exchange: &Exchange) -> Option<String> {
    if exchange.tools.is_empty() {
        return None;
    }
    let before = exchange.tools_before;
    let left_out =
        (before > 0).then(|| format!("- (the {before} calls before these are not shown)"));
    let shown = exchange.tools.iter().map(|line| format!("- {line}"));
    let tools: Vec<String> = left_out.into_iter().chain(shown).collect();
    Some(format!(
        "(Agent tool calls during this turn, abbreviated:)\n{}",
        tools.join("\n")
    ))
}

fn shortened(exchange: &Exchange, when: impl Fn(i64) -> String) -> String {
    let reply = exchange.reply();
    format!(
        "[{}] User: {}\n\nAgent: {}",
        when(exchange.ts_ms),
        cut(&exchange.user, 1500),
        if reply.is_empty() {
            "(has not answered this yet)".to_owned()
        } else {
            cut(&reply, 2500)
        }
    )
}

/// How far a reader of a chat had read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadTo {
    /// To the end of this turn, which ended then.
    Turn { turn: u64, ended_ms: i64 },
    /// To this revision.
    Revision(u64),
}

/// What came into the chat after what was read of it, whole and in the order it came: what later
/// turns answered to the same words of the user's, the exchanges since with the tools the agent
/// used, what the agent did when no user asked (a job of its own that ended, a schedule), and the
/// taps the user was given meanwhile. `None` where the chat still stands where it was read to.
#[cfg(test)]
pub(crate) fn since(
    rows: &[Versioned],
    read: ReadTo,
    when: impl Fn(i64) -> String,
) -> Option<String> {
    since_as_heard(rows, read, when, |_| Some(""))
}

/// The same, where `heard` says of a tap by its row's id how it reached the user, where that is
/// not plainly by being read; `None` leaves the tap out.
pub(crate) fn since_as_heard(
    rows: &[Versioned],
    read: ReadTo,
    when: impl Fn(i64) -> String,
    heard: impl Fn(&str) -> Option<&'static str>,
) -> Option<String> {
    let is_new = |revision: u64, ts_ms: i64| match read {
        ReadTo::Turn { ended_ms, .. } => ts_ms >= ended_ms,
        ReadTo::Revision(to) => revision > to,
    };
    let mut lines: Vec<(i64, String)> = Vec::new();
    let mut all = pair(rows);
    match read {
        ReadTo::Turn { turn, ended_ms } => {
            // A turn no longer among the newest rows has only newer ones after it.
            if let Some(at) = all.iter().rposition(|exchange| exchange.has_turn(turn)) {
                let more = all[at].replies.iter().filter(|(of, _, _)| *of > turn);
                lines.extend(more.map(|(_, text, _)| {
                    let said = format!("Agent, to the rest of the same words: {text}");
                    (ended_ms, said)
                }));
                all.drain(..=at);
            }
        }
        ReadTo::Revision(to) => all.retain(|exchange| exchange.revision > to),
    }
    let new_rows = || rows.iter().filter(|row| is_new(row.revision, row.ts_ms));
    let beside: Vec<(i64, String)> = new_rows().filter_map(beside_its_turns).collect();
    lines.extend(all.iter().map(|exchange| {
        let at = when(exchange.ts_ms);
        let mut told = vec![format!("[{at}] User: {}", exchange.user)];
        told.extend(tools_told(exchange));
        let reply = exchange.reply();
        if !reply.is_empty() {
            told.push(format!("Agent: {reply}"));
        } else if !beside.iter().any(|(at, _)| *at >= exchange.ts_ms) {
            told.push("Agent: (has not answered this yet)".to_owned());
        }
        (exchange.ts_ms, told.join("\n\n"))
    }));
    lines.extend(beside.iter().map(|(at, text)| {
        let said = format!("[{}] Agent, beside its work: {text}", when(*at));
        (*at, said)
    }));
    lines.extend(unasked(new_rows()).iter().map(|own| {
        let mut told = vec![format!(
            "[{}] (The agent worked without being asked by the user.)",
            when(own.ts_ms)
        )];
        told.extend(tools_told(own));
        told.extend(
            Some(own.reply())
                .filter(|reply| !reply.is_empty())
                .map(|reply| format!("Agent: {reply}")),
        );
        (own.ts_ms, told.join("\n\n"))
    }));
    lines.extend(new_rows().filter_map(|row| {
        let at = when(row.ts_ms);
        let said = match (&row.entry, tap(row)) {
            (Entry::Notice(notice), Some((_, text))) => {
                let how = heard(&notice.id)?;
                format!("[{at}] You told the user{how}: {text}")
            }
            (Entry::Note(note), _) if row.coordination.is_none() && !row.live => {
                format!("[{at}] Agent, in a note: {}", note.text.trim())
            }
            _ => return None,
        };
        Some((row.ts_ms, said))
    }));
    lines.sort_by_key(|(at, _)| *at);
    let lines: Vec<String> = lines.into_iter().map(|(_, line)| line).collect();
    (!lines.is_empty()).then(|| lines.join("\n\n"))
}

/// What the front desk told the user in the agent's name: a reply of no turn (`turn: 0`), which no
/// exchange has.
fn beside_its_turns(row: &Versioned) -> Option<(i64, String)> {
    match &row.entry {
        Entry::Reply(reply) if reply.turn == 0 && !row.live && row.coordination.is_none() => {
            let text = clean_for_display(&reply.text, false).trim().to_owned();
            (!text.is_empty()).then_some((row.ts_ms, text))
        }
        _ => None,
    }
}

/// What the agent did and said in turns that neither the user nor another agent asked for, a turn
/// each. Such a turn is no exchange of the user's, and may still have settled what was open.
fn unasked<'a>(rows: impl Iterator<Item = &'a Versioned>) -> Vec<Exchange> {
    let mut out: Vec<Exchange> = Vec::new();
    for row in rows.filter(|row| !row.live && row.coordination.is_none()) {
        let (turn, origin) = match &row.entry {
            Entry::Reply(reply) => (reply.turn, &reply.origin),
            Entry::Tool(tool) => (tool.turn, &tool.origin),
            _ => continue,
        };
        if origin.is_user_send() || turn == 0 {
            continue;
        }
        let at = out.iter().rposition(|own| own.has_turn(turn));
        let at = at.unwrap_or_else(|| {
            out.push(Exchange {
                turns: vec![turn],
                ts_ms: row.ts_ms,
                ..Exchange::default()
            });
            out.len() - 1
        });
        let own = &mut out[at];
        match &row.entry {
            Entry::Reply(reply) => {
                let text = clean_for_display(&reply.text, false).trim().to_owned();
                if !text.is_empty() {
                    own.said(turn, text, row.commentary);
                }
                for tool in &row.tools {
                    used(own, tool);
                }
            }
            Entry::Tool(tool) => used(own, tool),
            _ => {}
        }
    }
    out.retain(Exchange::answered);
    out
}

/// The exchange a finding is about, with those before it, as its check read them: the newest one
/// the reader had read. `None` where it is no longer among `rows`.
pub(crate) fn checked(
    rows: &[Versioned],
    read: ReadTo,
    when: impl Fn(i64) -> String,
) -> Option<String> {
    let all = pair(rows);
    let at = all.iter().rposition(|exchange| match read {
        ReadTo::Turn { turn, .. } => exchange.has_turn(turn),
        ReadTo::Revision(to) => exchange.revision <= to,
    })?;
    Some(transcript(&all, at, when))
}

/// The track that delivered this row as a tap, and its words.
fn tap(row: &Versioned) -> Option<(&'static str, &str)> {
    match &row.entry {
        Entry::Notice(notice) => Some((super::delivered_kind(&notice.id)?, &notice.text)),
        _ => None,
    }
}

/// The taps delivered among `rows`, as Lingering reads them: its own, and a Second Thought's. A
/// tap it wanted and that is not among them was not delivered.
pub(crate) fn taps(rows: &[Versioned]) -> impl Iterator<Item = (&Versioned, String)> {
    rows.iter().filter_map(|row| {
        let (track, text) = tap(row)?;
        let who = if track == super::Track::Lingering.word() {
            "You"
        } else {
            "A check of the agent's answer"
        };
        Some((row, format!("{who} told the user: {text}")))
    })
}

/// One exchange as Lingering reads it among others: the user's words, and an excerpt of the
/// answer.
pub(crate) fn excerpt(chat: &str, exchange: &Exchange, when: impl Fn(i64) -> String) -> String {
    format!(
        "[{}] #{chat}\nUser: {}\nAgent (excerpt): {}",
        when(exchange.ts_ms),
        cut(&exchange.user, 1500),
        cut(&exchange.reply(), 600)
    )
}
