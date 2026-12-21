//! `pod-admin intention history <session> [--limit N] [--before ID]`
//!
//! Reads an agent's committed conversation history with pagination so the
//! Intentions Janitor (or any authorized caller) can inspect the full chat
//! history without any artificial 24-message blind spot.

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::{Entry, Message};
use serde_json::{Value, json};

use super::janitor::clip;
use crate::artifact_tool::parse;
use crate::edge::App;
use crate::tools::ToolAnswer;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
const MAX_TEXT_CHARS: usize = 16_000;

pub(super) async fn run(app: &App, args: &[String]) -> ToolAnswer {
    let parsed = match parse(args, &["--limit", "--before"], &[], &["session"]) {
        Ok(p) => p,
        Err(why) => return ToolAnswer::said(2, format!("pod-admin intention history: {why}")),
    };
    let session = parsed.positional.first().map_or("", String::as_str).trim();
    if session.is_empty() {
        return ToolAnswer::said(2, "pod-admin intention history: session is required");
    }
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
    if member.record.bound() {
        return ToolAnswer::said(
            1,
            format!(
                "pod-admin intention history: agent '{}' is bound to a private provider",
                member.record.session
            ),
        );
    }

    // Request extra raw entries because the log includes tool/turn-end rows alongside
    // user messages, assistant replies, and notes.
    let fetch = (limit.saturating_mul(4)).clamp(64, 2_000);
    let which = Which::WithoutAutomatedOrCoordination;
    let page = match before {
        Some(anchor) => {
            let result = match member.agent.before(anchor.to_string(), fetch, which).await {
                Ok(Some(page)) => Ok(page),
                Ok(None) => {
                    let filed = Message::filed(anchor).0;
                    member
                        .agent
                        .before(filed, fetch, which)
                        .await
                        .and_then(|opt| {
                            opt.ok_or_else(|| {
                                crate::agent::Unavailable::new(format!(
                                    "message '{anchor}' not found"
                                ))
                            })
                        })
                }
                Err(why) => Err(why),
            };
            match result {
                Ok(page) => page,
                Err(why) => {
                    return ToolAnswer::said(1, format!("pod-admin intention history: {}", why.0));
                }
            }
        }
        None => match member.agent.tail(fetch, which).await {
            Ok(page) => page,
            Err(why) => {
                return ToolAnswer::said(1, format!("pod-admin intention history: {}", why.0));
            }
        },
    };

    let rows = extract_messages(&page.entries, limit);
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
        "has_more": page.has_more,
        "oldest_id": oldest_id,
        "messages": rows,
    });
    ToolAnswer::printed(
        0,
        serde_json::to_string_pretty(&payload).unwrap_or_default(),
    )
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
                            "text": clip(&m.text, MAX_TEXT_CHARS),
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
                    "text": clip(text, MAX_TEXT_CHARS),
                })
            })
        })
        .take(limit)
        .collect::<Vec<_>>();
    rows.reverse();
    rows
}
