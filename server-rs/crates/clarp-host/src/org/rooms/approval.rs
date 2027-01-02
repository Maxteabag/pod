//! What a turn that others' words started wants, and only the owner can let happen: a card the
//! owner alone sees.
//!
//! It stands in the chat of the agent that was asked. Whoever wrote those words is not told of it.
//! A yes gives the agent exactly what the card says, in its own conversation and with its own
//! tools; on a no the agent hears nothing
//! ([`clarp_kernel::artifacts::decisions::Decision::from_room`]). Only the owner in person can say
//! yes ([`is_rooms`]).

use clarp_kernel::artifacts::Artifact;
use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_kernel::artifacts::shared::Side;
use clarp_org::{
    Outside, OwnerRequest, RoomMessage, Verified, audit_signals, plain_name, quoted, who,
};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::{Seat, ToAnswer};
use crate::edge::App;
use crate::fleet::Member;
use crate::library::{self, Want};
use crate::org::audit::{self, Entry};
use crate::org::says::{Came, CameUp, LOOK_TWICE, came_up};

/// What the payload of a card says under it that came out of a room: where from.
pub(crate) const ROOM: &str = "org_room";
/// The same of a card that came out of a change of something the agent follows.
pub(in crate::org) const CHANGE: &str = "org_change";

/// Whether a card asks for what somebody in an organization wants.
pub(crate) fn is_rooms(card: &Artifact) -> bool {
    card.decision.as_ref().is_some_and(|asked| asked.from_room)
}

/// What started a turn, as the owner's card and the organization's record tell of it.
pub(in crate::org) struct Cause<'a> {
    pub org_id: &'a str,
    pub agent: &'a Member,
    /// Where it comes from, for the apps: what the card's payload says, and what it stands under.
    pub from: (&'static str, Value),
    /// Which fields of that two causes have in common of which only one may have the owner asked at
    /// a time: the owner's inbox is not theirs to fill.
    pub same: &'static [&'static str],
    /// What came up in the turn, as the owner reads of it ([`came_up`]).
    pub came: Came<'a>,
    /// Whether the words behind it look like an attack.
    pub suspect: bool,
    /// The same as the agent is told it with a yes, by the ids: the question that stands before
    /// what is wanted, and what stands beside that.
    pub question: String,
    pub context: String,
    pub reference_id: String,
    pub entry: Entry,
    /// Whether what the turn answers is said in a room.
    pub in_a_room: bool,
}

impl<'a> Cause<'a> {
    /// What was asked in a room and is answered in one turn. Where several asked, whose words led to
    /// what came up is not known: all of them are named, and the card stands for the `last` one.
    pub(super) fn messages(
        seat: &'a Seat,
        agent: &'a Member,
        (turn, last): (&'a ToAnswer, &'a Verified),
        from: Outside,
    ) -> Self {
        let (persona, room) = (&agent.record.persona, plain_name(&seat.room_name));
        let of: Vec<&RoomMessage> = turn.last_of_each().map(|one| &**one).collect();
        let writers: Vec<String> = of.iter().map(|one| who(one)).collect();
        let writers = writers.join(", ");
        let mut signals: Vec<&str> = Vec::new();
        for signal in turn.questions().flat_map(|one| audit_signals(&one.body)) {
            if !signals.contains(&signal) {
                signals.push(signal);
            }
        }
        let (question, by) = match of.len() {
            0 | 1 => (
                format!("Have {persona} do this for {writers}?"),
                String::new(),
            ),
            _ => (
                format!("Have {persona} do this?"),
                format!(", by one of these: {writers}"),
            ),
        };
        let mut context = format!(
            "Asked for in the room \"{room}\" ({}){by}. Nothing has been done, and nobody in the \
             room sees this card. If you allow it, {persona} does exactly this once, in its own \
             chat and with its own tools. What is to be said in the room afterwards goes out with: \
             pod-admin org room send --org {} --room {} --reply-to {} --text \"...\"",
            seat.org_id, seat.org_id, seat.room_id, last.id,
        );
        if !signals.is_empty() {
            context.push_str(LOOK_TWICE);
        }
        let named = json!({
            "org_id": seat.org_id,
            "room_id": seat.room_id,
            "room": room,
            "message_id": last.id,
            "from": writers,
            "from_user_id": last.from_user_id,
            "from_agent": last.from_agent,
            "signals": signals,
        });
        let mut entry = Entry::of("asked_owner", &seat.room_id, last)
            .agent(&seat.agent_id)
            .tier(from.tier());
        entry.from.clone_from(&writers);
        entry.signals = signals.iter().map(|signal| signal.to_string()).collect();
        Self {
            org_id: &seat.org_id,
            agent,
            from: (ROOM, named),
            same: &["org_id", "room_id", "from_user_id", "from_agent"],
            came: Came::Messages {
                of,
                room: &seat.room_name,
                between_two: seat.dm,
            },
            suspect: !signals.is_empty(),
            question,
            context,
            reference_id: last.id.clone(),
            entry,
            in_a_room: true,
        }
    }

    /// Whether a card is of the same one as this.
    fn is_of(&self, card: &Artifact) -> bool {
        let (under, named) = &self.from;
        let from = &card.payload[*under];
        self.same.iter().all(|field| from[*field] == named[*field])
    }

    /// The card. What others wrote stands in the question alone, quoted; everything else on it is
    /// the Host's own. `org`: what the organization is called.
    fn card(&self, org: Option<&str>, request: &OwnerRequest) -> Ask {
        let wanted = match request.detail.as_str() {
            "" => quoted(&request.tool),
            detail => quoted(&format!("{}\n{detail}", request.tool)),
        };
        let (under, named) = &self.from;
        let persona = &self.agent.record.persona;
        let told = ForAgent {
            question: format!("{}\n\n{wanted}", self.question),
            context: self.context.clone(),
        };
        let CameUp { card, by_name } = came_up(persona, org, &self.came, &wanted, self.suspect);
        Ask {
            payload: Some(Map::from_iter([((*under).to_string(), named.clone())]).into()),
            reference_id: self.reference_id.clone(),
            from_room: true,
            by_name,
            ..card.ask(told)
        }
    }

    /// Whether a message in a room started it, and not a change of something the agent follows.
    fn is_a_message(&self) -> bool {
        self.from.0 == ROOM
    }

    /// Why something is not done, as the turn's model is told it.
    fn not_done(&self) -> &'static str {
        if self.is_a_message() {
            NOT_IN_A_ROOM
        } else {
            NOT_AT_A_CHANGE
        }
    }

    /// What the turn's model is told of something that was not done.
    fn told(&self, tool: &str, what: &str) -> String {
        let not_said = if self.in_a_room { NOT_SAID_THERE } else { "" };
        format!("[{tool}]\n{what}{not_said}")
    }
}

/// The cards of this kind that wait for the owner, among an agent's.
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

/// Puts one request to the owner. Answers what the model of the turn is told of it.
pub(super) async fn ask(app: &App, cause: &Cause<'_>, request: &OwnerRequest) -> String {
    let tool = &request.tool;
    let entry = cause.entry.clone();
    if waiting(cause.agent, app.clock.now_ms())
        .iter()
        .any(|card| cause.is_of(card))
    {
        let detail = format!("{tool}: not passed on, a request of theirs waits already");
        audit::note(app, cause.org_id, entry.detail(&detail)).await;
        let what = if cause.is_a_message() {
            "this person asked for"
        } else {
            "was asked for here"
        };
        let why = format!(
            "Not done, and not passed on: something else {what} waits for your owner already."
        );
        return cause.told(tool, &why);
    }
    let card = cause.card(app.org.called(cause.org_id).as_deref(), request);
    match library::publish_request(app, cause.agent, Want::Request(Box::new(card), None)).await {
        Ok(_) => {
            audit::note(app, cause.org_id, entry.detail(tool)).await;
            cause.told(tool, &format!("{} {WAS_ASKED}", cause.not_done()))
        }
        Err(why) => {
            let detail = format!("{tool}: the owner could not be asked: {}", why.message());
            audit::note(app, cause.org_id, entry.detail(&detail)).await;
            cause.told(tool, cause.not_done())
        }
    }
}

const NOT_IN_A_ROOM: &str = "Not done: a turn in a room does not do this.";
const NOT_AT_A_CHANGE: &str = "Not done: a turn about a change does not do this.";
const WAS_ASKED: &str = "Your owner has been asked in private.";
const NOT_SAID_THERE: &str = " Say in the room at most that you cannot do it from here, and nothing \
                              about what your owner was asked.";

/// What the model of a rehearsed turn in a room is told of something its owner would be asked.
pub(super) fn was_asked(tool: &str, at_a_change: bool) -> String {
    let not_done = if at_a_change {
        NOT_AT_A_CHANGE
    } else {
        NOT_IN_A_ROOM
    };
    format!("[{tool}]\n{not_done} {WAS_ASKED}{NOT_SAID_THERE}")
}

/// The agent hears no more of where these came from: what was still wanted of its owner from there
/// is taken back. `from` are the fields that say where, under the name they stand under. Boxed,
/// since the answer to a card can itself be what takes an agent away from there.
pub(in crate::org) fn take_back<'a>(
    app: &'a App,
    agent_id: &'a str,
    under: &'static str,
    from: Value,
) -> BoxFuture<'a, ()> {
    Box::pin(withdraw_all(app, agent_id, under, from))
}

async fn withdraw_all(app: &App, agent_id: &str, under: &'static str, from: Value) {
    let directory = app.fleet.directory();
    let Some(agent) = directory.by_id(agent_id) else {
        return;
    };
    let is_from_there = |card: &Artifact| {
        let of = &card.payload[under];
        let mut fields = from.as_object().into_iter().flatten();
        of.is_object() && fields.all(|(field, value)| of[field] == *value)
    };
    for card in waiting(agent, app.clock.now_ms()) {
        let Some(asked) = card.decision.as_ref().filter(|_| is_from_there(&card)) else {
            continue;
        };
        let path = format!("{}/withdraw", asked.decision_id);
        let session = [("session".to_string(), json!(card.session))];
        let session = session.into_iter().collect();
        let done = library::decide(app, &path, (None, Side::Agent), None, &session).await;
        if let Err(why) = done {
            eprintln!(
                "clarp-host: a card out of an organization could not be taken back: {}",
                why.message()
            );
        }
    }
}

/// Whether a request as it is shown comes out of an organization. What it asks for is then not told
/// outside the apps: a push goes through the phone maker's service.
pub(crate) fn shown_from_room(artifact: &Value) -> bool {
    artifact["decision"]["from_room"] == true
}
