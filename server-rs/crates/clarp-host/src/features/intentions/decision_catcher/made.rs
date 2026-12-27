//! What the agent made for its user, as the janitor is shown it beside the chat. Nothing here
//! says what a form is for: that a form was made is a reason to ask the janitor, no more.

use std::cmp::Reverse;

use clarp_kernel::artifacts::form_cards::{takes_answers, unanswered};
use clarp_kernel::artifacts::{Artifact, ArtifactBook, render_spec};
use clarp_kernel::python;
use serde_json::{Value, json};

use super::super::janitor::shown;
use crate::agent::View;

/// How many things are shown, the new forms and then the newest first. The janitor is told how
/// many more there are.
const ROWS: usize = 20;

/// The forms made since `since_ms` that nobody answered and no open card asks for. One the
/// running turn published is left until that turn is over, as its replies are.
pub(in super::super) fn new_forms(view: &View, since_ms: i64, now: i64) -> Vec<&Artifact> {
    let live = view.status.live.as_ref();
    let running = live.and_then(|live| live.trace_id.as_deref());
    forms_in(&view.books.artifacts, running, since_ms, now)
}

pub(super) fn forms_in<'a>(
    book: &'a ArtifactBook,
    running: Option<&str>,
    since_ms: i64,
    now: i64,
) -> Vec<&'a Artifact> {
    let asked = book.forms_asked(now);
    book.artifacts()
        .filter(|form| form.created_at >= since_ms && unanswered(form))
        .filter(|form| !asked.contains(form.artifact_id.as_str()))
        .filter(|form| form.source_trace_id.is_empty() || running != Some(&form.source_trace_id))
        .collect()
}

/// What was made or changed since `begins_ms`, and every form that could still be answered; and
/// how many of them are not among the rows.
pub(super) fn rows(
    book: &ArtifactBook,
    new: &[String],
    begins_ms: i64,
    now: i64,
) -> (Vec<Value>, usize) {
    let asked = book.forms_asked(now);
    let mut made: Vec<&Artifact> = book
        .artifacts()
        .filter(|item| item.deleted_at.is_none() && item.decision.is_none())
        .filter(|item| item.updated_at >= begins_ms || unanswered(item))
        .collect();
    let is_new = |item: &Artifact| new.contains(&item.artifact_id);
    made.sort_by_key(|item| (!is_new(item), Reverse(item.updated_at)));
    let not_shown = made.len().saturating_sub(ROWS);
    made.truncate(ROWS);
    made.sort_by_key(|item| item.created_at);
    let row = |item: &&Artifact| {
        let form = takes_answers(item) || item.kind == render_spec::KIND;
        let kind = if item.kind == "html_form" && !form {
            "report"
        } else {
            &item.kind
        };
        let mut row = json!({
            "id": item.artifact_id,
            "type": kind,
            "title": item.title,
            "summary": shown(&item.summary, 600),
            "status": item.status,
        });
        if form {
            row["takes_answers"] = json!(true);
            row["answered"] = json!(!item.submissions.is_empty());
            row["card_open"] = json!(asked.contains(item.artifact_id.as_str()));
        }
        if item.archived_at.is_some() {
            row["archived"] = json!(true);
        }
        if is_new(item) {
            row["new"] = json!(true);
            if let Some(schema) = item.payload.get("answer_schema") {
                row["answer_schema"] = json!(shown(&python::sorted_ascii(schema), 3000));
            }
        }
        row
    };
    (made.iter().map(row).collect(), not_shown)
}
