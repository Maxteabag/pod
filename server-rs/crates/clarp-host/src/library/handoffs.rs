//! The chat card of a live browser an agent hands to its user ([`crate::browser_handoff`]).

use clarp_actor::Marks;
use clarp_kernel::artifacts::browser_handoffs;
use clarp_kernel::artifacts::history::Author;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use serde_json::Value;

use super::{Done, New, Refused, Want, ask_agent};
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::ids;

/// The card of a live browser an agent hands to its user, in the chat of `member`, under the id its desk gave it.
pub(crate) async fn publish_handoff(
    app: &App,
    member: &Member,
    artifact_id: &str,
    payload: Value,
    turn: Option<&str>,
) -> Result<(), ApiError> {
    let trace = crate::turn_identity::publishing_trace(app, turn, &member.record.agent_id).await?;
    let new = New {
        kind: browser_handoffs::KIND.to_owned(),
        status: "active".to_owned(),
        title: payload["title"].as_str().unwrap_or_default().to_owned(),
        summary: payload["reason"].as_str().unwrap_or_default().to_owned(),
        artifact_id: artifact_id.to_owned(),
        payload: Some(payload),
        source_trace_id: trace,
        ..New::default()
    };
    let want = Want::Create {
        new,
        // A card the Host keeps up to date has no history, and nobody who wrote it.
        by: Author::Unknown,
        taken_elsewhere: false,
        live_elsewhere: false,
    };
    ask_agent(member, want).await.map(|_| ())
}

/// How a live browser ended.
#[derive(Clone, Copy)]
pub(crate) struct Ended<'a> {
    pub title: &'a str,
    pub handoff_id: &'a str,
    pub end: browser_handoffs::End,
    /// The agent that cancelled it (`agent:<session>`), where the user did not.
    pub cancelled_by: Option<&'a str>,
}

impl Ended<'_> {
    /// What the agent whose browser it is, by its session, is told, and how. `None`: it cancelled
    /// its own handoff and knows that it did.
    pub(super) fn word_for(&self, session: &str) -> Option<(Message, Admission, Marks)> {
        let agent = self
            .cancelled_by
            .map(|by| by.strip_prefix("agent:").unwrap_or(by));
        if agent == Some(session) {
            return None;
        }
        let message = Message {
            id: format!("browser-handoff-{}", self.handoff_id),
            text: self.end.prompt(self.title, self.handoff_id, agent),
            origin: Origin::Trigger {
                name: "automation".to_string(),
            },
            trace_id: Some(ids::hex(8)),
            sender: None,
            client: None,
            ..Message::default()
        };
        // The user's own word goes ahead of what else waits, as an approval does. An agent's
        // cancel is not that word.
        let user_word = self.end.by_the_user() && agent.is_none();
        let admission = if user_word {
            Admission::Queue
        } else {
            Admission::Background
        };
        let marks = Marks {
            user_word,
            ..Marks::default()
        };
        Some((message, admission, marks))
    }
}

/// Ends that card, once. `tells`: the card is in the chat of the agent whose browser it is, which
/// is told in the same write; another agent is told by [`tell_opener`].
pub(crate) async fn end_handoff(
    member: &Member,
    artifact_id: &str,
    ended: Ended<'_>,
    tells: bool,
) -> Result<Result<Done, Refused>, crate::agent::Unavailable> {
    let want = Want::EndHandoff {
        artifact_id: artifact_id.to_owned(),
        handoff_id: ended.handoff_id.to_owned(),
        end: ended.end,
        cancelled_by: ended.cancelled_by.map(str::to_owned),
        title: ended.title.to_owned(),
        tells,
    };
    member.agent.artifact(want).await
}

/// Tells the agent whose browser it is how its handoff ended, where the card is in another chat.
/// Told again it is the same message. One that moved to another Host is spoken to there.
pub(crate) async fn tell_opener(
    member: &Member,
    ended: Ended<'_>,
) -> Result<(), crate::agent::Unavailable> {
    if member.agent.require_here().is_err() {
        return Ok(());
    }
    let Some((message, admission, marks)) = ended.word_for(&member.record.session) else {
        return Ok(());
    };
    let sent = member.agent.send_marked(message, admission, None, marks);
    // Its trace is a new one, which no other message has.
    sent.await.map(|_| ())
}
