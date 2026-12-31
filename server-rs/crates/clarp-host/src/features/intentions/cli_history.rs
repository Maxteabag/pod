//! `pod-admin intention history <session> [--all] [--search TERM] [--limit N] [--before ID]`
//!
//! Reads an agent's committed conversation history with pagination or full-chat
//! uncapped retrieval (`--all`) and search filtering (`--search`) so the Intentions
//! Janitor can inspect the entire conversation with no 24-message blind spot.

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::{Entry, Message};
use serde_json::{Value, json};

use super::janitor::shown;
use crate::artifact_tool::parse;
use crate::edge::App;
use crate::tools::ToolAnswer;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
const PAGE_FETCH: usize = 512;
const MAX_PAGES: usize = 64;
const MAX_TEXT_CHARS: usize = 16_000;

pub(super) async fn run(app: &App, args: &[String]) -> ToolAnswer {
    let parsed = match parse(
        args,
        &["--limit", "--before", "--search"],
        &["--all"],
        &["session"],
    ) {
        Ok(p) => p,
        Err(why) => return ToolAnswer::said(2, format!("pod-admin intention history: {why}")),
    };
    let session = parsed.positional.first().map_or("", String::as_str).trim();
    if session.is_empty() {
        return ToolAnswer::said(2, "pod-admin intention history: session is required");
    }
    let read_all = parsed.flags.contains("--all");
    let search = parsed
        .option("--search")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let limit = match parsed.option("--limit") {
        Some(raw) => match raw.trim().parse::<usize>() {
            Ok(n) if n > 0 => n.min(MAX_LIMIT),
            _ => {
                return ToolAnswer::said(
                    2,
                    "pod-admin intention history: --limit must be a positive integer",
                );
            }
        },
        None => DEFAULT_LIMIT,
    };
    let before = parsed
        .option("--before")
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let member = {
        let directory = app.fleet.directory();
        directory
            .by_session(session)
            .or_else(|| directory.anyone(session))
            .cloned()
    };
    let Some(member) = member else {
        return ToolAnswer::said(
            1,
            format!("pod-admin intention history: agent '{session}' not found"),
        );
    };
    if member.record.kept_apart() {
        let kept_by = if member.record.bound() {
            "is bound to a private provider"
        } else {
            "works for an organization"
        };
        return ToolAnswer::said(
            1,
            format!(
                "pod-admin intention history: agent '{}' {kept_by}",
                member.record.session
            ),
        );
    }

    let which = Which::WithoutAutomatedOrCoordination;
    let (mut rows, has_more) = if read_all || search.is_some() {
        let mut all_rows: Vec<Value> = Vec::new();
        let mut cursor = before.map(str::to_string);
        let mut more = false;
        for _ in 0..MAX_PAGES {
            let page = match fetch_page(&member, cursor.as_deref(), PAGE_FETCH, which).await {
                Ok(page) => page,
                Err(why) => {
                    return ToolAnswer::said(1, format!("pod-admin intention history: {why}"));
                }
            };
            let chunk = extract_messages(&page.entries, usize::MAX);
            more = page.has_more;
            let next_anchor = page.entries.first().and_then(entry_id).or_else(|| {
                chunk
                    .first()
                    .and_then(|row| row["id"].as_str())
                    .map(str::to_string)
            });
            if !chunk.is_empty() {
                let mut combined = chunk;
                combined.extend(all_rows);
                all_rows = combined;
            }
            if !page.has_more || next_anchor.is_none() || next_anchor == cursor {
                break;
            }
            cursor = next_anchor;
        }
        (all_rows, more)
    } else {
        let fetch = (limit.saturating_mul(4)).clamp(64, 2_000);
        let page = match fetch_page(&member, before, fetch, which).await {
            Ok(page) => page,
            Err(why) => {
                return ToolAnswer::said(1, format!("pod-admin intention history: {why}"));
            }
        };
        (extract_messages(&page.entries, limit), page.has_more)
    };

    if let Some(needle) = &search {
        rows.retain(|row| {
            row["text"]
                .as_str()
                .is_some_and(|text| text.to_lowercase().contains(needle))
        });
    }

    let oldest_id = rows
        .first()
        .and_then(|row| row["id"].as_str())
        .map(str::to_string);
    let payload = json!({
        "session": member.record.session,
        "name": member.record.persona,
        "cwd": member.record.cwd,
        "conversation_id": member.record.conversation_id,
        "count": rows.len(),
        "has_more": has_more,
        "oldest_id": oldest_id,
        "messages": rows,
    });
    ToolAnswer::printed(
        0,
        serde_json::to_string_pretty(&payload).unwrap_or_default(),
    )
}

async fn fetch_page(
    member: &crate::fleet::Member,
    before: Option<&str>,
    fetch: usize,
    which: Which,
) -> Result<clarp_actor::conversation::Page, String> {
    match before {
        Some(anchor) => match member.agent.before(anchor.to_string(), fetch, which).await {
            Ok(Some(page)) => Ok(page),
            Ok(None) => {
                let filed = Message::filed(anchor).0;
                member
                    .agent
                    .before(filed, fetch, which)
                    .await
                    .map_err(|why| why.0)?
                    .ok_or_else(|| format!("message '{anchor}' not found"))
            }
            Err(why) => Err(why.0),
        },
        None => member.agent.tail(fetch, which).await.map_err(|why| why.0),
    }
}

fn entry_id(v: &Versioned) -> Option<String> {
    match &v.entry {
        Entry::Message(m) => Some(m.id.clone()),
        Entry::Reply(r) => Some(r.id.clone()),
        Entry::Note(n) => Some(n.id.clone()),
        _ => None,
    }
}

fn extract_messages(entries: &[Versioned], limit: usize) -> Vec<Value> {
    let mut rows = entries
        .iter()
        .rev()
        .filter_map(|v| {
            if v.live || v.commentary {
                return None;
            }
            let (id, role, kind, text) = match &v.entry {
                Entry::Note(n) => (&n.id, "assistant", "note", &n.text),
                _ if v.coordination.is_some() => return None,
                Entry::Message(m)
                    if !m.unminted && m.sender.is_none() && m.origin.is_user_send() =>
                {
                    let id = if !m.told_id().is_empty() {
                        m.told_id()
                    } else {
                        m.id.as_str()
                    };
                    return (!m.text.trim().is_empty()).then(|| {
                        json!({
                            "id": id,
                            "role": "user",
                            "type": "message",
                            "at_ms": v.ts_ms,
                            "text": shown(&m.text, MAX_TEXT_CHARS),
                        })
                    });
                }
                Entry::Reply(r) => (&r.id, "assistant", "reply", &r.text),
                _ => return None,
            };
            (!text.trim().is_empty()).then(|| {
                json!({
                    "id": id,
                    "role": role,
                    "type": kind,
                    "at_ms": v.ts_ms,
                    "text": shown(text, MAX_TEXT_CHARS),
                })
            })
        })
        .take(limit)
        .collect::<Vec<_>>();
    rows.reverse();
    rows
}
