//! A message from one agent to another that never ran (the other's folder is gone, its tool is
//! not installed or could not be started): the agent that sent it is told, once, with the
//! reason. Only the other agent's own chat said so before, and the sender waited for an answer
//! that could not come.

use std::sync::Arc;

use clarp_actor::{Marks, Unrun};
use clarp_kernel::conversation::Message;
use clarp_kernel::requests::{self, Who};
use clarp_kernel::turn::{Admission, Origin};

use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use crate::{bound_privacy, ids, peer_waits, wire};

/// Starts telling the senders. Each is told by itself: one that does not take its word now
/// holds up no other.
pub fn run(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        loop {
            for (recipient, unrun) in app.hub.unrun_wait().await {
                let app = app.clone();
                tokio::spawn(async move { tell(&app, &recipient, &unrun).await });
            }
        }
    });
}

/// The agent of this Host that sent the message, where it can be told: not one that is put away
/// or moved to another Host, nor the agent the message was for.
fn sender(app: &App, recipient: &AgentRecord, unrun: &Unrun) -> Option<Arc<Member>> {
    let directory = app.fleet.directory();
    directory
        .members
        .iter()
        .find(|member| member.record.agent_id == unrun.sender)
        .filter(|member| {
            member.record.agent_id != recipient.agent_id
                && member.record.archived_at_ms.is_none()
                && member.agent.require_here().is_ok()
        })
        .cloned()
}

async fn tell(app: &App, recipient: &AgentRecord, unrun: &Unrun) {
    let Some(sender) = sender(app, recipient, unrun) else {
        return;
    };
    let (from, to) = (&sender.record.agent_id, &recipient.agent_id);
    let why = peer_waits::reason_for(app, from, to, &unrun.why);
    // A goal that waits for the request is woken with the reason, or holds it while the user has
    // the goal paused or blocked, and needs no message beside it.
    if let Some(request) = requests::request_of(&unrun.message_id)
        && peer_waits::settle_unrun(app, &sender, request, why.unwrap_or(requests::NEVER_RAN)).await
    {
        return;
    }
    let who = Who {
        persona: &recipient.persona,
        session: &recipient.session,
    };
    // A recipient that may not read the sender was given that a message came. That is no word of
    // the sender's own, which knows the message by when it was sent and what that was answered.
    let withheld = bound_privacy::withheld_message_in(app, &sender.record, recipient);
    let text = Some(unrun.text.as_str()).filter(|text| withheld.as_deref() != Some(*text));
    let sent_at = wire::iso(unrun.sent_at_ms);
    let sent = (sent_at.as_str(), unrun.trace_id.as_deref());
    let message = Message {
        // Told again it is the same message.
        id: format!("unrun-{}", unrun.message_id),
        text: requests::unrun_text(&who, sent, text, why),
        // The Host's own word, which has no sender: where it cannot run either, nobody is told.
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        trace_id: Some(ids::hex(8)),
        ..Message::default()
    };
    let marks = Marks {
        coordination: Some(recipient.agent_id.clone()),
        ..Marks::default()
    };
    let sent = sender
        .agent
        .send_marked(message, Admission::Background, None, marks);
    if let Err(why) = sent.await {
        eprintln!(
            "clarp-host: agent {} was not told that its message to {} never ran: {}",
            sender.record.session, recipient.session, why.0
        );
    }
}
