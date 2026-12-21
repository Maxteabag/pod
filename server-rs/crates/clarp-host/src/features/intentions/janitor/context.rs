use super::{Row, clip};
use crate::fleet::Member;
use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::{Entry, Message};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn upload(word: &str) -> Option<&Path> {
    let token = word.trim_matches(['(', ')', '[', ']', '<', '>', '"', '\'', '`', ',', ';']);
    let path = Path::new(token.strip_prefix("file://").unwrap_or(token));
    (path.is_absolute() && token.contains("/uploads/")).then_some(path)
}

// Only current user text supplies file references. Resolve complete tokens,
// never a substring of a URL or a path cut off by the prompt length limit.
// The transport checks ownership and decodes the contents, regardless of name.
pub(super) fn images(rows: &[Row]) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut paths = Vec::new();
    for row in rows.iter().filter(|r| r.user) {
        let visible = clip(&row.text, 16000);
        let complete = if visible.len() < row.text.len() {
            visible
                .rsplit_once(char::is_whitespace)
                .map_or("", |(head, _)| head)
        } else {
            visible
        };
        for path in complete.split_whitespace().filter_map(upload) {
            if seen.insert(path) {
                paths.push(path.to_owned());
            }
        }
    }
    paths
}

pub(super) fn prompt(text: &str, chars: usize) -> String {
    let mut cleaned = String::new();
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        if upload(word).is_some() {
            cleaned.push_str("[attachment]");
            cleaned.push_str(&piece[word.len()..]);
        } else {
            cleaned.push_str(piece);
        }
    }
    clip(&cleaned, chars).to_owned()
}

pub(super) const VISIBLE: Which = Which::WithoutAutomatedOrCoordination;

pub(super) fn committed(
    entries: &[Versioned],
    conversation: &str,
    limit: usize,
    chars: usize,
) -> Vec<Row> {
    let mut rows = entries
        .iter()
        .rev()
        .filter_map(|v| {
            if v.live || v.commentary {
                return None;
            }
            let (id, text, user) = match &v.entry {
                Entry::Note(n) => (&n.id, &n.text, false),
                _ if v.coordination.is_some() => return None,
                Entry::Message(m)
                    if !m.unminted && m.sender.is_none() && m.origin.is_user_send() =>
                {
                    (&m.id, &m.text, true)
                }
                Entry::Reply(r) => (&r.id, &r.text, false),
                _ => return None,
            };
            (!text.trim().is_empty()).then(|| Row {
                id: id.clone(),
                text: if user {
                    prompt(text, chars)
                } else {
                    clip(text, chars).to_owned()
                },
                is_note: matches!(v.entry, Entry::Note(_)),
                user,
                at_ms: v.ts_ms,
                conversation: conversation.into(),
            })
        })
        .take(limit)
        .collect::<Vec<_>>();
    rows.reverse();
    rows
}

pub(super) fn messages(rows: &[Row]) -> Vec<Value> {
    rows.iter()
        .map(|r| {
            if r.user {
                json!({"role":"user","text":prompt(&r.text,16000)})
            } else if r.is_note {
                json!({"role":"assistant","type":"note","text":clip(&r.text,16000)})
            } else {
                json!({"role":"assistant","text":clip(&r.text,16000)})
            }
        })
        .collect()
}

pub(super) async fn recent(member: &Member, first: &Row) -> Vec<Value> {
    // Use transcript order, including for messages in the same millisecond.
    let anchor = if first.user {
        Message::filed(&first.id).0
    } else {
        first.id.clone()
    };
    let Ok(Some(page)) = member.agent.before(anchor, 64, VISIBLE).await else {
        return vec![];
    };
    messages(&committed(&page.entries, &first.conversation, 8, 1200))
}
