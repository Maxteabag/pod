//! What the stand-in for an organization's server does with a chat between two people, the agents
//! they let into it, and the transcripts of calls.

use super::artifacts::{By, To};
use super::*;

/// An agent that one of the two let in, as it runs on this Host of theirs.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Seat {
    id: String,
    owner: String,
    host: String,
    agent: String,
    history: &'static str,
    /// The last message it does not see.
    from_seq: u64,
    /// From when on it reads what is put into the chat.
    from_ms: i64,
    created_at: i64,
}

/// From where on somebody reads a room.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Since {
    /// The last message they do not see.
    pub(super) seq: u64,
    pub(super) ms: i64,
}

/// A call that is over, and what was written down of it.
pub(super) struct Call {
    room: String,
    artifact: String,
    transcript: String,
    speakers: Vec<String>,
}

impl State {
    fn is_chat(&self, room_id: &str) -> bool {
        self.rooms.get(room_id).is_some_and(|room| room.kind == "dm")
    }

    /// The agents of this person's Host that sit in a chat.
    fn seats_of(&self, person: &str, room_id: &str) -> impl Iterator<Item = &Seat> {
        let host = self.host_ids.get(person);
        let seats = self.seats.get(room_id).into_iter().flatten();
        seats.filter(move |seat| Some(&seat.host) == host)
    }

    fn sits(&self, by: By<'_>, room_id: &str, agent: &str) -> bool {
        self.seats_of(by.person, room_id).any(|seat| seat.agent == agent)
    }

    /// Whether somebody may enter a room by what they ask with, and what they see of it. A Host
    /// comes into a chat between two people with an agent that sits there. Its agents cannot be
    /// told apart, so it sees what the one of them sees that was let in first.
    pub(super) fn since(&self, by: By<'_>, room_id: &str) -> Result<Since, Refused> {
        self.enters(by.person, room_id)?;
        if !by.host || self.before_chats || !self.is_chat(room_id) {
            return Ok(Since::default());
        }
        let seats = self.seats_of(by.person, room_id);
        let since = seats.map(|seat| Since { seq: seat.from_seq, ms: seat.from_ms });
        let widest = since.reduce(|one, other| Since {
            seq: one.seq.min(other.seq),
            ms: one.ms.min(other.ms),
        });
        widest.ok_or_else(|| refused(403, "room_forbidden"))
    }

    pub(super) fn enters_as(&self, by: By<'_>, room_id: &str) -> Result<&Room, Refused> {
        self.since(by, room_id)?;
        Ok(&self.rooms[room_id])
    }

    /// Between two people a person writes as themselves, and a Host as an agent that sits there.
    pub(super) fn voice(&self, by: By<'_>, room_id: &str, agent: Option<&str>) -> Result<(), Refused> {
        if self.before_chats || !self.is_chat(room_id) {
            return Ok(());
        }
        match (by.host, agent) {
            (false, None) => Ok(()),
            (false, Some(_)) => Err(refused(400, "agent_not_allowed")),
            (true, Some(agent)) if self.sits(by, room_id, agent) => Ok(()),
            (true, _) => Err(refused(403, "agent_seat_required")),
        }
    }

    /// Everybody who enters a room.
    pub(super) fn in_room(&self, room_id: &str) -> To {
        let people = self.people.keys().filter(|who| self.enters(who, room_id).is_ok());
        To::These(people.cloned().collect())
    }

    /// What a room is called for this person. A chat between two is called what the other one is.
    pub(super) fn called(&self, person: &str, room_id: &str) -> String {
        let room = &self.rooms[room_id];
        let other = room.members.iter().find(|member| *member != person);
        match other.filter(|_| room.kind == "dm" && !self.before_chats) {
            Some(other) => self.people[other].name.clone(),
            None => room.name.clone(),
        }
    }

    /// The agents in a chat, as everybody in it is told of them.
    pub(super) fn agents(&self, by: By<'_>, room_id: &str) -> Result<Vec<Value>, Refused> {
        if self.before_chats {
            return Err(refused(404, "not_found"));
        }
        self.since(by, room_id)?;
        if !self.is_chat(room_id) {
            return Err(refused(400, "dm_required"));
        }
        let seats = self.seats.get(room_id).into_iter().flatten();
        let row = |seat: &Seat| {
            json!({
                "seat_id": seat.id, "room_id": room_id, "owner_user_id": seat.owner,
                "owner_display_name": self.people[&seat.owner].name, "host_id": seat.host,
                "host_managed": false, "agent_name": seat.agent, "history": seat.history,
                "from_seq": seat.from_seq, "state": "active", "created_at": seat.created_at,
                "removed_at": null, "removed_by": null,
            })
        };
        Ok(seats.map(row).collect())
    }

    /// Sends an agent away, as either of the two may, and the Host that it is of.
    pub(super) fn sent_away(&mut self, by: By<'_>, room_id: &str, seat_id: &str) -> Result<(), Refused> {
        self.since(by, room_id)?;
        let own = |seat: &Seat| !by.host || self.host_ids.get(by.person) == Some(&seat.host);
        let mut seats = self.seats.get(room_id).into_iter().flatten();
        let found = seats.any(|seat| seat.id == seat_id && own(seat));
        if !found {
            return Err(refused(404, "seat_not_found"));
        }
        self.seats.get_mut(room_id).unwrap().retain(|seat| seat.id != seat_id);
        self.chat_changed(room_id, "agents");
        Ok(())
    }

    fn chat_changed(&mut self, room_id: &str, change: &str) {
        let data = json!({ "org_id": self.org_id, "room_id": room_id, "change": change });
        let people = self.in_room(room_id);
        self.tells("dm_updated", data, people);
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

    /// What this person's Host is known by here.
    pub fn host_of(&self, person: &str) -> String {
        self.state().host_ids[person].clone()
    }

    /// One of the two lets an agent of theirs into their chat, for what comes from now on.
    pub fn lets_in(&self, room_id: &str, person: &str, agent: &str) -> String {
        self.lets_in_from(room_id, person, agent, &self.host_of(person), "new")
    }

    /// The same for an agent on this Host, which reads the chat from its beginning (`all`) or from
    /// now on (`new`). Answers the seat's id.
    pub fn lets_in_from(
        &self,
        room_id: &str,
        person: &str,
        agent: &str,
        host: &str,
        history: &'static str,
    ) -> String {
        // What was made just now was made before, by whatever clock.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mut state = self.state();
        let last = state.messages(room_id, 0);
        let last = last.last().and_then(|message| message["seq"].as_u64());
        let new = history == "new";
        let seat = Seat {
            id: random("seat_"),
            owner: person.to_owned(),
            host: host.to_owned(),
            agent: agent.to_owned(),
            history,
            from_seq: last.filter(|_| new).unwrap_or(0),
            from_ms: if new { now_ms() } else { 0 },
            created_at: now_ms(),
        };
        let id = seat.id.clone();
        state.seats.entry(room_id.to_owned()).or_default().push(seat);
        state.chat_changed(room_id, "agents");
        drop(state);
        self.told();
        id
    }

    /// Either of the two sends an agent away again.
    pub fn sends_away(&self, room_id: &str, person: &str, agent: &str) {
        let mut state = self.state();
        let mut seats = state.seats[room_id].iter();
        let seat = seats.find(|seat| seat.agent == agent).unwrap().id.clone();
        let by = By { person, host: false };
        state.sent_away(by, room_id, &seat).unwrap_or_else(|why| panic!("{}", why.1));
        drop(state);
        self.told();
    }

    /// Which agents sit in a chat, by their names.
    pub fn sitting(&self, room_id: &str) -> Vec<String> {
        let state = self.state();
        let seats = state.seats.get(room_id).into_iter().flatten();
        seats.map(|seat| seat.agent.clone()).collect()
    }

    /// Has it be a server from before two people had a chat of their own: a Host is in every room
    /// that its owner is in.
    pub fn before_chats(&self) {
        self.state().before_chats = true;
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
