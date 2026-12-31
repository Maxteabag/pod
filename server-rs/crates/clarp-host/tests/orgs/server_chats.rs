//! What the stand-in for an organization's server does with a chat between two people, the agents
//! they let into it, and the transcripts of calls.

use super::artifacts::{By, To};
use super::*;

/// An agent that one of the two let in. It is known by its name and its owner.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Seat {
    id: String,
    owner: String,
    agent: String,
}

/// A call that is over, and what was written down of it.
pub(super) struct Call {
    room: String,
    artifact: String,
    transcript: String,
    speakers: Vec<String>,
}

impl State {
    pub(super) fn sits(&self, room_id: &str, owner: &str, agent: Option<&str>) -> bool {
        let seats = self.seats.get(room_id).into_iter().flatten();
        let mut theirs = seats.filter(|seat| seat.owner == owner);
        theirs.any(|seat| agent.is_none_or(|agent| agent == seat.agent))
    }

    /// Whether somebody may enter a room by what they ask with: a Host comes into a chat between
    /// two people with an agent that sits there.
    pub(super) fn enters_as(&self, by: By<'_>, room_id: &str) -> Result<&Room, Refused> {
        let room = self.enters(by.person, room_id)?;
        if room.kind == "dm" && by.host && !self.sits(room_id, by.person, None) {
            return Err(refused(403, "room_forbidden"));
        }
        Ok(room)
    }

    /// Between two people a person writes as themselves, and a Host as an agent that sits there.
    pub(super) fn voice(&self, by: By<'_>, room_id: &str, agent: Option<&str>) -> Result<(), Refused> {
        if self.rooms[room_id].kind != "dm" {
            return Ok(());
        }
        match (by.host, agent) {
            (false, None) => Ok(()),
            (false, Some(_)) => Err(refused(400, "agent_not_allowed")),
            (true, Some(agent)) if self.sits(room_id, by.person, Some(agent)) => Ok(()),
            (true, _) => Err(refused(403, "agent_seat_required")),
        }
    }

    /// Everybody who enters a room.
    pub(super) fn in_room(&self, room_id: &str) -> To {
        let people = self.people.keys().filter(|who| self.enters(who, room_id).is_ok());
        To::These(people.cloned().collect())
    }

    /// The agents in a chat, as everybody in it is told of them.
    pub(super) fn agents(&self, room_id: &str) -> Vec<Value> {
        let seats = self.seats.get(room_id).into_iter().flatten();
        let row = |seat: &Seat| {
            json!({
                "seat_id": seat.id, "room_id": room_id, "owner_user_id": seat.owner,
                "owner_display_name": self.people[&seat.owner].name, "host_id": "host_1",
                "host_managed": false, "agent_name": seat.agent, "history": "new", "from_seq": 0,
                "state": "active", "created_at": 1, "removed_at": null, "removed_by": null,
            })
        };
        seats.map(row).collect()
    }

    pub(super) fn transcript(&self, by: By<'_>, call_id: &str) -> Result<Value, Refused> {
        let call = self.calls.get(call_id).ok_or_else(|| refused(404, "call_not_found"))?;
        self.enters_as(by, &call.room)?;
        if !self.artifacts.contains_key(&call.artifact) {
            return Err(refused(410, "transcript_deleted"));
        }
        let speaker = |id: &String| {
            json!({ "user_id": id, "display_name": self.people[id].name })
        };
        let speakers: Vec<Value> = call.speakers.iter().map(speaker).collect();
        Ok(json!({
            "schema": "pod.call-transcript/1", "call_id": call_id, "room_id": call.room,
            "artifact_id": call.artifact, "state": call.transcript, "started_at": now_ms(),
            "duration_ms": 60_000, "speakers": speakers, "segments": [], "gaps": [],
            "engine": "test",
        }))
    }
}

impl OrgServer {
    /// Opens the chat between these two people.
    pub fn chat(&self, room_id: &str, two: [&str; 2]) {
        self.room(room_id, &two, &[]);
        let mut state = self.state();
        state.rooms.get_mut(room_id).unwrap().kind = "dm".to_owned();
    }

    /// One of the two lets an agent of theirs into their chat.
    pub fn lets_in(&self, room_id: &str, person: &str, agent: &str) {
        let seat = Seat {
            id: random("seat_"),
            owner: person.to_owned(),
            agent: agent.to_owned(),
        };
        self.state().seats.entry(room_id.to_owned()).or_default().push(seat);
        self.agents_changed(room_id);
    }

    /// Either of the two sends it away again.
    pub fn sends_away(&self, room_id: &str, person: &str, agent: &str) {
        let mut state = self.state();
        let seats = state.seats.get_mut(room_id).unwrap();
        seats.retain(|seat| seat.owner != person || seat.agent != agent);
        drop(state);
        self.agents_changed(room_id);
    }

    fn agents_changed(&self, room_id: &str) {
        let mut state = self.state();
        let data = json!({ "org_id": state.org_id, "room_id": room_id, "change": "agents" });
        let people = state.in_room(room_id);
        state.tells("dm_updated", data, people);
        drop(state);
        self.told();
    }

    /// A call of these people in a room is over, and what was said in it is written down: all of it
    /// (`ready`) or not (`partial`). Answers the call's id and that of the artifact.
    pub fn transcribed(
        &self,
        room_id: &str,
        speakers: &[&str],
        text: &str,
        transcript: &str,
    ) -> (String, String) {
        let mut state = self.state();
        let artifact = state.transcript_of(room_id, speakers[0], text);
        let call = Call {
            room: room_id.to_owned(),
            artifact: artifact.clone(),
            transcript: transcript.to_owned(),
            speakers: speakers.iter().map(ToString::to_string).collect(),
        };
        let call_id = random("call_");
        state.calls.insert(call_id.clone(), call);
        let data = json!({
            "org_id": state.org_id, "room_id": room_id, "call_id": call_id, "state": "ended",
            "media": "audio", "caller_user_id": speakers[0], "expires_at": now_ms(),
            "transcript_state": transcript, "revision": 9,
        });
        let people = state.in_room(room_id);
        state.tells("call_updated", data, people);
        drop(state);
        self.told();
        (call_id, artifact)
    }
}
