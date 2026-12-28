//! What a check looked at on the way to its answer, for the audit trail: its searches, pages,
//! files, commands and other tool calls, and the thoughts its tool tells, in their order. They are
//! read from the events the tool printed, by the interpreter that reads a turn's.

use clarp_backend::Signal;
use clarp_kernel::conversation::{ToolCall, ToolStatus};
use clarp_kernel::live::Glimpse;
use clarp_kernel::tools;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::audit::kept;
use crate::once::Acted;

/// The most steps kept of one check, and the most characters of each.
pub(crate) const MOST_STEPS: usize = 40;
pub(crate) const MOST_STEP: usize = 300;

const THOUGHT: &str = "thought";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Step {
    /// `web_search`, `fetch`, `read`, `search`, `list`, `exec`, `edit`, `write`, `mcp`, `agent`,
    /// `todo`, `other` or `thought`.
    pub kind: String,
    /// The tool's own name for what it called; empty for a thought.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool: String,
    /// The query, address, path, command or thought.
    pub detail: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

/// The steps of one check, and how many more there were.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Steps {
    pub kept: Vec<Step>,
    pub left_out: usize,
}

impl Steps {
    /// Reads them beside the Host's other work: a long run prints megabytes.
    pub(super) async fn of(provider: &str, acted: &Acted) -> Self {
        let (provider, printed) = (provider.to_owned(), acted.printed.clone());
        let answer = acted.answer.clone();
        tokio::task::spawn_blocking(move || Self::read(&provider, &printed, &answer))
            .await
            .unwrap_or_default()
    }

    pub(super) fn read(provider: &str, printed: &str, answer: &str) -> Self {
        let Some(tool) = clarp_backend::by_id(provider) else {
            return Self::default();
        };
        let mut interpreter = tool.interpreter(0, "proactive");
        let mut signals = Vec::new();
        // Each by its id: a call is told again as it ends, a thought as it grows.
        let mut found: Vec<(String, Step)> = Vec::new();
        for line in printed.lines() {
            let entry = clarp_spool::Entry::Out(line.to_owned());
            interpreter.on_record(&clarp_spool::Record { t: 0, entry }, &mut signals);
            for signal in signals.drain(..) {
                let (id, step) = match signal {
                    Signal::Tool(call) => (call.id.clone(), called(&call)),
                    Signal::Glimpse(Glimpse::Reasoning { id, text }) => (id, thought(text)),
                    _ => continue,
                };
                match found.iter_mut().rev().find(|(known, _)| *known == id) {
                    Some((_, known)) => *known = step,
                    None => found.push((id, step)),
                }
            }
        }
        let private = notes_for_agents(answer);
        let steps = found.into_iter().map(|(_, step)| step).filter(|step| {
            let said = step.detail.trim();
            step.kind != THOUGHT
                || !(said.is_empty() || private.iter().any(|note| said.contains(note)))
        });
        Self::within(steps.collect())
    }

    /// Where there are too many, thoughts go before what was looked at, the oldest first.
    fn within(mut steps: Vec<Step>) -> Self {
        let left_out = steps.len().saturating_sub(MOST_STEPS);
        let mut over = left_out;
        steps.retain(|step| {
            let goes = over > 0 && step.kind == THOUGHT;
            over -= usize::from(goes);
            !goes
        });
        steps.truncate(MOST_STEPS);
        for step in &mut steps {
            step.detail = kept(&step.detail, MOST_STEP);
        }
        Self {
            kept: steps,
            left_out,
        }
    }
}

fn thought(text: String) -> Step {
    Step {
        kind: THOUGHT.to_owned(),
        detail: text,
        ..Step::default()
    }
}

fn called(call: &ToolCall) -> Step {
    let described = tools::describe(&call.name, &call.input);
    let detail = described
        .command
        .or_else(|| looked_at(described.category, &call.input))
        .unwrap_or(described.label);
    let kind = match described.category {
        // One category there, for a search of the web and for a page of it.
        "fetch" if !detail.starts_with("http") => "web_search",
        category => category,
    };
    Step {
        kind: kind.to_owned(),
        tool: call.name.clone(),
        detail,
        failed: call.status == ToolStatus::Error,
    }
}

/// What a call was about, whole: the query, address or pattern, and where. What has no such field
/// is told as it was given.
fn looked_at(category: &str, input: &Value) -> Option<String> {
    let said = |fields: &[&str]| {
        let mut said = fields.iter().filter_map(|field| input[*field].as_str());
        said.find(|text| !text.trim().is_empty())
    };
    let whole = || {
        let given = input.as_object().is_some_and(|given| !given.is_empty());
        given.then(|| input.to_string())
    };
    if matches!(category, "mcp" | "other") {
        return whole();
    }
    let what = said(&["url", "query", "pattern", "description"]);
    let place = said(&["file_path", "filePath", "notebook_path", "path"]);
    match (what, place) {
        (Some(what), Some(place)) => Some(format!("{what} in {place}")),
        (Some(one), None) | (None, Some(one)) => Some(one.to_owned()),
        (None, None) => whole(),
    }
}

/// What an answer tells agents alone. It stays out of the trail, so a thought that quotes it does.
fn notes_for_agents(answer: &str) -> Vec<String> {
    let Ok(answer) = clarp_kernel::router::extract_json(answer) else {
        return Vec::new();
    };
    let messages = answer.get("messages").and_then(Value::as_array);
    let messages = messages.into_iter().flatten();
    answer
        .get("note_for_agent")
        .into_iter()
        .chain(messages.filter_map(|message| message.get("note_for_agent")))
        .filter_map(|note| note.as_str().map(str::trim))
        .filter(|note| !note.is_empty())
        .map(str::to_owned)
        .collect()
}
