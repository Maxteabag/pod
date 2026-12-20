use super::{Row, clip};
use crate::fleet::Member;
use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::{Entry, Message};
use serde_json::{Value, json};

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
                text: clip(text, chars).to_owned(),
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
        .map(|r| json!({"role":if r.user {"user"} else {"assistant"}, "text":clip(&r.text,16000)}))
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
