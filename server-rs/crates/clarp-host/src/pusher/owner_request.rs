//! What the owner last wrote in a chat before the agent said what an alert tells of, for the
//! Attention Arbiter: an answer is judged beside its question.

use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::{Versioned, Which};
use serde::Serialize;

use super::{Works, attention_arbiter};
use crate::fleet::Member;
use crate::proactive::exchanges;

/// How many of a chat's newest rows are looked through, and how long reading them may hold up
/// the push.
const ROWS: usize = 240;
const WITHIN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerRequest {
    pub text: String,
    pub secs_ago: i64,
}

/// The owner's last words before the row `message_id`, or in the chat where no row is named.
/// `None` where there are none, they could not be read, or the agent is bound to a model provider
/// of its own: its chat goes to no other.
pub(super) fn of(
    works: &Works,
    member: Option<&Arc<Member>>,
    message_id: &str,
    now_ms: i64,
) -> Option<OwnerRequest> {
    let member = member.filter(|member| !member.record.bound())?;
    let read = member
        .agent
        .tail_without_waking(ROWS, Which::WithoutAutomatedOrCoordination);
    let page = works
        .runtime
        .block_on(async { tokio::time::timeout(WITHIN, read).await });
    let Ok(Some(page)) = page else {
        eprintln!(
            "clarp-host: an alert of {} is judged without what the owner asked: its chat could not be read",
            member.record.session
        );
        return None;
    };
    before(&page.entries, message_id, now_ms)
}

fn before(rows: &[Versioned], message_id: &str, now_ms: i64) -> Option<OwnerRequest> {
    let until = rows
        .iter()
        .rposition(|row| !message_id.is_empty() && row.entry.id() == message_id)
        .map_or(rows.len(), |at| at + 1);
    let asked = exchanges::pair(&rows[..until]).pop()?;
    Some(OwnerRequest {
        text: attention_arbiter::message_for_model(&asked.user),
        secs_ago: now_ms.saturating_sub(asked.ts_ms).max(0) / 1_000,
    })
}
