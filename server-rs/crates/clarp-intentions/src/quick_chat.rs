//! A Quick-Chat message stays unassigned until the Host admits it to a chat.
use crate::model::{PromptEntry, StatusHistoryEntry, TrackedIntentionRecord};
use crate::payload::clip_chars;

pub const UNROUTED: &str = "quick_chat_unrouted";

fn question(text: &str) -> bool {
    let first = text
        .split(|c: char| !c.is_alphabetic())
        .next()
        .unwrap_or_default()
        .to_lowercase();
    text.ends_with('?')
        || matches!(
            first.as_str(),
            "what"
                | "why"
                | "how"
                | "where"
                | "when"
                | "who"
                | "which"
                | "is"
                | "are"
                | "can"
                | "could"
                | "did"
                | "do"
                | "does"
                | "should"
                | "will"
                | "hva"
                | "hvorfor"
                | "hvordan"
                | "hvor"
                | "når"
                | "hvem"
                | "kan"
                | "er"
                | "har"
        )
}

fn normalized(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Prefer a client id over a newer identical phrase from a separate request.
fn matching(
    records: &[TrackedIntentionRecord],
    text: &str,
    id: &str,
    now: i64,
    window: i64,
) -> Option<usize> {
    let mut key = None;
    records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.source_kind == UNROUTED
                && r.owner_session.is_empty()
                && !matches!(r.status.as_str(), "done" | "verified_done" | "closed")
                && (0..=window).contains(&now.saturating_sub(r.updated_at))
        })
        .filter_map(|(i, r)| {
            let same_id = !id.is_empty() && r.prompt_entries.iter().any(|p| p.message_id == id);
            (same_id
                || r.prompt_entries
                    .iter()
                    .any(|p| normalized(&p.text) == *key.get_or_insert_with(|| normalized(text))))
            .then_some(((same_id, r.updated_at), i))
        })
        .max()
        .map(|(_, i)| i)
}

fn entry(text: &str, id: &str, now: i64, session: &str) -> PromptEntry {
    PromptEntry {
        id: format!("pe-{}", crate::id::hex(6)),
        text: text.into(),
        session: session.into(),
        timestamp_ms: now,
        message_id: id.into(),
    }
}

pub fn capture(
    records: &mut Vec<TrackedIntentionRecord>,
    text: &str,
    id: &str,
    now: i64,
) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let i = matching(records, text, id, now, 600_000).unwrap_or_else(|| {
        records.push(TrackedIntentionRecord {
            id: format!("int-{}", crate::id::hex(6)),
            source_kind: UNROUTED.into(),
            title: clip_chars(text, 160),
            kind: if question(text) { "question" } else { "task" }.into(),
            status: "waiting_on_you".into(),
            summary: "Quick-Chat couldn’t route this yet. Select an agent to continue.".into(),
            status_history: vec![StatusHistoryEntry {
                status: "waiting_on_you".into(),
                at_ms: now,
                actor: "router".into(),
                note: "No agent received this message".into(),
            }],
            created_at: now,
            ..Default::default()
        });
        records.len() - 1
    });
    let r = &mut records[i];
    if !r
        .prompt_entries
        .iter()
        .any(|p| p.message_id == id && p.text == text)
    {
        r.prompt_entries.push(entry(text, id, now, ""));
        if !r.source_prompts.iter().any(|s| s == text) {
            r.source_prompts.push(text.into());
        }
    }
    r.updated_at = now;
    Some(r.id.clone())
}

pub fn link(
    records: &mut [TrackedIntentionRecord],
    text: &str,
    id: &str,
    now: i64,
    session: &str,
    name: &str,
) -> Option<String> {
    let i = matching(records, text, id, now, 86_400_000)?;
    let r = &mut records[i];
    r.owner_session = session.into();
    r.owner_name = name.into();
    r.summary.clear();
    r.status = "active".into();
    r.updated_at = now;
    if !id.is_empty() && !r.prompt_entries.iter().any(|p| p.message_id == id) {
        r.prompt_entries.push(entry(text, id, now, session));
    }
    r.status_history.push(StatusHistoryEntry {
        status: r.status.clone(),
        actor: "user".into(),
        at_ms: now,
        note: format!("Delivered to {session}"),
    });
    Some(r.id.clone())
}
