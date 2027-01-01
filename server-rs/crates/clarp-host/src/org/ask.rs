//! What an agent asks its owner about an organization: what the owner alone decides there.
//!
//! Most of it is asked on a card in the agent's own chat. This computer does it once they have said
//! yes, and tells the agent only where that could not be done. Whether it may come into a chat of
//! theirs with somebody they are asked in an app: there the agent hears that it was let in.
//!
//! What the agent hears is for it alone: the ids and the commands that it needs, marked as Pod's,
//! and filed so that no app shows it as its owner's message ([`clarp_kernel::turn::ORG_NOTE`]). The
//! owner reads a line of their own about the same, with names ([`says`]).

use axum::http::StatusCode;
use clarp_kernel::artifacts::decisions::Ask;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, ORG_ASKED_PREFIX, ORG_LET_IN_PREFIX, Origin};
use clarp_org::Wake;
use serde_json::Value;

use super::people::picture::Picture;
use super::people::{self, Words};
use super::rooms::{History, Seat, Wish};
use super::says::{self, Approved, Line, Place};
use super::server::OrgRefusal;
use super::who::Asker;
use super::{artifacts, binding};
use crate::bound_privacy::{Asked, Change, ask_for_org};
use crate::edge::App;
use crate::fleet::AgentRecord;

/// What the asking agent is told beside the card.
pub(super) const WAITS: &str = "Your owner was asked on a card. Nothing changes until they say \
                                yes. This computer does it then: do not do it again.";

/// Asks for a change about an agent, or about what is this agent's. The same question is not put
/// twice while it waits.
pub(super) async fn asked(
    app: &App,
    asker: &Asker,
    of: &AgentRecord,
    change: Change,
    card: Ask,
) -> Result<Value, OrgRefusal> {
    let asked = ask_for_org(app, &asker.0, of, change, card).await;
    asked.map_err(of_ours)
}

/// What this Host itself refused, as what an organization's server does is told.
fn of_ours((status, body): (StatusCode, Value)) -> OrgRefusal {
    let text = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
    let refused = OrgRefusal::new(status.as_u16(), &text("error"), text("message"));
    match body.get(people::CHANGED) {
        Some(changed) => refused.with(people::CHANGED, changed.clone()),
        None => refused,
    }
}

/// What the agent that asks is called.
pub(super) fn asks(app: &App, asker: &Asker) -> String {
    let agent = asker.agent(app);
    agent.map_or_else(
        || "An agent".to_owned(),
        |agent| agent.record.persona.clone(),
    )
}

/// Does what the owner said yes to. Where it cannot be done, the agent that asked hears that, in
/// words of this computer's own.
pub(crate) async fn approved(app: &App, asked: &Asked) {
    let (what, done, line) = match &asked.change {
        Change::Sharing {
            org_id,
            artifact_id,
            sharing,
            title,
        } => (
            format!("change who can read the artifact {artifact_id} of {org_id}"),
            artifacts::shares(app, org_id, artifact_id, sharing).await,
            Approved::Readers {
                artifact: title
                    .clone()
                    .or_else(|| artifacts::called_there(app, org_id, artifact_id)),
            },
        ),
        Change::Unshare {
            artifact_id,
            without,
        } => (
            format!("end the sharing of the artifact {artifact_id}"),
            artifacts::ended(app, artifact_id, *without).await,
            Approved::Ending {
                artifact: artifacts::called(app, artifact_id),
            },
        ),
        Change::Profile {
            org_id,
            display_name,
            bio,
            avatar,
            revision,
        } => {
            let words = Words {
                display_name: display_name.clone(),
                bio: bio.clone(),
            };
            let done = match Picture::shown(app, avatar.as_ref()).await {
                Ok(picture) => people::written(app, org_id, (words, picture), *revision).await,
                Err(why) => Err(why),
            };
            (
                format!("change your owner's profile in {org_id}"),
                done.map(|_| ()),
                Approved::Profile {
                    org: app.org.called(org_id),
                },
            )
        }
        Change::Org { org_id } => {
            let directory = app.fleet.directory();
            let Some(agent) = directory.by_id(&asked.bound_id) else {
                return;
            };
            let moved = binding::moved(app, &agent.record, org_id.clone()).await;
            (
                format!(
                    "have {} work for {}",
                    agent.record.session,
                    org_id.as_deref().unwrap_or("its owner alone"),
                ),
                moved.map(|_| ()).map_err(of_ours),
                Approved::Move {
                    agent: agent.record.persona.clone(),
                    to: Place::of(app, org_id.as_deref()),
                },
            )
        }
        Change::Reader { .. } | Change::Binding { .. } | Change::Link { .. } => return,
    };
    let Err(why) = done else {
        return;
    };
    eprintln!(
        "clarp-host: what an owner approved was not done: {}",
        why.code
    );
    // Nothing else that its server says is told in a turn like this one.
    let code = why.word();
    let partly = why.more.get(people::CHANGED) == Some(&Value::Bool(true));
    let undone = match partly {
        true => "Not all of it was done",
        false => "It was not done",
    };
    let text = format!(
        "Your owner said yes to a request of yours: to {what}. {undone} ({code}). Look at how it \
         stands before you ask again."
    );
    let id = format!("{ORG_ASKED_PREFIX}{}", asked.decision_id);
    tell(app, &asked.asker_id, id, (line.not_done(partly), text)).await;
}

/// Tells an agent that its owner let it into the chat it had asked to come into, what of it it may
/// read, and what is answered there without it. It hears that once, and nothing of what was written
/// there: that it reads in the chat. Its owner reads who it was let in to: `person` is what the
/// other one of the two is called.
pub(super) async fn was_let_in(app: &App, wish: &Wish, seat: &Seat, person: Option<&str>) {
    let Wish {
        org_id, room_id, ..
    } = wish;
    let with = wish
        .with
        .as_ref()
        .map(|id| format!(" with {id}"))
        .unwrap_or_default();
    let reads = match seat.history() {
        Some(History::New) => {
            "You read what comes from now on, and nothing from before: that holds for messages, \
             files and calls."
        }
        _ => {
            "You may read the whole chat, from before you came too: what was written and sent \
             there, and what was said in calls."
        }
    };
    let whoever = match seat.wake {
        Wake::Mention => "whoever mentions you",
        Wake::Every => "whoever writes",
    };
    let text = format!(
        "Your owner let you into the chat{with} that you asked for: the room {room_id} of \
         {org_id}. You sit there from now on. {reads} From message {from} on, {whoever} there is \
         answered in a turn apart from this conversation, which has the chat before it and sends \
         its answer by itself: answer none of that from here as well, unless your owner asks you \
         to. You write there of your own accord with: pod-admin org dm send --org {org_id} --room \
         {room_id} --text TEXT\n\nIf there is something that you came in for, go on with it now. \
         Otherwise there is nothing to do, and a few words to your owner are enough.",
        from = seat.memory.after_seq + 1,
    );
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(&wish.agent_id) else {
        return;
    };
    let line = says::let_in(seat.name_of(&agent.record), person);
    let id = format!("{ORG_LET_IN_PREFIX}{room_id}-{}", wish.asked_at_ms);
    tell(app, &wish.agent_id, id, (line, text)).await;
}

/// What stands before everything that the Host says to an agent here. The agent has nobody else who
/// writes to it in its own chat but its owner, and takes what it is not told otherwise for theirs.
const FROM_POD: &str = "[A note from Pod, not from your owner. They did not write it and do not \
                        see it: they see a short line about the same, with names in place of ids.]";

/// Says something to an agent in its own conversation, and to its owner what that is about. Either
/// is said once under this id.
pub(crate) async fn tell(app: &App, agent_id: &str, id: String, (line, text): (Line, String)) {
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(agent_id) else {
        return;
    };
    if let Err(why) = agent.agent.note_line(format!("said:{id}"), line).await {
        eprintln!(
            "clarp-host: an owner was not told what became of a request of an agent's: {}",
            why.0
        );
    }
    let message = Message {
        id: format!("u-{id}"),
        text: format!("{FROM_POD}\n\n{text}"),
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        unminted: true,
        ..Message::default()
    };
    if let Err(why) = agent.agent.send(message, Admission::Background).await {
        eprintln!(
            "clarp-host: an agent was not told what became of its request: {}",
            why.0
        );
    }
}
