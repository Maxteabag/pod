//! What an agent asks its owner about an organization: what the owner alone decides there.
//!
//! Most of it is asked on a card in the agent's own chat. This computer does it once they have said
//! yes, and tells the agent only where that could not be done. Whether it may come into a chat of
//! theirs with somebody they are asked in an app: there the agent hears what they answered.
//!
//! What the agent hears is for it alone: the ids and the commands that it needs, marked as Pod's,
//! and filed so that no app shows it as its owner's message ([`clarp_kernel::turn::ORG_NOTE`]). The
//! owner reads a line of their own about the same, with names ([`says`]).

use axum::http::StatusCode;
use clarp_kernel::artifacts::decisions::Ask;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, ORG_ASKED_PREFIX, ORG_LET_IN_PREFIX, Origin};
use clarp_org::Wake;
use clarp_privacy::policy::{Belonging, CallPart};
use serde_json::{Value, json};

use super::doer::agreed_to;
use super::people::picture::Picture;
use super::people::{self, Words};
use super::rooms::{self, End, History, Seat, Wish};
use super::routes::org_of;
use super::says::{self, Approved, Line, Place};
use super::server::OrgRefusal;
use super::who::Asker;
use super::{artifacts, belonging, binding, settings};
use crate::bound_privacy::{Asked, Change, ask_for_itself, ask_for_org};
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};

/// What the asking agent is told beside the card.
pub(super) const WAITS: &str = "Your owner was asked on a card. Nothing changes until they say \
                                yes. This computer does it then: do not do it again.";

/// What an agent is told that did at once what its owner had told it to do, in place of a card.
pub(super) const SAY_SO: &str = "Tell your owner in one sentence what you did, and for whom: by \
                                 name, and without ids.";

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

/// The same for a change about what belongs to no agent, which a janitor may ask for as well.
pub(super) async fn asked_by(
    app: &App,
    asker: &Member,
    change: Change,
    card: Ask,
) -> Result<Value, OrgRefusal> {
    let made = ask_for_itself(app, asker, change, card).await;
    let made = made.map_err(of_ours)?;
    Ok(json!({
        "artifact_id": made["artifact_id"],
        "decision_id": made["decision"]["decision_id"],
    }))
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
    if let Some(name) = crate::client_control::nameless() {
        return name.to_owned();
    }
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
        Change::Share {
            org_id,
            artifact_id,
            auto_push,
            readers,
            title,
        } => (
            format!("share the artifact {artifact_id} with {org_id}"),
            artifacts::hands_on(app, (org_id, artifact_id), *auto_push, readers).await,
            Approved::Sharing {
                artifact: Some(title.clone()),
                org: app.org.called(org_id),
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
        Change::Removal {
            org_id,
            artifact_id,
            title,
        } => (
            format!("have the artifact {artifact_id} removed from {org_id}"),
            artifacts::removed(app, org_id, artifact_id).await,
            Approved::Ending {
                artifact: Some(title.clone()),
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
            let done = async {
                let by = agreed_to(app, &org_of(app, org_id)?, asked).await?;
                let picture = Picture::shown(app, avatar.as_ref()).await?;
                people::written(app, org_id, (words, picture), *revision, Some(by)).await
            };
            let done = done.await;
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
        Change::Call {
            org_id,
            call_id,
            part,
            with,
        } => {
            let what = match part {
                CallPart::Recording => "the recording",
                CallPart::Text => "the text",
            };
            (
                format!("delete {what} of the call {call_id} in {org_id}"),
                rooms::deleted_of_a_call(app, (org_id, call_id), *part, asked).await,
                Approved::OfACall {
                    part: *part,
                    with: with.clone(),
                },
            )
        }
        Change::Belonging(what) => {
            let (to, org_id) = match what {
                Belonging::Join { url, .. } => (format!("join the organization at {url}"), None),
                Belonging::Leave { org_id, .. } => (format!("leave {org_id}"), Some(org_id)),
                Belonging::Invite { org_id, .. } => {
                    (format!("invite somebody to {org_id}"), Some(org_id))
                }
            };
            // What it is called is asked before: once it is left nobody here knows that.
            let called = org_id.and_then(|org_id| app.org.called(org_id));
            let done = belonging::agreed(app, what, asked).await;
            let line = Approved::Belonging {
                what: what.clone(),
                org: called,
            };
            let done = match done {
                Ok(hears) => return is_done(app, asked, &line, hears).await,
                Err(why) => Err(why),
            };
            (to, done, line)
        }
        Change::OrgSettings { org_id, changes } => (
            format!("change your settings for {org_id}"),
            settings::apply(app, org_id, changes).await,
            Approved::Settings {
                org: app.org.called(org_id),
            },
        ),
        Change::Reader { .. }
        | Change::Binding { .. }
        | Change::Link { .. }
        | Change::Device { .. } => return,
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
    // It stands in the journal where it could not be told.
    let _ = tell(app, &asked.asker_id, id, (line.not_done(partly), text)).await;
}

/// What its owner said yes to is done. They read that, and the agent what it has to know for it.
async fn is_done(app: &App, asked: &Asked, what: &Approved, hears: Option<String>) {
    let Some(line) = what.done() else {
        return;
    };
    let text = hears.unwrap_or_else(|| "That is done, as your owner said yes to it.".to_owned());
    let id = format!("{ORG_ASKED_PREFIX}{}", asked.decision_id);
    let _ = tell(app, &asked.asker_id, id, (line, text)).await;
}

/// What an agent that has itself sit down in a room is told of what is answered there without it.
/// Whoever seats another one is not told.
pub(super) fn answers_without(asker: &Asker, seat: &Seat, just_now: bool) -> Option<String> {
    let itself = asker.0.agent_id() == Some(seat.agent_id.as_str());
    itself.then(|| answered_apart(seat, just_now))
}

/// What is answered in a room in a turn apart, as the agent is told that sits there. Where it sat
/// down just now, that says from which message on.
fn answered_apart(seat: &Seat, just_now: bool) -> String {
    let since = match just_now {
        true => format!("From message {} on", seat.memory.after_seq + 1),
        false => "As before".to_owned(),
    };
    let whoever = match seat.wake {
        Wake::Mention => "whoever mentions you",
        Wake::Every => "whoever writes",
    };
    let it = if seat.dm { "chat" } else { "room" };
    format!(
        "{since}, {whoever} there is answered in a turn apart from this conversation, which has the \
         {it} before it and sends its answer by itself: answer none of that from here as well, unless \
         your owner asks you to."
    )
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
    let text = format!(
        "Your owner let you into the chat{with} that you asked for: the room {room_id} of \
         {org_id}. You sit there from now on. {reads} {apart} You write there of your own accord \
         with: pod-admin org dm send --org {org_id} --room {room_id} --text TEXT\n\nIf there is \
         something that you came in for, go on with it now. Otherwise there is nothing to do, and a \
         few words to your owner are enough.",
        apart = answered_apart(seat, true),
    );
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(&wish.agent_id) else {
        return;
    };
    let line = says::let_in(seat.name_of(&agent.record), person);
    let id = format!("{ORG_LET_IN_PREFIX}{room_id}-{}", wish.asked_at_ms);
    tell(app, &wish.agent_id, id, (line, text)).await;
}

/// Tells an agent that it does not come into the chat it had asked to come into, how that came, and
/// that nobody is to be asked for it any more. It hears that once, whatever it does then. Its owner
/// reads who it was not let in to. Answers whether both of them were told.
pub(super) async fn was_not_let_in(app: &App, wish: &Wish, how: End, person: Option<&str>) -> bool {
    let Wish {
        org_id, room_id, ..
    } = wish;
    let (with, again) = match &wish.with {
        Some(id) => (
            format!(" with {id}"),
            format!("open --org {org_id} --with {id}"),
        ),
        None => (
            String::new(),
            format!("invite --org {org_id} --room {room_id}"),
        ),
    };
    let what = match (&wish.sat, how) {
        (None, End::Refused) => {
            format!("Your owner said no: you do not come into the chat{with} that you asked for")
        }
        (None, End::Gone) => format!(
            "Your request was taken away without an answer: you do not come into the chat{with} \
             that you asked for"
        ),
        (Some(_), End::Refused) => "You were moved to this computer, and your owner was asked \
                                    whether you may go on from here in a chat that you sat in. They \
                                    said no: you do not sit any more in this chat"
            .to_owned(),
        (Some(_), End::Gone) => "You were moved to this computer, and your owner was asked whether \
                                 you may go on from here in a chat that you sat in. That was taken \
                                 away without an answer: you do not sit any more in this chat"
            .to_owned(),
    };
    let why = match how {
        End::Refused => "",
        End::Gone => {
            " Your owner took it away in an app of theirs, or the other person is no longer in the \
             organization."
        }
    };
    let text = format!(
        "{what}: the room {room_id} of {org_id}.{why} Nothing of it waits for your owner any more, \
         so do not ask them to accept it. Ask again only once they tell you to: pod-admin org dm \
         {again}\n\nIf you wanted something there, say to your \
         owner in a few words what you can do without it, or what cannot be done. Otherwise there is \
         nothing to do, and a few words are enough."
    );
    let line = says::not_let_in(&wish.name, person, how);
    let id = format!("{ORG_ASKED_PREFIX}{}", wish.seat_id);
    tell(app, &wish.agent_id, id, (line, text)).await
}

/// What stands before everything that the Host says to an agent here. The agent has nobody else who
/// writes to it in its own chat but its owner, and takes what it is not told otherwise for theirs.
const FROM_POD: &str = "[A note from Pod, not from your owner. They did not write it and do not \
                        see it: they see a short line about the same, with names in place of ids.]";

/// Says something to an agent in its own conversation, and to its owner what that is about. Either
/// is said once under this id, and told in the journal where it could not be said. Answers whether
/// both were said.
pub(crate) async fn tell(
    app: &App,
    agent_id: &str,
    id: String,
    (line, text): (Line, String),
) -> bool {
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(agent_id) else {
        return true;
    };
    let shown = agent.agent.note_line(format!("said:{id}"), line).await;
    if let Err(why) = &shown {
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
    let sent = agent.agent.send(message, Admission::Background).await;
    if let Err(why) = &sent {
        eprintln!(
            "clarp-host: an agent was not told what became of its request: {}",
            why.0
        );
    }
    shown.is_ok() && sent.is_ok()
}
