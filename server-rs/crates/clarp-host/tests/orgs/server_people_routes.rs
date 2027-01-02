//! What the stand-in for an organization's server tells of the people there, and what it does for a
//! Host that wants an agent of its owner's in a chat between two people.

use axum::routing::{patch, put};

use super::super::artifacts::To;
use super::super::chats::Seat;
use super::super::{OrgServer, Person, Room, State};
use super::*;

pub(super) fn routes() -> Router<Arc<World>> {
    Router::new()
        .route("/v1/me", patch(change_me))
        .route("/v1/me/avatar", put(picture).delete(no_picture))
        .route("/v1/users", get(users))
        .route("/v1/members", get(members))
        .route("/v1/members/{id}", get(member))
        .route("/v1/dms", get(chats).post(open_chat))
        .route("/v1/rooms/{id}/agents/request", post(ask_in))
        .route("/v1/rooms/{id}/agents/{seat}/working", post(works))
        .route("/v1/rooms/{id}/agents/{seat}/move", post(moves))
        .route("/v1/rooms/{id}/calls", get(calls))
        .route("/v1/calls/{id}", get(call))
        .route("/v1/calls/{id}/transcript", get(transcript))
}

// ---- who is there --------------------------------------------------------------------------------

impl Person {
    /// As the others are told of them.
    fn told(&self) -> Value {
        // What they are there, as the organization calls it.
        let role = match self.role.as_str() {
            "owner" => "org_owner",
            "admin" => "org_admin",
            "guest" => "external_guest",
            role => role,
        };
        json!({
            "user_id": self.id, "kind": "human", "display_name": self.name, "bio": self.bio,
            "role": role, "status": "active", "groups": self.groups,
            "avatar_media_id": self.picture_id(), "avatar_url": self.picture_at(),
            "profile_revision": self.profile,
        })
    }

    pub(in super::super) fn picture_id(&self) -> Option<&str> {
        self.picture.as_ref().map(|(id, _)| id.as_str())
    }

    /// Where the others have it, by an address that is another one for every picture.
    pub(in super::super) fn picture_at(&self) -> Option<String> {
        let id = self.picture_id()?;
        Some(format!("/v1/members/{}/avatar?v={id}", self.id))
    }
}

impl State {
    /// Without the ways to people it is a server from before anybody could look for them.
    fn has_people(&self) -> Result<(), Refused> {
        if self.before_people {
            Err(refused(404, "not_found"))
        } else {
            Ok(())
        }
    }

    /// Tells everybody that somebody goes by another name now, or says something else of
    /// themselves.
    pub(in super::super) fn profile_changed(&mut self, person: &str) {
        let changed = self.people.get_mut(person).unwrap();
        changed.profile += 1;
        let data = json!({
            "org_id": self.org_id, "user_id": person, "profile_revision": changed.profile,
            "change": "profile",
        });
        let everybody = self.people.keys().cloned().collect();
        self.tells("member_updated", data, To::These(everybody));
    }
}

async fn members(
    In(world): In<Arc<World>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    state.has_people()?;
    if state.people[&who].role == "guest" {
        return Err(refused(403, "guest_forbidden"));
    }
    let words = asked
        .get("q")
        .map(|words| words.to_lowercase())
        .unwrap_or_default();
    let mut found: Vec<&Person> = state.people.values().collect();
    found.retain(|person| person.name.to_lowercase().contains(&words));
    found.sort_by_key(|person| (&person.name, &person.id));
    if let Some(after) = asked.get("after") {
        let past = found.iter().position(|person| person.id == *after);
        found.drain(..=past.ok_or_else(|| refused(400, "invalid_paging"))?);
    }
    let limit = asked
        .get("limit")
        .map_or(200, |limit| limit.parse().unwrap());
    let more = found.len() > limit;
    found.truncate(limit);
    let last = found.last().filter(|_| more).map(|person| &person.id);
    let rows: Vec<Value> = found.iter().map(|person| person.told()).collect();
    done(200, json!({ "members": rows, "next_after": last }))
}

/// The older list of everybody. It alone has what nobody there chooses for themselves: the address
/// each was let in by.
async fn users(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    if state.people[&who].role == "guest" {
        return Err(refused(403, "forbidden"));
    }
    let everybody = state.people.values().map(|person| {
        let named = person.id.trim_start_matches("usr-");
        json!({
            "id": person.id, "email": format!("{named}@example.test"),
            "display_name": person.name, "role": person.role, "active": true,
        })
    });
    done(200, json!({ "users": everybody.collect::<Vec<_>>() }))
}

/// Somebody in the organization, as the others are told of them.
async fn member(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    person(&world, &headers)?;
    let state = world.state();
    state.has_people()?;
    let who = state
        .people
        .get(&id)
        .ok_or_else(|| refused(404, "member_not_found"))?;
    done(200, who.told())
}

async fn change_me(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    // A Host stands for nobody. The sign-in of its owner's that it holds does, for this.
    let (who, true) = signed_in(&world, &headers)? else {
        return Err(refused(403, "forbidden"));
    };
    let seen = headers
        .get(header::IF_MATCH)
        .ok_or_else(|| refused(428, "revision_required"))?;
    let seen = seen
        .to_str()
        .unwrap()
        .trim_matches('"')
        .parse::<u64>()
        .unwrap();
    let mut state = world.state();
    state.has_people()?;
    let (name, bio) = (asked["display_name"].as_str(), asked["bio"].as_str());
    if name.is_none() && bio.is_none() {
        return Err(refused(400, "empty_patch"));
    }
    if name.is_some_and(|name| name.trim().is_empty() || name.chars().count() > 80) {
        return Err(refused(400, "invalid_display_name"));
    }
    let most = state.bio_most.unwrap_or(280);
    if bio.is_some_and(|bio| bio.chars().count() as u64 > most) {
        return Err(refused(400, "invalid_bio"));
    }
    let person = state.people.get_mut(&who.person).unwrap();
    if person.profile != seen {
        let Refused(status, mut why) = refused(412, "stale_revision");
        why["profile_revision"] = json!(person.profile);
        return Err(Refused(status, why));
    }
    person.name = name.map_or(person.name.clone(), str::to_owned);
    person.bio = bio.map_or(person.bio.clone(), str::to_owned);
    state.profile_changed(&who.person);
    let answer = state.shown(&state.people[&who.person]);
    drop(state);
    world.told();
    done(200, answer)
}

/// The most bytes a picture has.
const PICTURE_MOST: usize = 5 * 1024 * 1024;

/// It is known by what it is. What a real server draws anew is kept here as it was brought.
async fn picture(In(world): In<Arc<World>>, headers: HeaderMap, bytes: Bytes) -> Answer {
    let (who, true) = signed_in(&world, &headers)? else {
        return Err(refused(403, "forbidden"));
    };
    if bytes.len() > PICTURE_MOST {
        return Err(refused(413, "image_too_large"));
    }
    let begins = [&b"\xff\xd8\xff"[..], b"\x89PNG", b"RIFF"];
    if !begins.iter().any(|begins| bytes.starts_with(begins)) {
        return Err(refused(415, "unsupported_image"));
    }
    seen_as(&world, &who.person, Some(bytes.to_vec()))
}

async fn no_picture(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let (who, true) = signed_in(&world, &headers)? else {
        return Err(refused(403, "forbidden"));
    };
    seen_as(&world, &who.person, None)
}

/// The others see this of somebody from now on. The same once more changes nothing.
fn seen_as(world: &World, person: &str, picture: Option<Vec<u8>>) -> Answer {
    let mut state = world.state();
    state.has_people()?;
    let who = state.people.get_mut(person).unwrap();
    let before = who.picture.as_ref().map(|(_, bytes)| bytes);
    if before != picture.as_ref() {
        who.picture = picture.map(|bytes| (random("med_"), bytes));
        state.profile_changed(person);
    }
    let answer = state.shown(&state.people[person]);
    drop(state);
    world.told();
    done(200, answer)
}

// ---- chats between two people --------------------------------------------------------------------

/// What of a chat somebody has an agent read, where they say it.
fn chosen(asked: &Value) -> Result<Option<&'static str>, Refused> {
    match &asked["history"] {
        Value::Null => Ok(None),
        said if said == "all" => Ok(Some("all")),
        said if said == "new" => Ok(Some("new")),
        _ => Err(refused(400, "invalid_history")),
    }
}

impl State {
    /// The chat of these two, where they have one.
    fn chat_of(&self, one: &str, other: &str) -> Option<String> {
        let theirs = |room: &Room| {
            room.kind == "dm" && [one, other].iter().all(|who| room.members.contains(*who))
        };
        let mut rooms = self.rooms.iter();
        rooms
            .find(|(_, room)| theirs(room))
            .map(|(id, _)| id.clone())
    }

    /// Asks the owner of a Host to let its agent in, and says what it asks to read: all of the
    /// chat, where it does not say. That opens nothing: what its owner answers does. To ask again
    /// changes nothing, unless the agent asks to read something else now.
    fn asks_in(
        &mut self,
        by: By<'_>,
        room_id: &str,
        (agent, history): (&str, Option<&'static str>),
    ) -> Result<(Value, bool), Refused> {
        if self.before_chats {
            return Err(refused(404, "not_found"));
        }
        // Nothing lets a Host in yet that asks. It is enough that its owner is one of the two.
        self.enters(by.person, room_id)?;
        if self.rooms[room_id].kind != "dm" {
            return Err(refused(400, "dm_required"));
        }
        let host = self.host_by(by).unwrap().to_owned();
        let is_its = |seat: &&Seat| seat.agent == agent && seat.host == host;
        let sits = self.seats.get(room_id).into_iter().flatten().find(is_its);
        if let Some(seat) = sits {
            return Ok((self.seat_row(room_id, seat, "active"), false));
        }
        let new = self.a_seat(room_id, by.person, agent, &host, history.unwrap_or("all"));
        let asked = self.asked.entry(room_id.to_owned()).or_default();
        let seat = match asked.iter().position(|seat| is_its(&seat)) {
            Some(at) => {
                let wants = history.unwrap_or(asked[at].history);
                asked[at] = asked[at].clone().reading(wants);
                asked[at].clone()
            }
            None => {
                asked.push(new.clone());
                new
            }
        };
        let row = self.seat_row(room_id, &seat, "requested");
        if self.yes_at_once {
            self.answered(room_id, agent, Some("all"));
        }
        Ok((row, true))
    }

    /// The owner of an agent said this to its request: from when on it reads the chat, or no.
    fn answered(&mut self, room_id: &str, agent: &str, yes: Option<&'static str>) {
        if yes.is_none() && !self.before_answers {
            self.ends(room_id, |asks| asks == agent, "declined");
            return;
        }
        let asked = self.asked.get_mut(room_id).unwrap();
        let at = asked.iter().position(|seat| seat.agent == agent).unwrap();
        let seat = asked.remove(at);
        if let Some(history) = yes {
            let seat = self.begun(room_id, seat.reading(history));
            self.seats.entry(room_id.to_owned()).or_default().push(seat);
        }
        self.chat_changed(room_id, "agents");
    }
}

/// The chats between two people that whoever asks may enter.
async fn chats(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let chats = world.state().chats(who.by())?;
    done(200, json!({ "dms": chats }))
}

/// A Host opens a chat for an agent, which its owner is asked for in an app of theirs.
async fn open_chat(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let mut state = world.state();
    if state.before_chats {
        return Err(refused(404, "not_found"));
    }
    if !who.host {
        return Err(refused(403, "person_required"));
    }
    let other = text(&asked, "user_id").to_owned();
    let agent = asked["agent_name"]
        .as_str()
        .ok_or_else(|| refused(400, "agent_name_required"))?;
    if other == who.person {
        return Err(refused(400, "invalid_peer"));
    }
    let peer = state
        .people
        .get(&other)
        .cloned()
        .ok_or_else(|| refused(404, "member_not_found"))?;
    if peer.role == "guest" {
        return Err(refused(403, "guest_forbidden"));
    }
    let room_id = state.chat_of(&who.person, &other).unwrap_or_else(|| {
        let room_id = random("room_");
        let room = Room {
            kind: "dm".to_owned(),
            max_hops: 2,
            members: [who.person.clone(), other.clone()].into(),
            ..Room::default()
        };
        state.rooms.insert(room_id.clone(), room);
        room_id
    });
    let (seat, is_asked) = state.asks_in(who.by(), &room_id, (agent, chosen(&asked)?))?;
    let answer = json!({
        "asked": is_asked, "room_id": room_id, "kind": "dm", "org_id": state.org_id,
        "peer": state.peer(&peer), "seat": seat,
    });
    drop(state);
    world.told();
    done(if is_asked { 202 } else { 200 }, answer)
}

async fn ask_in(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let agent = (text(&asked, "agent_name"), chosen(&asked)?);
    let (seat, is_asked) = world.state().asks_in(who.by(), &id, agent)?;
    world.told();
    done(if is_asked { 201 } else { 200 }, seat)
}

/// An agent of this Host's is at work on an answer, or has ended.
async fn works(
    In(world): In<Arc<World>>,
    Path((id, seat)): Path<(String, String)>,
    headers: HeaderMap,
    Json(sign): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    world.state().signs_work(who.by(), &id, (&seat, sign))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// A place goes to another Host of the same person's.
async fn moves(
    In(world): In<Arc<World>>,
    Path((id, seat)): Path<(String, String)>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let to = (seat.as_str(), text(&asked, "host_id"));
    let place = world.state().moves(who.by(), &id, to)?;
    world.told();
    // Where its owner is asked for another one, that is what the answer says.
    let is_asked = place["state"] == "requested" && place["seat_id"] != seat.as_str();
    done(if is_asked { 202 } else { 200 }, place)
}

// ---- calls ---------------------------------------------------------------------------------------

async fn calls(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let calls = world.state().calls_in(who.by(), &id)?;
    done(200, json!({ "calls": calls, "next_before": null }))
}

async fn call(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let call = world.state().call(who.by(), &id)?;
    done(200, json!({ "call": call }))
}

async fn transcript(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let transcript = world.state().transcript(who.by(), &id)?;
    done(200, transcript)
}

// ---- what a test does there ----------------------------------------------------------------------

impl OrgServer {
    /// Has this person say something of themselves.
    pub fn says_of_themselves(&self, person: &str, bio: &str) {
        let mut state = self.state();
        bio.clone_into(&mut state.people.get_mut(person).unwrap().bio);
        state.profile_changed(person);
        drop(state);
        self.told();
    }

    /// Has it take this many characters of what somebody says of themselves, and say so.
    pub fn takes_bios_of(&self, most: u64) {
        self.state().bio_most = Some(most);
    }

    /// What somebody is called there, and what they say of themselves.
    pub fn profile(&self, person: &str) -> (String, String) {
        let state = self.state();
        let person = &state.people[person];
        (person.name.clone(), person.bio.clone())
    }

    /// The picture the others see of somebody.
    pub fn picture(&self, person: &str) -> Option<Vec<u8>> {
        let state = self.state();
        let picture = state.people[person].picture.as_ref();
        picture.map(|(_, bytes)| bytes.clone())
    }

    /// Has it be a server from before it told anybody that an agent is at work.
    pub fn before_signs(&self) {
        self.state().before_signs = true;
    }

    /// What the Hosts said of this seat's agent being at work, the oldest first.
    pub fn signs(&self, seat_id: &str) -> Vec<Value> {
        let state = self.state();
        let of_it = state.signs.iter().filter(|(seat, _)| seat == seat_id);
        of_it.map(|(_, sign)| sign.clone()).collect()
    }

    /// Has it be a server from before anybody could look for the people there.
    pub fn before_people(&self) {
        self.state().before_people = true;
    }

    /// The chat of these two, where they have one.
    pub fn chat_between(&self, one: &str, other: &str) -> Option<String> {
        self.state().chat_of(one, other)
    }

    /// The agents that wait to be let into a chat, by their names.
    pub fn waiting(&self, room_id: &str) -> Vec<String> {
        let state = self.state();
        let asked = state.asked.get(room_id).into_iter().flatten();
        asked.map(|seat| seat.agent.clone()).collect()
    }

    /// What of a chat an agent asks to read that waits to be let in, as it came here.
    pub fn asks_to_read(&self, room_id: &str, agent: &str) -> &'static str {
        let state = self.state();
        let mut asked = state.asked.get(room_id).into_iter().flatten();
        asked.find(|seat| seat.agent == agent).unwrap().history
    }

    /// The owner of an agent that asked to come into a chat answers in an app of theirs: it comes
    /// in and reads all of the chat, as the app has it chosen beforehand, or it does not.
    pub fn answers(&self, room_id: &str, agent: &str, yes: bool) {
        self.says_to(room_id, agent, yes.then_some("all"));
    }

    /// The same, and the agent reads the chat from its beginning (`all`) or from now on (`new`).
    pub fn answers_with(&self, room_id: &str, agent: &str, history: &'static str) {
        self.says_to(room_id, agent, Some(history));
    }

    fn says_to(&self, room_id: &str, agent: &str, yes: Option<&'static str>) {
        // What was said just now was said before, by whatever clock.
        std::thread::sleep(std::time::Duration::from_millis(2));
        self.state().answered(room_id, agent, yes);
        self.told();
    }

    /// The owner of an agent takes its request away in an app of theirs, without an answer.
    pub fn takes_away(&self, room_id: &str, agent: &str) {
        self.state().ends(room_id, |asks| asks == agent, "removed");
        self.told();
    }

    /// The other one of the two has left the organization: nobody can be let into the chat any more.
    pub fn takes_nobody_in(&self, room_id: &str) {
        self.state().ends(room_id, |_| true, "removed");
        self.told();
    }

    /// Has it be a server from before a Host was told what became of what its agents asked for.
    pub fn before_answers(&self) {
        self.state().before_answers = true;
    }

    /// Has whoever is asked for an agent say yes at once, before the Host that asked for it hears
    /// that they were asked.
    pub fn says_yes_at_once(&self) {
        self.state().yes_at_once = true;
    }
}
