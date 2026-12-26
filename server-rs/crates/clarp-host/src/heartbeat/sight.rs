//! What the heartbeat sees of an agent at a moment: read from its view and from the newest rows
//! of its conversation.

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::Entry;
use clarp_kernel::heartbeat::{self as rules, Counted, Latest, PlanLine};
use clarp_kernel::python;
use clarp_kernel::turn::Outcome;
use serde_json::{Value, json};

use crate::fleet::Member;
use crate::wire;

/// How many rows of a conversation are read at a time, and how many times, when the last
/// thing a person said to an agent is looked for.
const ROWS: usize = 200;
const PAGES: usize = 5;
/// How many of an agent's answers to its heartbeats its profile shows.
const HISTORY: usize = 20;

/// What the heartbeat sees of an agent at a moment.
pub(super) struct Seen {
    pub(super) latest: Latest,
    pub(super) interrupted_since_ms: Option<i64>,
    /// A turn of it runs, or one waits.
    pub(super) busy: bool,
    /// Its queue is held: what the Host sends by itself waits until its user lets it go.
    pub(super) held: bool,
    /// When a person last said something to it, or it answered a person, in milliseconds.
    /// Nothing: not within what was looked through.
    pub(super) last_person_ms: i64,
    /// The heartbeat's turn that ended last, by a name no other turn has, and what its
    /// answers count as.
    pub(super) turn: Option<(String, Counted)>,
    /// A durable goal of its own wakes it: the heartbeat leaves it alone.
    pub(super) woken_by_a_goal: bool,
    /// The plan it has standing: its title, and what is in it.
    pub(super) plan: Option<(String, Vec<PlanLine>)>,
    /// Its answers to heartbeats, the newest first.
    pub(super) history: Vec<Value>,
}

/// What a heartbeat's turn counts as: what its last answer says. Nothing found, when that
/// is the line for it; activity, when it says something else.
///
/// What an agent remarks on its way to its answer is not what it found. The Python Host
/// counts every message of the turn, and one remark ("I will look at the plan first")
/// makes a turn that found nothing count as activity: an agent whose tool narrates is then
/// never asked less often and never goes dormant (reference defect R28). Measured on the
/// owner's Host over seven days, 87 of 122 heartbeat turns of Codex agents and 230 of 280
/// of Muse agents counted as activity, against 4 of 31 of Claude agents.
fn counted(rows: &[Versioned], turn: u64) -> Counted {
    let of_the_turn = rows.iter().filter(|row| row.turn_number == Some(turn));
    let mut said = of_the_turn.filter_map(|row| match &row.entry {
        // A message that only calls tools says nothing: it is no answer.
        Entry::Reply(reply) if !python::strip(&reply.text).is_empty() => Some(&reply.text),
        _ => None,
    });
    match said.next_back() {
        Some(last) if last == rules::NOTHING_TO_DO => Counted::Nothing,
        Some(last) if !rules::is_neutral_status(last) => Counted::Activity,
        _ => Counted::Neither,
    }
}

impl Seen {
    pub(super) fn wake_signal_ms(&self) -> i64 {
        self.last_person_ms
    }
}

/// Whether a row is of a conversation with a person: what one said, or an answer to it.
fn of_a_person(row: &Versioned) -> bool {
    matches!(row.entry, Entry::Message(_) | Entry::Reply(_)) && row.entry.origin_name() == "user"
}

pub(super) async fn seen(member: &Member) -> Seen {
    let view = member.agent.view();
    let (status, record) = (&view.status, &member.record);
    let kind = wire::state_name(&wire::state_kind(status));
    let since = match (&status.live, &status.last) {
        (Some(live), _) => live.started_at_ms,
        (None, Some(last)) => last.ended_at_ms,
        (None, None) => record.created_at_ms,
    };
    // A turn its user stopped is not taken up against its user's word.
    let last = status.last.as_ref().filter(|_| status.live.is_none());
    let stopped = matches!(
        last.map(|last| &last.outcome),
        Some(Outcome::Stopped { .. })
    );
    let detail = if stopped {
        json!({ "source": "user_stop" })
    } else {
        Value::Null
    };
    let latest = Latest {
        kind,
        ts_ms: since as f64,
        detail,
    };
    let goals = &view.books.goals;
    let woken_by_a_goal = goals.plans().any(|plan| {
        let standing = matches!(plan.status.as_str(), "active" | "paused" | "blocked");
        plan.recovery_enabled != 0 && standing
    });
    let active = goals.plans().filter(|plan| plan.status == "active");
    let plan = active.max_by_key(|plan| (plan.updated_at, plan.order));
    let plan = plan.map(|plan| {
        let line = |item: &clarp_kernel::goals::Item| PlanLine {
            status: match item.status.as_str() {
                "" => "pending".to_string(),
                status => status.to_string(),
            },
            title: item.title.clone(),
        };
        let parts_of = |parent: Option<&str>| {
            let items = plan.items.iter();
            let mut parts: Vec<_> = items
                .filter(|item| item.parent_id.as_deref() == parent)
                .collect();
            parts.sort_by_key(|item| item.position);
            parts
        };
        let mut lines = Vec::new();
        for item in parts_of(None) {
            lines.push(line(item));
            let parts = parts_of(Some(item.item_id.as_str()));
            lines.extend(parts.into_iter().map(line));
        }
        (plan.title.clone(), lines)
    });
    // The newest rows: the answers of the last heartbeat, the answers its profile shows,
    // and, as far back as is looked, the last thing a person said.
    let newest = member.agent.tail(ROWS, Which::All).await.ok();
    let rows = newest.as_ref().map_or(&[][..], |page| &page.entries[..]);
    let turn = last
        .filter(|last| last.origin.name() == "heartbeat")
        .map(|last| {
            let name = format!("{}:{}", last.id.0, last.ended_at_ms);
            (name, counted(rows, last.id.0))
        });
    let answers = rows.iter().rev().filter_map(|row| match &row.entry {
        Entry::Reply(reply) if reply.origin.name() == "heartbeat" => Some(json!({
            "id": reply.id,
            "text": reply.text,
            "timestamp": wire::iso(row.ts_ms),
            "updated_at": row.ts_ms,
        })),
        _ => None,
    });
    let history = answers.take(HISTORY).collect();
    let mut last_person_ms = rows
        .iter()
        .rev()
        .find(|row| of_a_person(row))
        .map(|row| row.ts_ms);
    let mut oldest = rows.first().map(|row| row.entry.id().to_string());
    let mut more = newest.as_ref().is_some_and(|page| page.has_more);
    for _ in 1..PAGES {
        let (None, true, Some(before)) = (last_person_ms, more, oldest.take()) else {
            break;
        };
        let Ok(Some(page)) = member.agent.before(before, ROWS, Which::All).await else {
            break;
        };
        let rows = page.entries.iter();
        last_person_ms = rows.rev().find(|row| of_a_person(row)).map(|row| row.ts_ms);
        oldest = page.entries.first().map(|row| row.entry.id().to_string());
        more = page.has_more;
    }
    Seen {
        latest,
        interrupted_since_ms: status.interrupted_since_ms,
        busy: status.live.is_some() || !status.waiting.is_empty(),
        held: status.paused,
        last_person_ms: last_person_ms.unwrap_or(0),
        turn,
        woken_by_a_goal,
        plan,
        history,
    }
}
