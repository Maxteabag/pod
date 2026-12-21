use super::{Row, clip};
use crate::fleet::Member;
use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::{Entry, Message};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

// Keep original prompts in the store and evidence verbatim. Only model-facing
// user text is rewritten, before clipping, including saved and recent prompts.
#[allow(clippy::expect_used)]
static ATTACHMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?ix)
        (?:file://)?~?/(?:[^\s<>"'`]*?/)?uploads/[^\s<>"'`]+?
        \.(?:(jpg|jpeg|png|webp|heic|heif|gif|bmp|tiff?|svg)|mp4|mov|webm|mkv|m4a|mp3|wav|ogg|opus|aac|pdf)\b
        |\[(?:attached\s+)?(?:(image|screenshot)|attachment|media|video|audio)(?:\s*:[^\]]*)?\]
        |<image>"#).expect("constant attachment pattern")
});

pub(in crate::features::intentions) fn has_attachment(text: &str) -> bool {
    ATTACHMENT.is_match(text)
}

pub(super) fn prompt(text: &str, chars: usize) -> String {
    let clean = ATTACHMENT.replace_all(text, |m: &regex::Captures<'_>| {
        if m.get(1).or(m.get(2)).is_some() || m[0].eq_ignore_ascii_case("<image>") {
            "[attached image]"
        } else {
            "[attached media]"
        }
    });
    clip(&clean, chars).to_owned()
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
