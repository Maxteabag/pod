//! Pure headless presenter for the Intentions surface and detail drawer.

use chrono::{DateTime, Utc};
use clarp_core::i18n::{self, format};
use clarp_core::intentions::{IntentionChat, IntentionItem, IntentionStatus};
use clarp_core::tr;

use crate::ports::{IntentionsDataPort, Presenter};

// i18n-screen: intentions

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IntentionRowVm {
    pub id: String,
    pub title: String,
    /// What it needs from the user, when it needs something.
    pub state: String,
    /// Who has it, how far it has come and the latest word.
    pub detail: String,
    pub tone: String,
    pub progress: f32,
    pub updated_label: String,
    pub question: bool,
    /// The agent has answered and only the user can say that it is enough.
    pub answered: bool,
    pub unrouted: bool,
    pub actionable: bool,
    pub finished: bool,
    pub owner_label: String,
    pub owner_session: String,
    pub chat: IntentionChat,
    pub tracked: bool,
    pub linked_plan_id: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntentionPromptVm {
    pub text: String,
    pub session: String,
    pub time_label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntentionEvidenceVm {
    pub kind: String,
    pub label: String,
    pub target: String,
    pub clickable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntentionHistoryVm {
    pub status_label: String,
    pub actor: String,
    pub note: String,
    pub time_label: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IntentionDetailVm {
    pub question: bool,
    pub assigned: bool,
    pub answer: String,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub status: String,
    /// "Rachel, 2 of 4 steps, active"
    pub line: String,
    pub tone: String,
    pub tracked: bool,
    pub chat: IntentionChat,
    pub workers: String,
    pub checkpoint: String,
    pub progress: f32,
    pub updated_label: String,
    pub linked_plan_id: String,
    pub prompts: Vec<IntentionPromptVm>,
    pub evidence: Vec<IntentionEvidenceVm>,
    pub history: Vec<IntentionHistoryVm>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IntentionsSurfaceVm {
    pub items: Vec<IntentionRowVm>,
    pub uncaptured: Vec<IntentionRowVm>,
    pub filter: String,
    pub query: String,
    pub count_blocked: i32,
    pub count_active: i32,
    pub count_attention: i32,
    pub count_done: i32,
    pub count_all: i32,
    pub count_uncaptured: i32,
    pub loading: bool,
    pub mutating: bool,
    pub error: String,
    pub notice: String,
    pub evidence_gate_id: String,
    pub evidence_gate_message: String,
    pub selected: Option<IntentionDetailVm>,
}

/// Stateless presenter projecting [`IntentionsSurfaceVm`] from an [`IntentionsDataPort`].
#[derive(Debug, Default, Clone, Copy)]
pub struct IntentionsPresenter;

impl<'a, P: IntentionsDataPort + ?Sized> Presenter<(&'a P, DateTime<Utc>), IntentionsSurfaceVm>
    for IntentionsPresenter
{
    fn project(&self, (port, now): (&'a P, DateTime<Utc>)) -> IntentionsSurfaceVm {
        project_intentions_surface(port, now)
    }
}

/// "3 hours ago", in the user's language.
pub fn format_relative_stamp(epoch_ms: i64, now: DateTime<Utc>) -> String {
    if epoch_ms <= 0 {
        return String::new();
    }
    let ago = (now.timestamp_millis() - epoch_ms).max(0) / 1000;
    format::relative(i18n::current(), -ago)
}

/// How far it has come, as a fraction for the bar and in words. The fraction
/// is negative and the words empty where nothing is known.
pub fn progress_parts(item: &IntentionItem) -> (f32, String) {
    let Some(p) = item.effective_progress() else {
        return (-1.0, String::new());
    };
    let label = if item.total_steps > 0 {
        // i18n: Intentions, how many steps of the plan are finished
        tr!("{0} of {1} steps", item.completed_steps, item.total_steps)
    } else {
        String::new()
    };
    (p as f32, label)
}

/// The state in the user's words, as the status menu lists it.
pub fn status_name(status: IntentionStatus) -> String {
    match status {
        // i18n: Intentions, state of a request nobody has looked at yet
        IntentionStatus::Captured => tr!("New"),
        // i18n: Intentions, state of a request that is planned but not started
        IntentionStatus::Triaged => tr!("Planned"),
        // i18n: Intentions, state of a request an agent works on
        IntentionStatus::Active => tr!("Active"),
        // i18n: Intentions, state of finished work the user should look at
        IntentionStatus::Verify => tr!("Ready to check"),
        // i18n: Intentions, state of work that waits for an answer from the user
        IntentionStatus::WaitingOnYou => tr!("Waiting for you"),
        // i18n: Intentions, state of a request nothing has happened on for a while, so it may have been forgotten
        IntentionStatus::PossiblyDropped => tr!("Maybe dropped"),
        // i18n: Intentions, state of work that cannot go on
        IntentionStatus::Blocked => tr!("Blocked"),
        // i18n: Intentions, state of finished work
        IntentionStatus::Done => tr!("Done"),
        // i18n: Intentions, state of a request that was closed without being done
        IntentionStatus::Closed => tr!("Closed"),
        // i18n: Intentions, state of a request the user did not want
        IntentionStatus::Dismissed => tr!("Dismissed"),
    }
}

/// The parts that say something, as one sentence line.
fn line(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(", ")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn owner_label_for(port: &(impl IntentionsDataPort + ?Sized), item: &IntentionItem) -> String {
    if !item.owner_name.is_empty() {
        return item.owner_name.clone();
    }
    if !item.owner_session.is_empty() {
        return port.chat_name(&item.owner_session);
    }
    // i18n: Intentions, shown for the owner when no agent has the request
    tr!("No agent yet")
}

pub fn project_intention_row(
    port: &(impl IntentionsDataPort + ?Sized),
    item: &IntentionItem,
    selected_id: &str,
    now: DateTime<Utc>,
) -> IntentionRowVm {
    let (progress, steps) = progress_parts(item);
    let unrouted = item.source_kind == "quick_chat_unrouted" && item.owner_session.is_empty();
    let finished = item.status.is_finished();
    let owner = owner_label_for(port, item);
    let answered =
        item.question && item.is_tracked() && !finished && !item.answer.trim().is_empty();
    let latest = [&item.checkpoint, &item.live_summary, &item.summary]
        .into_iter()
        .find(|s| !s.trim().is_empty() && **s != item.title)
        .map(|s| one_line(s))
        .unwrap_or_default();
    let who = line(&[&owner, &steps]);
    let detail = if unrouted {
        // i18n: Intentions list, a message from Quick chat that no agent has taken
        tr!("From Quick chat, no agent yet")
    } else if answered {
        // i18n: Intentions list, the agent answered a question; {0} is the agent. The button beside it says "Yes, done"
        tr!("{0} has answered. Is it enough?", owner)
    } else if item.question && !item.answer.trim().is_empty() {
        one_line(&item.answer)
    } else if latest.is_empty() {
        who
    } else {
        // i18n: Intentions list, {0} is the agent and its steps ("Rachel, 2 of 4 steps"), {1} its latest words
        tr!("{0}. {1}", who, latest)
    };
    IntentionRowVm {
        id: item.id.clone(),
        title: item.title.clone(),
        state: if !item.is_tracked() {
            // i18n: Intentions list, state of work found in a chat that is not being tracked yet
            tr!("Suggested")
        } else if item.status.needs_attention() && !answered {
            status_name(item.status)
        } else {
            String::new()
        },
        detail,
        tone: item.status.tone().to_owned(),
        progress,
        updated_label: format_relative_stamp(item.updated_at, now),
        question: item.question,
        answered,
        unrouted,
        actionable: item.is_tracked()
            && !finished
            && (unrouted
                || item.status.needs_attention()
                || (item.question && item.answer.trim().is_empty())),
        finished,
        owner_label: owner,
        owner_session: item.owner_session.clone(),
        chat: item.chat_target(),
        tracked: item.is_tracked(),
        linked_plan_id: item.linked_plan_id.clone(),
        selected: item.id == selected_id,
    }
}

pub fn project_intentions_surface(
    port: &(impl IntentionsDataPort + ?Sized),
    now: DateTime<Utc>,
) -> IntentionsSurfaceVm {
    let selected_id = port.selected_intention_id();
    let items: Vec<IntentionRowVm> = port
        .filtered_intentions()
        .into_iter()
        .map(|item| project_intention_row(port, item, selected_id, now))
        .collect();
    let uncaptured: Vec<IntentionRowVm> = port
        .filtered_uncaptured_intentions()
        .into_iter()
        .map(|item| project_intention_row(port, item, selected_id, now))
        .collect();
    let summary = port.intentions_kind_summary();
    let (evidence_gate_id, evidence_gate_message) = match port.intentions_evidence_gate() {
        Some((id, msg)) => (id.to_owned(), msg.to_owned()),
        None => (String::new(), String::new()),
    };
    let selected = port.selected_intention().map(|sel| {
        let (progress, steps) = progress_parts(sel);
        let workers = sel
            .worker_sessions
            .iter()
            .map(|w| port.chat_name(w))
            .collect::<Vec<_>>()
            .join(", ");
        let prompts = sel
            .all_prompt_entries()
            .into_iter()
            .map(|entry| IntentionPromptVm {
                text: entry.text,
                session: if entry.session.is_empty() {
                    String::new()
                } else {
                    port.chat_name(&entry.session)
                },
                time_label: format_relative_stamp(entry.timestamp_ms, now),
            })
            .collect();
        let evidence = sel
            .evidence
            .iter()
            .map(|ev| IntentionEvidenceVm {
                kind: ev.kind.clone(),
                label: ev.display_label().to_owned(),
                target: ev.target.clone(),
                clickable: ev.web_url().is_some(),
            })
            .collect();
        let history = sel
            .status_history
            .iter()
            .rev()
            .map(|h| IntentionHistoryVm {
                status_label: status_name(h.status),
                actor: h.actor.clone(),
                note: h.note.clone(),
                time_label: format_relative_stamp(h.at_ms, now),
            })
            .collect();
        IntentionDetailVm {
            id: sel.id.clone(),
            title: sel.title.clone(),
            summary: sel.summary.clone(),
            question: sel.question,
            assigned: !sel.owner_session.is_empty(),
            answer: sel.answer.clone(),
            status: sel.status.as_str().to_owned(),
            line: line(&[
                &owner_label_for(port, sel),
                &steps,
                &status_name(sel.status).to_lowercase(),
            ]),
            tone: sel.status.tone().to_owned(),
            tracked: sel.is_tracked(),
            chat: sel.chat_target(),
            workers,
            checkpoint: sel.checkpoint.clone(),
            progress,
            updated_label: format_relative_stamp(sel.updated_at, now),
            linked_plan_id: sel.linked_plan_id.clone(),
            prompts,
            evidence,
            history,
        }
    });

    IntentionsSurfaceVm {
        items,
        uncaptured,
        filter: port.intentions_filter().id().to_owned(),
        query: port.intentions_query().to_owned(),
        count_blocked: summary.blocked as i32,
        count_active: summary.active_open_count() as i32,
        count_attention: summary.attention as i32,
        count_done: summary.finished_count() as i32,
        count_all: summary.total as i32,
        count_uncaptured: summary.uncaptured_count.max(port.uncaptured_count()) as i32,
        loading: port.intentions_loading(),
        mutating: port.intentions_mutating(),
        error: port.intentions_error().to_owned(),
        notice: port.intentions_notice().to_owned(),
        evidence_gate_id,
        evidence_gate_message,
        selected,
    }
}
