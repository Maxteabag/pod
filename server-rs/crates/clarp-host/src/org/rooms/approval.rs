//! What a room wants that only the owner can let happen: a card the owner alone sees.
//!
//! It stands in the chat of the agent that was asked. The room is not told of it. A yes gives the
//! agent exactly what the card says, in its own conversation and with its own tools; on a no the
//! agent hears nothing ([`clarp_kernel::artifacts::decisions::Decision::from_room`]). Only the
//! owner in person can say yes ([`is_rooms`]).

use clarp_kernel::artifacts::Artifact;
use clarp_kernel::artifacts::decisions::Ask;
use clarp_org::{OwnerRequest, TrustTier, Verified, audit_signals, plain_name, quoted, who};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::Seat;
use crate::edge::App;
use crate::fleet::Member;
use crate::library::{self, Want};
use crate::org::audit::{self, Entry};

/// What the payload of such a card says where it comes from under.
pub(crate) const ROOM: &str = "org_room";

/// Whether a card asks for what somebody in a room wants.
pub(crate) fn is_rooms(card: &Artifact) -> bool {
    card.decision.as_ref().is_some_and(|asked| asked.from_room)
}

/// The cards out of rooms that wait for the owner, among an agent's.
fn waiting(agent: &Member, now: i64) -> Vec<Artifact> {
    let view = agent.agent.view();
    let open = |card: &&Artifact| {
        is_rooms(card) && card.decision.as_ref().is_some_and(|asked| asked.open(now))
    };
    view.books
        .artifacts
        .artifacts()
        .filter(open)
        .cloned()
        .collect()
}

/// Puts one request to the owner. Answers what the model of the turn is told of it. Whoever has
/// a request waiting gets no second one: the owner's inbox is not theirs to fill.
pub(super) async fn ask(
    app: &App,
    seat: &Seat,
    agent: &Member,
    message: &Verified,
    tier: TrustTier,
    request: &OwnerRequest,
) -> String {
    let tool = &request.tool;
    let of_them = |card: &Artifact| {
        let from = &card.payload[ROOM];
        from["room_id"] == seat.room_id
            && from["from_user_id"] == message.from_user_id
            && from["from_agent"] == json!(message.from_agent)
    };
    let entry = Entry::of("asked_owner", &seat.room_id, message)
        .agent(&seat.agent_id)
        .tier(tier);
    if waiting(agent, app.clock.now_ms()).iter().any(of_them) {
        let detail = format!("{tool}: not passed on, a request of theirs waits already");
        audit::note(app, &seat.org_id, entry.detail(&detail)).await;
        return format!(
            "[{tool}]\nNot done, and not passed on: something else this person asked for waits \
             for your owner already. Say in the room at most that you cannot do it from here."
        );
    }
    let card = card(seat, agent, message, request);
    match library::publish_request(app, agent, Want::Request(Box::new(card), None)).await {
        Ok(_) => {
            audit::note(app, &seat.org_id, entry.detail(tool)).await;
            was_asked(tool)
        }
        Err(why) => {
            let detail = format!("{tool}: the owner could not be asked: {}", why.message());
            audit::note(app, &seat.org_id, entry.detail(&detail)).await;
            format!("[{tool}]\nNot done: a turn in a room does not do this.")
        }
    }
}

/// What the model is told of something the owner was asked.
pub(super) fn was_asked(tool: &str) -> String {
    format!(
        "[{tool}]\nNot done: a turn in a room does not do this. Your owner has been asked in \
         private. Say in the room at most that you cannot do it from here, and nothing about what \
         your owner was asked."
    )
}

/// The card. What the peer wrote stands in the question alone, quoted; everything else on it is
/// the Host's own.
fn card(seat: &Seat, agent: &Member, message: &Verified, request: &OwnerRequest) -> Ask {
    let (persona, room) = (&agent.record.persona, plain_name(&seat.room_name));
    let from = who(message);
    let wanted = match request.detail.as_str() {
        "" => quoted(&request.tool),
        detail => quoted(&format!("{}\n{detail}", request.tool)),
    };
    let question = format!("Have {persona} do this for {from}?\n\n{wanted}");
    let signals = audit_signals(&message.body);
    let mut context = format!(
        "Asked for in the room \"{room}\" ({}). Nothing has been done, and nobody in the room sees \
         this card. If you allow it, {persona} does exactly this once, in its own chat and with \
         its own tools. What is to be said in the room afterwards goes out with: pod-admin org \
         room send --org {} --room {} --reply-to {} --text \"...\"",
        seat.org_id, seat.org_id, seat.room_id, message.id,
    );
    if !signals.is_empty() {
        context
            .push_str(" The message reads like known attempts to take over an agent: look twice.");
    }
    Ask {
        title: format!("{from} asks {persona} for something in {room}"),
        question: json!(question),
        context: json!(context),
        yes_label: json!("Allow once"),
        no_label: json!("No"),
        payload: Some(json!({ ROOM: {
            "org_id": seat.org_id,
            "room_id": seat.room_id,
            "room": room,
            "message_id": message.id,
            "from": from,
            "from_user_id": message.from_user_id,
            "from_agent": message.from_agent,
            "signals": signals,
        }})),
        reference_id: message.id.clone(),
        from_room: true,
        ..Ask::default()
    }
}

/// The agent sits in the room no more: what the room still wanted of its owner is taken back.
/// Boxed, since the answer to a card can itself be what moves an agent out of its rooms.
pub(super) fn take_back<'a>(app: &'a App, seat: &'a Seat) -> BoxFuture<'a, ()> {
    Box::pin(withdraw_all(app, seat))
}

async fn withdraw_all(app: &App, seat: &Seat) {
    let directory = app.fleet.directory();
    let Some(agent) = directory.by_id(&seat.agent_id) else {
        return;
    };
    for card in waiting(agent, app.clock.now_ms()) {
        let from = &card.payload[ROOM];
        if from["room_id"] != seat.room_id || from["org_id"] != seat.org_id {
            continue;
        }
        let Some(asked) = &card.decision else {
            continue;
        };
        let path = format!("{}/withdraw", asked.decision_id);
        let session = [("session".to_string(), json!(card.session))];
        let done = library::decide(app, &path, None, None, &session.into_iter().collect()).await;
        if let Err(why) = done {
            eprintln!(
                "clarp-host: a card out of a room could not be taken back: {}",
                why.message()
            );
        }
    }
}

/// Whether a request as it is shown comes out of a room. What it asks for is then not told
/// outside the apps: a push goes through the phone maker's service.
pub(crate) fn shown_from_room(artifact: &Value) -> bool {
    artifact["decision"]["from_room"] == true
}
