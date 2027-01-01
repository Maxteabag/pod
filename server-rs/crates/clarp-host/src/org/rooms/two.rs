//! Chats between two people, where an organization's server has them. The two let agents in one by
//! one, and each reads the chat from where they said.
//!
//! The server knows this computer, and not which of its agents asks: it shows it what the agent
//! sees that was let in first. Which agent reads and hears what is kept to here. A server from
//! before such chats has nobody let in, and an agent sits there as in any other room.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Seat, seat_in, stream, valid_room_id};
use crate::edge::App;
use crate::fleet::AgentRecord;
use crate::org::members::{Joined, Membership};
use crate::org::routes::beside;
use crate::org::server::{OrgRefusal, Server};

/// What of a chat between two people an agent reads that comes into it: messages, files, artifacts
/// with their versions, and what was said in calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum History {
    /// Everything, from before it came too. Who says nothing of it asks for this.
    All,
    /// What comes from then on.
    New,
}

impl History {
    /// What somebody asks for. `None`: they say nothing of it.
    pub(super) fn read(asked: &Map<String, Value>) -> Result<Option<Self>, OrgRefusal> {
        let given = asked.get("history").filter(|given| !given.is_null());
        let read = given.map(|given| serde_json::from_value(given.clone()));
        read.transpose().map_err(|_| {
            let why = "history is \"all\" (the whole chat, from before the agent came too) or \
                       \"new\" (what comes from then on).";
            OrgRefusal::new(400, "invalid_history", why)
        })
    }

    /// What stands where a place or a request that is kept does not say it. Nobody is known to have
    /// opened what was there before, so that stays closed.
    pub(super) fn unsaid() -> Self {
        Self::New
    }
}

/// What let an agent into a chat, and from where on it reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LetIn {
    /// What its place there is known by at the server.
    pub seat_id: String,
    /// The last message it does not see.
    pub after_seq: u64,
    /// It reads what was put into the chat from then on, by the server's clock.
    pub since_ms: i64,
    /// What whoever let it in chose. The two above are what comes of it.
    #[serde(default = "History::unsaid")]
    pub history: History,
}

impl LetIn {
    fn read(seat: &Value) -> Option<Self> {
        let id = seat["seat_id"].as_str().filter(|id| valid_room_id(id))?;
        let (history, from) = match seat["history"].as_str() {
            Some("all") => (History::All, Some(0)),
            _ => (History::unsaid(), seat["created_at"].as_i64()),
        };
        Some(Self {
            seat_id: id.to_owned(),
            after_seq: seat["from_seq"].as_u64()?,
            since_ms: seat["from_ms"].as_i64().or(from)?,
            history,
        })
    }
}

/// The places the agents of this computer have in a chat, by the agents' names.
pub(super) struct Places(BTreeMap<String, LetIn>);

impl Places {
    pub(super) fn of(&self, agent: &AgentRecord) -> Option<&LetIn> {
        self.0.get(&agent.persona)
    }
}

pub(super) fn is_chat(room: &Value) -> bool {
    room["kind"] == "dm"
}

/// Who of this computer was let into this chat. `None`: its server does not have anybody let in.
/// Blocks.
pub(super) fn let_in(org: &Membership, room_id: &str) -> Result<Option<Places>, OrgRefusal> {
    if !org.card()?.dms {
        return Ok(None);
    }
    let server = org.server();
    let said = match server.get(&format!("/v1/rooms/{room_id}/agents")) {
        // A computer without an agent in there may not even ask.
        Err(why) if why.code == "room_forbidden" => json!({ "agents": [] }),
        said => said?,
    };
    let seats = said["agents"].as_array();
    let seats = seats.ok_or_else(|| OrgRefusal::unreadable(server.base()))?;
    let joined = org.joined();
    let ours = seats.iter().filter(|seat| is_ours(seat, &joined));
    let named = |seat: &Value| Some((seat["agent_name"].as_str()?.to_owned(), LetIn::read(seat)?));
    Ok(Some(Places(ours.filter_map(named).collect())))
}

/// Whether an agent of this computer has this place. Another computer of the same member's may
/// have an agent of the same name.
fn is_ours(seat: &Value, joined: &Joined) -> bool {
    let here = |host: &str| seat["host_id"] == host;
    seat["state"] == "active"
        && seat["owner_user_id"] == joined.user_id.as_str()
        && joined.host_id.as_deref().is_none_or(here)
}

/// Who the other one of a chat between two people is, by their id. `None`: this room is no such
/// chat, or this computer may not enter it. Blocks.
pub(in crate::org) fn other_of(
    org: &Membership,
    room_id: &str,
) -> Result<Option<String>, OrgRefusal> {
    let chats = listed(org)?.unwrap_or_default();
    let Some(chat) = chats.iter().find(|chat| chat["room_id"] == room_id) else {
        return Ok(None);
    };
    let other = chat["peer"]["user_id"].as_str();
    let unreadable = || OrgRefusal::unreadable(&org.joined().url);
    Ok(Some(other.ok_or_else(unreadable)?.to_owned()))
}

/// The chats between two people that this computer may enter, each with who the other one is.
/// `None`: its server is from before there were any. Blocks.
pub(super) fn listed(org: &Membership) -> Result<Option<Vec<Value>>, OrgRefusal> {
    if !org.card()?.dms {
        return Ok(None);
    }
    let server = org.server();
    match server.get("/v1/dms")?["dms"].take() {
        Value::Array(chats) => Ok(Some(chats)),
        _ => Err(OrgRefusal::unreadable(server.base())),
    }
}

/// Whether a room of this member's is a chat between two people. Blocks.
pub(in crate::org) fn is_between_two(server: &Server, room_id: &str) -> Result<bool, OrgRefusal> {
    Ok(stream::room(server, room_id)?.is_some_and(|room| is_chat(&room)))
}

/// What a chat is called to an agent in it. Its server calls it what the other one of the two is
/// called.
pub(super) fn called(room: &Value, joined: &Joined) -> Option<String> {
    let other = room["name"].as_str()?;
    Some(match joined.display_name.trim() {
        "" => other.to_owned(),
        owner => format!("{owner} and {other}"),
    })
}

/// What a refusal is known by that says so.
pub(super) const NOT_LET_IN: &str = "agent_seat_required";

pub(super) fn not_let_in() -> OrgRefusal {
    let why = "This agent is not in that chat, or this computer may not enter it. Into a chat \
               between two people an agent comes once one of the two lets it in, in a Pod app.";
    OrgRefusal::new(403, NOT_LET_IN, why)
}

/// Whether an agent may put something into a room of its owner's: into a chat between two people
/// it does once it sits there. Who was halted in a room puts nothing more there, by whatever way.
pub(in crate::org) async fn may_put_into(
    app: &App,
    org: &Membership,
    room_id: &str,
    agent: &AgentRecord,
) -> Result<(), OrgRefusal> {
    match seat_in(app, &org.org_id(), room_id, &agent.agent_id).await? {
        Some(seat) if seat.memory.stopped.is_some() => {
            let why = format!(
                "{} was halted in this room. It goes on after: pod-admin org room resume.",
                agent.persona
            );
            return Err(OrgRefusal::new(409, "room_stopped", why));
        }
        Some(_) => return Ok(()),
        None => {}
    }
    let (server, id) = (org.server(), room_id.to_owned());
    match beside(move || is_between_two(&server, &id)).await? {
        true => Err(not_let_in()),
        // One that is not listed is refused by its server.
        false => Ok(()),
    }
}

/// Gives a place back that an agent has left by itself. Answers whether its server knows it now.
/// `None`: nobody had let it in.
pub(super) async fn give_back(app: &App, seat: &Seat) -> Option<bool> {
    let let_in = seat.let_in.as_ref()?;
    let server = app.org.reach(&seat.org_id)?.server();
    let path = format!("/v1/rooms/{}/agents/{}", seat.room_id, let_in.seat_id);
    let given = beside(move || server.delete(&path)).await;
    if let Err(why) = &given {
        eprintln!("clarp-host: an agent left a chat, and its organization was not told: {why}");
    }
    Some(given.is_ok())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_place_says_from_where_on_the_chat_is_read() {
        let place = |more: Value| {
            let mut place = json!({
                "seat_id": "seat_1", "history": "new", "from_seq": 7, "created_at": 100,
            });
            place
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            LetIn::read(&place).map(|read| (read.after_seq, read.since_ms))
        };
        assert_eq!(place(json!({})), Some((7, 100)));
        assert_eq!(
            place(json!({ "history": "all", "from_seq": 0 })),
            Some((0, 0))
        );
        // One that was asked for before it was given says so where its server does.
        assert_eq!(place(json!({ "from_ms": 160 })), Some((7, 160)));
        // What does not say what was chosen opens nothing from before.
        assert_eq!(place(json!({ "history": null })), Some((7, 100)));
        // What does not say it lets nobody in.
        for wrong in [
            json!({ "from_seq": null }),
            json!({ "created_at": null }),
            json!({ "seat_id": "../messages" }),
            json!({ "seat_id": null }),
        ] {
            assert_eq!(place(wrong.clone()), None, "{wrong}");
        }
    }

    /// Who asks anew and says nothing of it asks for the whole chat. What was kept without a word of
    /// it was asked for, or given, when that meant what comes.
    #[test]
    fn what_is_kept_without_a_word_of_it_opens_nothing_from_before() {
        let place = json!({ "seat_id": "seat_1", "after_seq": 7, "since_ms": 100 });
        let place: LetIn = serde_json::from_value(place).unwrap();
        assert_eq!(place.history, History::New);
        for (said, chosen) in [("new", History::New), ("all", History::All)] {
            let kept = json!({
                "seat_id": "seat_1", "after_seq": 7, "since_ms": 100, "history": said,
            });
            let kept: LetIn = serde_json::from_value(kept).unwrap();
            assert_eq!(kept.history, chosen);
            assert_eq!(json!(kept)["history"], said);
        }
    }
}
