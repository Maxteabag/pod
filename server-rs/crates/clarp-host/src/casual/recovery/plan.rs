//! The prerequisite and the requested deliverable can have different
//! outcomes. Keep their evidence separate, even on a one-row page.
use super::{Entry, Page};
use clarp_actor::casual_results::{ObservedCheck, observed_check};

/// Bind an accepted limit to this brief using its owner message and the
/// corresponding acknowledgement. A nearby duration alone is insufficient.
fn deadline(page: &Page, turn: u64, trace: &str, subject: &str) -> Option<String> {
    let start = page.entries.iter().position(|r| {
        r.turn_number == Some(turn)
            && r.coordination.is_none()
            && matches!(&r.entry, Entry::Message(m) if m.trace_id.as_deref()==Some(trace))
    })?;
    let later = &page.entries[start + 1..];
    let mut limit = None;
    let acknowledgments: std::collections::HashMap<_, _> = later
        .iter()
        .filter_map(|row| {
            let Entry::Note(note) = &row.entry else {
                return None;
            };
            if note.turn != 0 || row.coordination.is_some() {
                return None;
            }
            Some((
                (note.id.strip_prefix("casual-")?, note.trace_id.as_deref()?),
                note.text.as_str(),
            ))
        })
        .collect();
    for row in later {
        let Entry::Message(m) = &row.entry else {
            continue;
        };
        if row.coordination.is_some()
            || !m.origin.is_user_send()
            || m.sender.is_some()
            || m.in_call()
            || !m.text_chat
        {
            continue;
        }
        let Some(id) = m.trace_id.as_deref() else {
            continue;
        };
        // Match only the direct, locally generated subject confirmation.
        let Some(&note) = acknowledgments.get(&(m.id.as_str(), id)) else {
            continue;
        };
        let text = m.text.trim().to_ascii_lowercase();
        let Some(correction) = text
            .strip_prefix("meaning ")
            .or_else(|| text.strip_prefix("i mean "))
        else {
            continue;
        };
        if note != format!("For the {subject}, {correction}.") {
            continue;
        }
        let (number, unit) = clarp_actor::conversation::plan_limit(&text)?;
        limit = Some(format!(
            "{number} {unit}{}",
            if number == 1 { "" } else { "s" }
        ));
    }
    limit
}

pub(super) fn report(
    page: &Page,
    turn: u64,
    trace: &str,
    question: &str,
    kind: Option<&str>,
) -> Option<String> {
    let (command, work) = clarp_actor::checked_plan(question)?;
    let (_, file) = command.split_once(' ')?;
    let subject = super::super::topics::plan_subject(work)?;
    if !super::super::chatter::clean(file) || subject.contains(['<', '>', '\n', '\r', '…']) {
        return None;
    }
    let calls = page
        .entries
        .iter()
        .filter(|r| r.coordination.is_none() && !r.live)
        .flat_map(|r| {
            r.tools.iter().chain(match &r.entry {
                Entry::Tool(c) => Some(c),
                _ => None,
            })
        });
    let observation = observed_check(calls, turn, trace, command)?;
    let cap =
        deadline(page, turn, trace, subject).map_or(String::new(), |s| format!(" (limit of {s})"));
    let plan = format!("I didn’t finish the {subject} plan{cap}.");
    let (result, next) = match observation {
        ObservedCheck::Unknown => (
            format!("The `{file}` result is unverified."),
            "I can check the existing output and see if the command is still running before trying again.",
        ),
        ObservedCheck::Verified {
            passed,
            failed,
            names,
        } => {
            let mut result = format!("`{file}` finished with {passed} passed and {failed} failed.");
            if failed > 0
                && names.len() == failed
                && names.iter().all(|s| super::super::chatter::clean(s))
            {
                result.push_str(&format!(" Failed tests — `{}`.", names.join("`, `")));
            }
            (result, "I can use that result without rerunning the check.")
        }
    };
    let cause = match kind {
        Some(clarp_kernel::failures::USAGE_LIMIT) => "I’ve reached the usage limit. ",
        Some(clarp_kernel::failures::TIMEOUT) => "My request timed out. ",
        _ => "",
    };
    Some(format!("{cause}{result}\n\n{plan} {next}"))
}
