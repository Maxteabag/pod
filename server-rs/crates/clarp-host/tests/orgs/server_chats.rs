//! What the stand-in for an organization's server does with a chat between two people, the agents
//! they let into it, and the transcripts of calls.

use super::artifacts::{By, To};
use super::routes::recordings::Recording;
use super::*;

/// An agent that one of the two let in, as it runs on this Host of theirs.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Seat {
    id: String,
    owner: String,
    pub(super) host: String,
    pub(super) agent: String,
    pub(super) history: &'static str,
    /// The last message it does not see.
    from_seq: u64,
    /// From when on it reads what is put into the chat.
    from_ms: i64,
    created_at: i64,
    /// Since when it is on its way to another Host, until that one says that it is there.
    moving_since: Option<i64>,
}

impl Seat {
    /// The same, for an agent that reads the chat from when on its owner says.
    pub(super) fn reading(self, history: &'static str) -> Self {
        Self { history, ..self }
    }
}

/// From where on somebody reads a room.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Since {
    /// The last message they do not see.
    pub(super) seq: u64,
    pub(super) ms: i64,
}

/// A call that is over.
pub(super) struct Call {
    pub(super) room: String,
    /// Who called, and who was called.
    pub(super) people: Vec<String>,
    /// When it was, by the server's clock.
    at: i64,
    /// What was written down of it: the artifact, and whether that is all that was said.
    pub(super) transcript: Option<(String, String)>,
    pub(super) recording: Option<Recording>,
    /// Who wrote it down, and the agent that did it for them.
    pub(super) posted_by: Option<(String, Option<String>)>,
    /// Whether they did not say who said what.
    pub(super) in_one: bool,
}

impl State {
    fn is_chat(&self, room_id: &str) -> bool {
        self.rooms
            .get(room_id)
            .is_some_and(|room| room.kind == "dm")
    }

    /// What the Host is known by that somebody asks with, or that they signed in last.
    pub(super) fn host_by<'a>(&'a self, by: By<'a>) -> Option<&'a str> {
        let last = || self.host_ids.get(by.person).map(String::as_str);
        by.host_id.or_else(last)
    }

    /// The agents of this Host that sit in a chat.
    fn seats_of<'a>(&'a self, by: By<'a>, room_id: &str) -> impl Iterator<Item = &'a Seat> {
        let host = self.host_by(by);
        let seats = self.seats.get(room_id).into_iter().flatten();
        seats.filter(move |seat| Some(seat.host.as_str()) == host)
    }

    fn sits(&self, by: By<'_>, room_id: &str, agent: &str) -> bool {
        self.seats_of(by, room_id).any(|seat| seat.agent == agent)
    }

    /// Whether somebody may enter a room by what they ask with, and what they see of it. A Host
    /// comes into a chat between two people with an agent that sits there. Its agents cannot be
    /// told apart, so it sees what the one of them sees that was let in first.
    pub(super) fn since(&self, by: By<'_>, room_id: &str) -> Result<Since, Refused> {
        self.enters(by.person, room_id)?;
        if !by.host || self.before_chats || !self.is_chat(room_id) {
            return Ok(Since::default());
        }
        let seats = self.seats_of(by, room_id);
        let since = seats.map(|seat| Since {
            seq: seat.from_seq,
            ms: seat.from_ms,
        });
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
    pub(super) fn voice(
        &self,
        by: By<'_>,
        room_id: &str,
        agent: Option<&str>,
    ) -> Result<(), Refused> {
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
        let people = self
            .people
            .keys()
            .filter(|who| self.enters(who, room_id).is_ok());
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

    /// The chats that whoever asks may enter, each with who the other one is.
    pub(super) fn chats(&self, by: By<'_>) -> Result<Vec<Value>, Refused> {
        if self.before_chats {
            return Err(refused(404, "not_found"));
        }
        let mine = self
            .rooms
            .keys()
            .filter(|id| self.is_chat(id) && self.since(by, id).is_ok());
        let row = |room_id: &String| {
            let mut members = self.rooms[room_id].members.iter();
            let other = &self.people[members.find(|member| *member != by.person).unwrap()];
            let since = self.since(by, room_id).unwrap_or_default();
            let last = self.messages(room_id, since.seq).pop();
            let last = last.map(|message| {
                json!({
                    "seq": message["seq"], "from_user_id": message["from_user_id"],
                    "from_agent": message["from_agent"], "written_by_agent": null,
                    "preview": message["body"], "ts_ms": message["ts_ms"],
                })
            });
            json!({
                "room_id": room_id, "kind": "dm", "org_id": self.org_id, "peer": self.peer(other),
                "last_activity_ms": last.as_ref().map_or(json!(1), |last| last["ts_ms"].clone()),
                "last_message": last, "last_read_seq": null, "unread": null, "writable": true,
                "stopped": self.rooms[room_id].stopped, "max_hops": self.rooms[room_id].max_hops,
                "settings": null, "agents": self.agents(by, room_id).unwrap_or_default(),
                "agents_of": [], "active_call": null, "notices": [],
                "last_call": self.calls_in(by, room_id).unwrap_or_default().first(),
            })
        };
        Ok(mine.map(row).collect())
    }

    /// Somebody, as the other one of a chat is told of them.
    pub(super) fn peer(&self, person: &Person) -> Value {
        json!({
            "user_id": person.id, "kind": "human", "display_name": person.name,
            "avatar_url": null, "status": "active",
        })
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
        Ok(seats
            .map(|seat| self.seat_row(room_id, seat, "active"))
            .collect())
    }

    pub(super) fn seat_row(&self, room_id: &str, seat: &Seat, state: &str) -> Value {
        json!({
            "seat_id": seat.id, "room_id": room_id, "owner_user_id": seat.owner,
            "owner_display_name": self.people[&seat.owner].name, "host_id": seat.host,
            "host_managed": self.runs.contains(&seat.host), "agent_name": seat.agent, "history": seat.history,
            "from_seq": seat.from_seq, "from_ms": seat.from_ms, "state": state,
            "created_at": seat.created_at,
            // Nobody waits long for an answer here.
            "joined_at": (state == "active").then_some(seat.created_at),
            "removed_at": null, "removed_by": null, "moving_since": seat.moving_since,
        })
    }

    /// A seat that is made now.
    pub(super) fn a_seat(
        &self,
        room_id: &str,
        owner: &str,
        agent: &str,
        host: &str,
        history: &'static str,
    ) -> Seat {
        let seat = Seat {
            id: random("seat_"),
            owner: owner.to_owned(),
            host: host.to_owned(),
            agent: agent.to_owned(),
            history,
            from_seq: 0,
            from_ms: 0,
            created_at: now_ms(),
            moving_since: None,
        };
        self.begun(room_id, seat)
    }

    /// The same seat with where its agent reads the chat from, as of now.
    pub(super) fn begun(&self, room_id: &str, seat: Seat) -> Seat {
        let last = self.messages(room_id, 0);
        let last = last.last().and_then(|message| message["seq"].as_u64());
        let new = seat.history == "new";
        Seat {
            from_seq: last.filter(|_| new).unwrap_or(0),
            from_ms: if new { now_ms() } else { 0 },
            ..seat
        }
    }

    /// Sends an agent away, or one that asked to come in, as either of the two may, and the Host
    /// that it is of. An older server lets a Host do neither before one of its agents sits there.
    pub(super) fn sent_away(
        &mut self,
        by: By<'_>,
        room_id: &str,
        seat_id: &str,
    ) -> Result<(), Refused> {
        let host = self.host_by(by).map(str::to_owned);
        let is_it =
            |seat: &Seat| seat.id == seat_id && (!by.host || Some(&seat.host) == host.as_ref());
        let is_here = [&self.seats, &self.asked]
            .into_iter()
            .filter_map(|all| all.get(room_id))
            .flatten()
            .any(is_it);
        if !by.host || self.before_answers || !is_here {
            self.since(by, room_id)?;
        }
        let places = [&mut self.seats, &mut self.asked];
        let places = places.into_iter().filter_map(|all| all.get_mut(room_id));
        let gone = places.flat_map(|all| all.extract_if(.., |it| is_it(it)).collect::<Vec<_>>());
        let gone: Vec<Seat> = gone.collect();
        if gone.is_empty() {
            return Err(refused(404, "seat_not_found"));
        }
        self.chat_changed(room_id, "agents");
        if !self.before_answers {
            self.are_gone(room_id, gone, "removed");
        }
        Ok(())
    }

    /// The requests of these agents wait for no answer any more.
    pub(super) fn ends(
        &mut self,
        room_id: &str,
        which: impl Fn(&str) -> bool,
        state: &'static str,
    ) {
        let asked = self.asked.entry(room_id.to_owned()).or_default();
        let gone: Vec<Seat> = asked.extract_if(.., |seat| which(&seat.agent)).collect();
        self.are_gone(room_id, gone, state);
    }

    /// These places are nobody's any more. Whose they were is told that, and so is their Host, which
    /// may have nothing else in that chat.
    fn are_gone(&mut self, room_id: &str, gone: Vec<Seat>, state: &'static str) {
        for seat in gone {
            let data = json!({ "org_id": self.org_id, "room_id": room_id, "change": "agents" });
            self.tells("dm_updated", data, To::Owner(seat.owner.clone()));
            self.ended.push((room_id.to_owned(), seat, state));
        }
    }

    /// How a place stands that the Host of whoever asks asked for. It needs no agent in that chat
    /// for that, and is told nothing else of it. Nobody else is told that there is one.
    pub(super) fn place(&self, by: By<'_>, room_id: &str, seat_id: &str) -> Result<Value, Refused> {
        if self.before_chats || self.before_answers {
            return Err(refused(405, "method_not_allowed"));
        }
        let here = |all: &'_ BTreeMap<String, Vec<Seat>>, state| {
            let seats = all.get(room_id).into_iter().flatten();
            seats.map(|seat| (seat.clone(), state)).collect::<Vec<_>>()
        };
        let ended = self.ended.iter().filter(|(room, ..)| room == room_id);
        let ended = ended.map(|(_, seat, state)| (seat.clone(), *state));
        let places = here(&self.seats, "active").into_iter();
        let mut places = places.chain(here(&self.asked, "requested")).chain(ended);
        let host = self.host_by(by).filter(|_| by.host);
        let is_it = |seat: &Seat| seat.id == seat_id && Some(seat.host.as_str()) == host;
        let place = places.find(|(seat, _)| is_it(seat));
        let (seat, state) = place.ok_or_else(|| refused(404, "seat_not_found"))?;
        Ok(json!({
            "seat_id": seat.id, "room_id": room_id, "agent_name": seat.agent, "state": state,
        }))
    }

    /// The Host of an agent that sits there says that it is at work, or has ended.
    pub(super) fn signs_work(
        &mut self,
        by: By<'_>,
        room_id: &str,
        (seat_id, sign): (&str, Value),
    ) -> Result<(), Refused> {
        self.since(by, room_id)?;
        if !by.host || self.before_signs {
            return Err(refused(403, "host_required"));
        }
        if self.seats_of(by, room_id).all(|seat| seat.id != seat_id) {
            return Err(refused(404, "seat_not_found"));
        }
        self.signs.push((seat_id.to_owned(), sign));
        Ok(())
    }

    /// Hands a place in a chat over to another Host of the same person's: as the Host that has it
    /// does, or its owner. It is the other one's from then on, and on its way until that one says
    /// the same. To say it again changes nothing.
    ///
    /// A Host hands nothing over to one that the organization runs: the place ends, and its owner is
    /// asked for another one there.
    pub(super) fn moves(
        &mut self,
        by: By<'_>,
        room_id: &str,
        (seat_id, to): (&str, &str),
    ) -> Result<Value, Refused> {
        if self.before_chats || self.before_moves {
            return Err(refused(405, "method_not_allowed"));
        }
        let own = self.host_by(by).filter(|_| by.host).map(str::to_owned);
        let in_hand = |seat: &Seat| match &own {
            Some(own) => seat.host == *own,
            None => seat.owner == by.person,
        };
        let all = [(&self.seats, "active"), (&self.asked, "requested")];
        let all = all.into_iter().flat_map(|(all, state)| {
            let here = all.get(room_id).into_iter().flatten();
            here.map(move |seat| (seat.clone(), state))
        });
        let all: Vec<(Seat, &str)> = all.collect();
        let is_it = |seat: &Seat| seat.id == seat_id && in_hand(seat);
        if let Some(instead) = self.instead.get(seat_id) {
            // Its new Host may know it by nothing else than what it was before.
            let ended = self.ended.iter().filter(|(room, ..)| room == room_id);
            let ended = ended.map(|(_, seat, state)| (seat, *state));
            let mut known = all.iter().map(|(seat, state)| (seat, *state)).chain(ended);
            let is_there =
                |seat: &Seat| seat.id == *instead && seat.host == to && own.as_deref() == Some(to);
            let there = known.find(|(seat, _)| is_there(seat));
            let (seat, state) = there.ok_or_else(|| refused(404, "seat_not_found"))?;
            return Ok(self.seat_row(room_id, seat, state));
        }
        let found = all.iter().find(|(seat, _)| is_it(seat));
        let (mut seat, state) = found
            .cloned()
            .ok_or_else(|| refused(404, "seat_not_found"))?;
        let mut hosts = self.hosts.values();
        if !hosts.any(|host| host.person == seat.owner && host.host_id.as_deref() == Some(to)) {
            return Err(refused(404, "host_not_found"));
        }
        let is_there =
            |other: &Seat| other.id != seat.id && other.host == to && other.agent == seat.agent;
        if all.iter().any(|(other, _)| is_there(other)) {
            return Err(refused(409, "seat_exists"));
        }
        if state == "active" && own.is_some() && seat.host != to && self.runs.contains(to) {
            let new = self.a_seat(room_id, &seat.owner, &seat.agent, to, seat.history);
            self.instead.insert(seat.id.clone(), new.id.clone());
            if let Some(seats) = self.seats.get_mut(room_id) {
                seats.retain(|it| it.id != seat.id);
            }
            self.chat_changed(room_id, "agents");
            self.are_gone(room_id, vec![seat], "removed");
            let asked = self.asked.entry(room_id.to_owned()).or_default();
            asked.push(new.clone());
            return Ok(self.seat_row(room_id, &new, "requested"));
        }
        let before = seat.clone();
        seat.moving_since = match own.as_deref() == Some(to) {
            true => None,
            false if seat.host == to => seat.moving_since,
            false => Some(now_ms()),
        };
        to.clone_into(&mut seat.host);
        let places = [&mut self.seats, &mut self.asked].into_iter();
        for place in places.filter_map(|all| all.get_mut(room_id)).flatten() {
            if place.id == seat.id {
                *place = seat.clone();
            }
        }
        if seat != before {
            self.chat_changed(room_id, "agents");
            let data = json!({ "org_id": self.org_id, "room_id": room_id, "change": "agents" });
            self.tells("dm_updated", data, To::Owner(seat.owner.clone()));
        }
        Ok(self.seat_row(room_id, &seat, state))
    }

    pub(super) fn chat_changed(&mut self, room_id: &str, change: &str) {
        let data = json!({ "org_id": self.org_id, "room_id": room_id, "change": change });
        let people = self.in_room(room_id);
        self.tells("dm_updated", data, people);
    }

    /// A call, where whoever asks may enter its chat, and it was not before what they see of that.
    pub(super) fn known_call(&self, by: By<'_>, call_id: &str) -> Result<&Call, Refused> {
        let unknown = || refused(404, "call_not_found");
        let call = self.calls.get(call_id).ok_or_else(unknown)?;
        let since = self.since(by, &call.room)?;
        if call.at < since.ms {
            Err(unknown())
        } else {
            Ok(call)
        }
    }

    /// The calls of a chat, the latest first.
    pub(super) fn calls_in(&self, by: By<'_>, room_id: &str) -> Result<Vec<Value>, Refused> {
        let since = self.since(by, room_id)?;
        let these = self
            .calls
            .iter()
            .filter(|(_, call)| call.room == room_id && call.at >= since.ms);
        let mut these: Vec<(&String, &Call)> = these.collect();
        these.sort_by_key(|(_, call)| std::cmp::Reverse(call.at));
        Ok(these
            .into_iter()
            .map(|(id, call)| self.call_row(id, call))
            .collect())
    }

    pub(super) fn call(&self, by: By<'_>, call_id: &str) -> Result<Value, Refused> {
        Ok(self.call_row(call_id, self.known_call(by, call_id)?))
    }

    fn call_row(&self, id: &str, call: &Call) -> Value {
        let was_answered = call.transcript.is_some() || call.recording.is_some();
        let when = |at: i64| was_answered.then_some(at);
        let one = |id: &String| {
            json!({
                "user_id": id, "display_name": self.people[id].name, "connected": false,
                "joined_at": when(call.at), "left_at": when(call.at + 60_000),
                "consent": if was_answered { "yes" } else { "unasked" },
                "consent_source": was_answered.then_some("call"), "sign_shown": was_answered,
            })
        };
        let there = call.transcript.as_ref();
        let kept = there.is_some_and(|(artifact, _)| self.artifacts.contains_key(artifact));
        let mut row = json!({
            "call_id": id, "org_id": self.org_id, "room_id": call.room, "media": "audio",
            "state": if was_answered { "ended" } else { "missed" },
            "end_reason": if was_answered { "hangup" } else { "no_answer" }, "ring": false,
            "caller_user_id": call.people[0], "callee_user_id": call.people[1],
            "started_by_agent": null, "created_at": call.at, "expires_at": call.at + 45_000, "answered_at": when(call.at),
            "active_at": when(call.at), "ended_at": call.at + 60_000,
            "people": call.people.iter().map(one).collect::<Vec<_>>(),
            "transcription": { "available": true, "reason": null, "locality": "local" },
            "transcript_state": match there {
                None if call.recording.is_some() => "none",
                None => "off",
                Some(_) if !kept => "deleted",
                Some((_, state)) => state,
            },
            "transcript_detail": null,
            "transcript_artifact_id": there.filter(|_| kept).map(|(artifact, _)| artifact),
            "revision": 9,
        });
        let more = self.says_of_it(call.recording.as_ref(), call.posted_by.as_ref());
        row.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        row
    }

    /// A call that is over, of these two in this room.
    pub(super) fn a_call(
        &mut self,
        room_id: &str,
        two: &[&str],
        recording: Option<Recording>,
    ) -> String {
        let call = Call {
            room: room_id.to_owned(),
            people: two.iter().map(ToString::to_string).collect(),
            at: now_ms(),
            transcript: None,
            recording,
            posted_by: None,
            in_one: false,
        };
        let id = random("call_");
        self.calls.insert(id.clone(), call);
        id
    }

    /// Both of them, and their Hosts, hear how this call stands.
    pub(super) fn call_changed(&mut self, id: &str) {
        let call = &self.calls[id];
        let (room, row) = (call.room.clone(), self.call_row(id, call));
        let data = json!({
            "org_id": self.org_id, "room_id": room, "call_id": id, "state": "ended",
            "media": "audio", "caller_user_id": call.people[0], "expires_at": now_ms(),
            "transcript_state": row["transcript_state"], "revision": 9,
        });
        let people = self.in_room(&room);
        self.tells("call_updated", data, people);
    }

    pub(super) fn transcript(&self, by: By<'_>, call_id: &str) -> Result<Value, Refused> {
        let call = self.known_call(by, call_id)?;
        let Some((artifact, state)) = &call.transcript else {
            return Err(refused(404, "transcript_not_found"));
        };
        let kept = self.artifacts.get(artifact);
        let kept = kept.ok_or_else(|| refused(410, "transcript_deleted"))?;
        let speaker = |id: &String| json!({ "user_id": id, "display_name": self.people[id].name });
        let speakers: Vec<Value> = call.people.iter().map(speaker).collect();
        // Everybody says a line of it, in turns.
        let text = kept.now()["content"].as_str().unwrap();
        let in_one = call.in_one.then_some(text);
        let pieces = if call.in_one { "" } else { text };
        let segments = pieces.lines().zip(call.people.iter().cycle()).zip(0_u64..);
        let segments = segments.map(|((line, speaker), at)| {
            json!({
                "speaker": speaker, "start_ms": at * 3_000, "end_ms": at * 3_000 + 2_000,
                "language": "en", "text": line,
            })
        });
        let mut said = json!({
            "schema": "pod.call-transcript/1", "call_id": call_id, "room_id": call.room,
            "artifact_id": artifact, "state": state, "started_at": call.at,
            "duration_ms": 60_000, "speakers": speakers, "segments": segments.collect::<Vec<_>>(),
            "gaps": [],
        });
        let by = match self.before_recordings {
            true => json!({ "engine": { "model": "example", "locality": "local" } }),
            false => json!({
                "text": in_one, "posted_at": call.at, "updated_at": call.at,
                "posted_by": call.posted_by.as_ref().map(|(person, agent)| json!({
                    "user_id": person, "display_name": self.people[person].name, "agent_name": agent,
                })),
            }),
        };
        if let (Some(said), Value::Object(by)) = (said.as_object_mut(), by) {
            said.extend(by);
        }
        Ok(said)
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
        let seat = state.a_seat(room_id, person, agent, host, history);
        let id = seat.id.clone();
        state
            .seats
            .entry(room_id.to_owned())
            .or_default()
            .push(seat);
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
        let by = By::of(person, false);
        state
            .sent_away(by, room_id, &seat)
            .unwrap_or_else(|why| panic!("{}", why.1));
        drop(state);
        self.told();
    }

    /// Its owner hands a place over to another Host of theirs, in an app.
    pub fn hands_over(&self, room_id: &str, person: &str, seat_id: &str, host: &str) -> Value {
        let by = By::of(person, false);
        let moved = self.state().moves(by, room_id, (seat_id, host));
        self.told();
        moved.unwrap_or_else(|why| panic!("{}", why.1))
    }

    /// The places in a chat, and those that were asked for, as the two of it are told of them.
    pub fn places(&self, room_id: &str) -> Vec<Value> {
        let state = self.state();
        let all = [(&state.seats, "active"), (&state.asked, "requested")];
        let all = all.into_iter().flat_map(|(all, how)| {
            let here = all.get(room_id).into_iter().flatten();
            here.map(move |seat| (seat, how))
        });
        all.map(|(seat, how)| state.seat_row(room_id, seat, how))
            .collect()
    }

    /// This Host is one that the organization runs itself: its administrators can read there what an
    /// agent on it reads.
    pub fn runs(&self, host_id: &str) {
        self.state().runs.insert(host_id.to_owned());
    }

    /// Has it be a server that hands no place over to another Host.
    pub fn before_moves(&self) {
        self.state().before_moves = true;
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
        let call_id = state.a_call(room_id, speakers, None);
        let there = Some((artifact.clone(), transcript.to_owned()));
        state.calls.get_mut(&call_id).unwrap().transcript = there;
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

    /// One of the two has what was said in a call be deleted. That is done by the call: its artifact
    /// is nobody's to delete.
    pub fn forgets(&self, person: &str, call_id: &str) {
        let mut state = self.state();
        let call = &state.calls[call_id];
        let (room, (artifact, _)) = (call.room.clone(), call.transcript.clone().unwrap());
        state.artifacts.remove(&artifact).unwrap();
        let data = json!({
            "org_id": state.org_id, "room_id": room, "artifact_id": artifact, "deleted_by": person,
            "ts_ms": now_ms(),
        });
        let people = state.in_room(&room);
        state.tells("artifact_deleted", data, people);
        drop(state);
        self.told();
    }

    /// The first of these called the other one, who did not answer. Answers the call's id.
    pub fn missed(&self, room_id: &str, people: [&str; 2]) -> String {
        self.state().a_call(room_id, &people, None)
    }
}
