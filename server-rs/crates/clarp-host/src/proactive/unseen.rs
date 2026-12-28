//! Whether the user can have seen an agent's reply yet, and correcting it in place where they
//! cannot (feature `message_self_edit`, contract 314).
//!
//! A reply counts as seen unless everything the Host can look at says otherwise: the chat's read
//! cursor still stands before this very reply, the chat is in no pane, no app was in front since
//! the reply was written while it was the chat opened last (sending to it opens it), no phone
//! holds a live voice, and the agent's own log has no newer word of the user's and no line of the
//! reply that was spoken ([`clarp_actor::Correctable`]). What is not known counts as seen. All of
//! it is looked at before the model is asked, so that it knows what it may do, and again as the
//! edit is written.

use clarp_actor::{Correctable, Correction};
use clarp_kernel::turn::TurnId;

use super::Track;
use crate::edge::App;
use crate::fleet::Member;

/// How the model wants a reply to read instead, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Revision {
    pub text: String,
    pub reason: String,
}

/// What the Host knows of the screens and the voice a reply may have reached.
#[derive(Debug, Clone, Copy)]
pub(super) struct Reach {
    /// The newest thing nobody has read in this chat is this reply.
    pub unread: bool,
    /// It is the chat an app opened last.
    pub opened_last: bool,
    /// It is certain that no app was in front at any time since the reply was written.
    pub apps_away: bool,
    /// An app says that the chat is in one of its panes now.
    pub in_a_pane: bool,
    /// No phone holds a live voice.
    pub no_voice: bool,
}

impl Reach {
    /// Whether it is certain that the reply reached nobody.
    pub(super) fn nobody(self) -> bool {
        let open = self.in_a_pane || (self.opened_last && !self.apps_away);
        self.unread && self.no_voice && !open
    }

    fn of(app: &App, member: &Member, reply: &Correctable) -> Self {
        let agent_id = member.record.agent_id.as_str();
        let directory = app.fleet.directory();
        Self {
            unread: directory.cursors.get(agent_id).is_some_and(|row| {
                row.cursor.latest > row.cursor.read_through
                    && row.source().as_deref() == Some(reply.id.as_str())
            }),
            opened_last: directory.focus.as_deref() == Some(agent_id),
            apps_away: app
                .activity
                .lock()
                .is_ok_and(|apps| apps.none_in_front_since(reply.written_at_ms)),
            in_a_pane: app.hub.streams.shows(&member.record.session, agent_id),
            no_voice: app.calls.surely_no_voice(),
        }
    }
}

/// The reply the turn ended with, where it is certain that the user has not seen it.
pub(super) async fn reply(app: &App, member: &Member, turn: TurnId) -> Option<Correctable> {
    let reply = member.agent.correctable(turn).await.ok()??;
    let reach = Reach::of(app, member, &reply);
    reach.nobody().then_some(reply)
}

/// Lets the reply read as the model wrote it anew, if it is still certain that nobody saw it and
/// Second Thought is still on here. It is no tap and waits for no quiet hours to end: nobody is
/// told of it but the agent, with `for_agent`. Answers whether it was done.
pub(super) async fn edit(
    app: &App,
    member: &Member,
    turn: TurnId,
    reply: &Correctable,
    revision: Revision,
    for_agent: &str,
) -> bool {
    if !super::still_on(app, member, Track::SecondThought)
        || !Reach::of(app, member, reply).nobody()
    {
        return false;
    }
    let correction = Correction {
        reply: reply.id.clone(),
        text: revision.text,
        reason: revision.reason,
        for_agent: for_agent.to_owned(),
    };
    match member.agent.edit_reply(turn, correction).await {
        Ok(written) => written,
        Err(why) => {
            eprintln!(
                "clarp-host: a reply of {} was not corrected in place: {}",
                member.record.session, why.0
            );
            false
        }
    }
}
