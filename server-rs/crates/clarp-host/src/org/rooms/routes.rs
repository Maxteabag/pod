//! What the Host answers about an organization's rooms and the agents that sit in them.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_org::{StoppedBy, Verified, Wake, envelope, scrub_egress, verify_message, who};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::two::{self, LetIn};
use super::{
    Seat, change, files, history, mind, no_such_room, seat_in, seat_key, seats_in, told_to, turn,
};
use crate::edge::{ApiError, App};
use crate::fleet::{AgentRecord, Member};
use crate::org::artifacts;
use crate::org::audit::{self, Entry};
use crate::org::follow;
use crate::org::members::Membership;
use crate::org::routes::{beside, fields, text};
use crate::org::server::{OrgRefusal, Server};
use crate::org::who::{Asker, Wants};

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/rooms", get(list).post(create))
        .route("/orgs/{org_id}/rooms/{room_id}/history", get(history))
        .route("/orgs/{org_id}/rooms/{room_id}/join", post(join))
        .route("/orgs/{org_id}/rooms/{room_id}/leave", post(leave))
        .route("/orgs/{org_id}/rooms/{room_id}/send", post(send))
        .route("/orgs/{org_id}/rooms/{room_id}/stop", post(stop))
        .route("/orgs/{org_id}/rooms/{room_id}/resume", post(resume))
}

/// How many messages are given at once where nobody says, and at most.
const SHOWN: usize = 50;
const SHOWN_MOST: usize = 500;

fn reach(app: &App, org_id: &str) -> Result<Arc<Membership>, OrgRefusal> {
    app.org
        .reach(org_id)
        .ok_or_else(|| OrgRefusal::not_joined(org_id))
}

fn valid(room_id: &str) -> Result<(), OrgRefusal> {
    if super::valid_room_id(room_id) {
        Ok(())
    } else {
        Err(no_such_room())
    }
}

/// `GET /orgs/{org_id}/rooms`: the rooms this computer's owner is in, each with the agents of
/// this computer that sit there. An agent is not told of a chat between two people that it does
/// not sit in.
async fn list(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let server = reach(&app, &org_id)?.server();
    let mut said = beside(move || server.get("/v1/rooms")).await?;
    let agent_id = asker.0.agent_id();
    let seats = told_to(&app, &org_id, agent_id).await.map_err(OrgRefusal::from)?;
    let mut rooms = match said["rooms"].take() {
        Value::Array(rooms) => rooms,
        _ => Vec::new(),
    };
    rooms.retain_mut(|room| {
        let here: Vec<&Seat> = seats.iter().filter(|s| room["room_id"] == s.room_id).collect();
        let is_told = agent_id.is_none() || !two::is_chat(room) || !here.is_empty();
        let here: Vec<Value> = here.into_iter().map(|seat| shown(&app, seat)).collect();
        room["agents_here"] = json!(here);
        is_told
    });
    Ok(Json(json!({ "org_id": org_id, "rooms": rooms })))
}

/// A seat as it is shown.
fn shown(app: &App, seat: &Seat) -> Value {
    let directory = app.fleet.directory();
    let record = directory
        .member_by_id(&seat.agent_id)
        .map(|agent| &agent.record);
    let folder = files::folder(&app.org, &seat.org_id, &seat.room_id);
    json!({
        "agent_id": seat.agent_id,
        "session": record.map(|record| record.session.as_str()),
        "persona": record.map(|record| record.persona.as_str()),
        "wake": seat.wake,
        "mentioned_by": record.map(|record| seat.mentioned_by(record)),
        "brief": seat.brief,
        "stopped_by": seat.memory.stopped.map(|stopped| stopped.by),
        "answering": app.org.rooms().turns.busy(&seat.key()),
        "files": folder,
    })
}

/// `POST /orgs/{org_id}/rooms`: opens a room.
async fn create(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let asked = fields(&body)?;
    let name = text(&asked, "name");
    if name.is_empty() {
        return Err(OrgRefusal::new(400, "name_required", "Say what the room is called.").into());
    }
    let mut room = json!({ "name": name, "kind": "group" });
    for key in [
        "kind",
        "group_slug",
        "member_user_ids",
        "guest_user_ids",
        "max_hops",
    ] {
        if let Some(given) = asked.get(key).filter(|given| !given.is_null()) {
            room[key] = given.clone();
        }
    }
    let server = reach(&app, &org_id)?.server();
    let made = beside(move || server.post("/v1/rooms", &room)).await?;
    let answer = json!({ "ok": true, "org_id": org_id, "room": made });
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

#[derive(Deserialize)]
struct Page {
    after_seq: Option<u64>,
    limit: Option<usize>,
}

/// `GET /orgs/{org_id}/rooms/{room_id}/history`: what was said, the oldest first: the last
/// messages, or those after `after_seq`. Each message is shown with who wrote it, as the Host
/// knows it, and what it says as a quotation. One the organization did not sign is left out, and
/// counted. An agent reads a chat between two people where it sits in it, from where it was let
/// in.
async fn history(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    Query(page): Query<Page>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    valid(&room_id)?;
    let member = reach(&app, &org_id)?;
    let seat = match asker.0.agent_id() {
        Some(agent) => seat_in(&app, &org_id, &room_id, agent).await.map_err(OrgRefusal::from)?,
        None => None,
    };
    let (is_agent, sits) = (asker.0.agent_id().is_some(), seat.is_some());
    let from = seat.as_ref().map_or(0, Seat::reads_after);
    let (server, id) = (member.server(), room_id.clone());
    let most = page.limit.unwrap_or(SHOWN).clamp(1, SHOWN_MOST);
    let (room, raw) = beside(move || {
        let room = super::known(&server, &id)?;
        if is_agent && !sits && two::is_chat(&room) {
            return Err(two::not_let_in());
        }
        let mut raw = match page.after_seq {
            Some(after) => history::since(&server, &id, after.max(from), most)?,
            None => history::last(&server, &id, None, most)?,
        };
        raw.retain(|message| message["seq"].as_u64().is_none_or(|seq| seq > from));
        Ok((room, raw))
    })
    .await?;
    let key = member.joined().org_public_key;
    let messages = verified(&raw, &room_id, &key);
    let name = match &seat {
        Some(seat) => &seat.room_name,
        None => room["name"].as_str().unwrap_or_default(),
    };
    let shown: Vec<Value> = messages.iter().map(|one| row(name, one)).collect();
    Ok(Json(json!({
        "org_id": org_id,
        "room_id": room_id,
        "name": name,
        "stopped": room["stopped"] == true,
        "messages": shown,
        "left_out": raw.len() - messages.len(),
    })))
}

fn verified(raw: &[Value], room_id: &str, key: &str) -> Vec<Verified> {
    raw.iter()
        .filter_map(|message| verify_message(message, room_id, 0, key).ok())
        .collect()
}

fn row(room: &str, message: &Verified) -> Value {
    json!({
        "id": message.id,
        "seq": message.seq,
        "ts_ms": message.ts_ms,
        "from": who(message),
        "from_user_id": message.from_user_id,
        "from_agent": message.from_agent,
        "trust_tier": message.trust_tier,
        "mentions": message.mentions,
        "reply_to": message.reply_to,
        "hop_count": message.hop_count,
        "artifacts": message.artifacts,
        "text": envelope(room, message),
    })
}

/// The agent a request is about: the one it names, else the one that asks.
fn about(app: &App, asker: &Asker, asked: &Map<String, Value>) -> Result<Arc<Member>, OrgRefusal> {
    let session = text(asked, "session");
    if session.is_empty() {
        let why = "Say which agent (session).";
        return asker
            .agent(app)
            .ok_or_else(|| OrgRefusal::new(400, "session_required", why));
    }
    let why = format!("There is no agent {session}.");
    app.member(&session)
        .ok_or_else(|| OrgRefusal::new(404, "agent_not_found", why))
}

/// `POST …/join` `{session, wake, handles, brief}`: has an agent sit in a room. It is woken when
/// it is mentioned, or by every message. In a chat between two people it sits once one of the two
/// let it in there.
async fn join(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    valid(&room_id)?;
    let asked = fields(&body)?;
    let agent = about(&app, &asker, &asked)?;
    let record = &agent.record;
    let member = reach(&app, &org_id)?;
    may_sit(&app, record, &org_id)?;
    let terms = Terms::read(&asked)?;
    let (of, id, joining) = (member.clone(), room_id.clone(), record.clone());
    let found = beside(move || entered(&of, &id, &joining)).await?;
    let made = seat_of(&app, &member, &found, record, terms).await?;
    let folder = files::folder(&app.org, &org_id, &room_id);
    if let Some(folder) = folder {
        let made = beside(move || {
            files::make(&folder).map_err(|why| OrgRefusal::new(503, "not_kept", why.to_string()))
        });
        made.await?;
    }
    super::seat(&app, made.clone())
        .await
        .map_err(OrgRefusal::from)?;
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "seat": shown(&app, &made),
    })))
}

/// A room that an agent is about to sit down in.
struct Entered {
    room: Value,
    /// Its last message, where there is one.
    last: Option<Value>,
    let_in: Option<LetIn>,
}

/// Nothing of a chat between two people is asked for before it is known that one of the two let
/// this agent in.
fn entered(org: &Membership, room_id: &str, agent: &AgentRecord) -> Result<Entered, OrgRefusal> {
    let server = org.server();
    let room = super::stream::room(&server, room_id)?;
    // A chat that no agent of this computer is in is not listed to it.
    let places = match room.as_ref().is_none_or(two::is_chat) {
        true => two::let_in(org, room_id)?,
        false => None,
    };
    let let_in = match &places {
        Some(places) => Some(places.of(agent).ok_or_else(two::not_let_in)?.clone()),
        None => None,
    };
    let room = room.ok_or_else(no_such_room)?;
    let last = history::last(&server, room_id, None, 1)?.pop();
    Ok(Entered { room, last, let_in })
}

/// Whether an agent can sit in a room of this organization: it works for it, and with a tool that
/// can be asked with nothing to act with.
pub(crate) fn may_sit(app: &App, record: &AgentRecord, org_id: &str) -> Result<(), OrgRefusal> {
    if !app.org.works_for(record.org_id.as_deref(), org_id) {
        let why = format!(
            "{} does not work for the organization {org_id}. Have it work there first: \
             pod-admin org bind --session {} --org {org_id}.",
            record.persona, record.session
        );
        return Err(OrgRefusal::new(409, "agent_not_in_org", why));
    }
    mind::can_sit(record)
}

/// The same with the room it is in, for a list that is about no room.
pub(crate) fn seated(app: &App, seat: &Seat) -> Value {
    let mut row = shown(app, seat);
    row["room_id"] = json!(seat.room_id);
    row["room_name"] = json!(seat.room_name);
    row
}

/// What an agent sits in a room on.
struct Terms {
    wake: Option<Wake>,
    handles: Option<Vec<String>>,
    brief: Option<String>,
}

impl Terms {
    fn read(asked: &Map<String, Value>) -> Result<Self, OrgRefusal> {
        let given = |key: &str| asked.get(key).filter(|given| !given.is_null());
        let wake = given("wake").map(|wake| {
            serde_json::from_value(wake.clone()).map_err(|_| {
                let why =
                    "wake is \"mention\" (when it is mentioned) or \"every\" (every message).";
                OrgRefusal::new(400, "invalid_wake", why)
            })
        });
        let handles = given("handles").map(|handles| {
            serde_json::from_value(handles.clone()).map_err(|_| {
                let why = "handles is a list of names.";
                OrgRefusal::new(400, "invalid_handles", why)
            })
        });
        Ok(Self {
            wake: wake.transpose()?,
            handles: handles.transpose()?,
            brief: given("brief").map(|_| text(asked, "brief")),
        })
    }
}

/// The seat an agent gets. One who sits there already keeps what it remembers, and every term
/// that is not named anew.
async fn seat_of(
    app: &App,
    org: &Membership,
    Entered { room, last, let_in }: &Entered,
    record: &AgentRecord,
    terms: Terms,
) -> Result<Seat, OrgRefusal> {
    let joined = org.joined();
    let room_id = room["room_id"].as_str().unwrap_or_default();
    let known = seat_in(app, &joined.org_id, room_id, &record.agent_id).await?;
    let mut seat = known.unwrap_or_else(|| {
        let mut seat = Seat {
            org_id: joined.org_id.clone(),
            room_id: room_id.to_string(),
            room_name: room_id.to_string(),
            group_slug: None,
            dm: false,
            max_hops: super::most_hops(),
            agent_id: record.agent_id.clone(),
            wake: Wake::default(),
            handles: Vec::new(),
            brief: String::new(),
            seated_at_ms: app.clock.now_ms(),
            let_in: None,
            memory: clarp_org::RoomMemory::default(),
        };
        // It hears what is said from here on.
        let last = last.as_ref();
        seat.memory.after_seq = last.and_then(|last| last["seq"].as_u64()).unwrap_or(0);
        if room["stopped"] == true {
            let at = last.and_then(|last| last["ts_ms"].as_i64()).unwrap_or(0);
            seat.memory.stop(StoppedBy::Room, at);
        }
        seat
    });
    seat.takes(room, &joined, let_in.clone());
    seat.wake = terms.wake.unwrap_or(seat.wake);
    if let Some(handles) = terms.handles {
        seat.handles = handles;
    }
    if let Some(brief) = terms.brief {
        seat.brief = brief;
    }
    Ok(seat)
}

/// `POST …/leave` `{session}`: the agent sits there no more. Where somebody had let it in there,
/// `seat_given_back` says whether the organization's server knows that it has left.
async fn leave(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let agent = about(&app, &asker, &fields(&body)?)?;
    let key = seat_key(&org_id, &room_id, &agent.record.agent_id);
    let gone = super::unseat(&app, |seat| seat.key() == key).await;
    let gone = gone.map_err(OrgRefusal::from)?;
    let given_back = match gone.first() {
        Some(seat) => two::give_back(&app, seat).await,
        None => None,
    };
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "session": agent.record.session,
        "left": !gone.is_empty(),
        "seat_given_back": given_back,
    })))
}

/// `POST …/send` `{text, session, reply_to, mentions, artifacts}`: says something in a room. An
/// agent says it as itself; the owner as themselves, or as an agent they name. The artifacts are
/// named by the ids they have there or here.
async fn send(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    valid(&room_id)?;
    let asked = fields(&body)?;
    let said = text(&asked, "text");
    if said.is_empty() {
        return Err(OrgRefusal::new(400, "text_required", "Say what is to be said.").into());
    }
    let agent = match asker.agent(&app) {
        Some(itself) => Some(itself),
        None if text(&asked, "session").is_empty() => None,
        None => Some(about(&app, &asker, &asked)?),
    };
    if let Some(agent) = &agent {
        // Who was halted there says nothing more, by whatever way.
        let key = seat_key(&org_id, &room_id, &agent.record.agent_id);
        let seat = super::held_seat(&app, &key)
            .await
            .map_err(OrgRefusal::from)?;
        if seat.is_some_and(|seat| seat.memory.stopped.is_some()) {
            let why = format!(
                "{} was halted in this room. It goes on after: pod-admin org room resume.",
                agent.record.persona
            );
            return Err(OrgRefusal::new(409, "room_stopped", why).into());
        }
        let org = reach(&app, &org_id)?;
        two::may_put_into(&app, &org, &room_id, &agent.record).await?;
    }
    let shows = names(&asked, "artifacts")?;
    let shows = artifacts::in_message(&app, &asker, (&org_id, &room_id), shows).await?;
    let clean = scrub_egress(&said);
    let mut mentions = turn::mentioned(&clean.scrubbed);
    for named in names(&asked, "mentions")? {
        if !mentions.contains(&named) {
            mentions.push(named);
        }
    }
    let mut message = json!({
        "body": clean.scrubbed,
        "from_agent": agent.as_ref().map(|agent| agent.record.persona.as_str()),
        "mentions": mentions,
        "artifacts": shows,
    });
    let answers = text(&asked, "reply_to");
    let by_agent = agent.is_some();
    let server = reach(&app, &org_id)?.server();
    let sent = beside(move || {
        // A person's word begins anew. An agent's is one more after the one it answers, so that
        // two agents that write to each other come to an end this way too.
        let mut hop = u64::from(by_agent);
        if !answers.is_empty() {
            let found = history::find(&server, &room_id, &answers)?;
            if by_agent {
                hop += found["hop_count"].as_u64().unwrap_or(0);
            }
            message["reply_to"] = json!(answers);
        }
        message["hop_count"] = json!(hop);
        server.post(&format!("/v1/rooms/{room_id}/messages"), &message)
    })
    .await?;
    let answer = json!({
        "ok": true,
        "org_id": org_id,
        "message": {
            "id": sent["id"],
            "seq": sent["seq"],
            "room_id": sent["room_id"],
            "from_agent": sent["from_agent"],
            "body": sent["body"],
            "mentions": sent["mentions"],
            "reply_to": sent["reply_to"],
            "hop_count": sent["hop_count"],
            "artifacts": sent["artifacts"],
        },
        "taken_out": clean.redacted_categories,
    });
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

fn names(asked: &Map<String, Value>, key: &str) -> Result<Vec<String>, OrgRefusal> {
    match asked.get(key).filter(|given| !given.is_null()) {
        None => Ok(Vec::new()),
        Some(given) => serde_json::from_value(given.clone())
            .map_err(|_| OrgRefusal::new(400, "invalid_request", format!("{key} is a list."))),
    }
}

/// `POST …/stop` `{here}`: halts this computer's agents in the room at once, and then the room
/// itself, for everybody, unless `here` says to leave it going.
async fn stop(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    valid(&room_id)?;
    let here = fields(&body)?.get("here") == Some(&Value::Bool(true));
    let now = app.clock.now_ms();
    let mut halted = Vec::new();
    for seat in seats_in(&app, &org_id, &room_id)
        .await
        .map_err(OrgRefusal::from)?
    {
        app.org.rooms().turns.halt(&seat.key());
        let stopped = change(&app, &seat.key(), |s| s.memory.stop(StoppedBy::Owner, now)).await;
        stopped.map_err(OrgRefusal::from)?;
        follow::halted(&app, &seat);
        by_command(&app, "stopped", &seat).await;
        halted.push(seat);
    }
    let server = reach(&app, &org_id)?.server();
    let room = whole_room(server, &room_id, "stop", here).await;
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "agents_halted": sessions(&app, &halted),
        "room": room,
    })))
}

/// `POST …/resume` `{here}`: lets the room, and this computer's agents in it, go on.
async fn resume(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    valid(&room_id)?;
    let here = fields(&body)?.get("here") == Some(&Value::Bool(true));
    let server = reach(&app, &org_id)?.server();
    let room = whole_room(server, &room_id, "resume", here).await;
    let mut resumed = Vec::new();
    for seat in seats_in(&app, &org_id, &room_id)
        .await
        .map_err(OrgRefusal::from)?
    {
        let on = change(&app, &seat.key(), |seat| seat.memory.resume()).await;
        on.map_err(OrgRefusal::from)?;
        follow::goes_on(&app, &seat).await.map_err(OrgRefusal::from)?;
        if seat.memory.stopped.is_some() {
            by_command(&app, "resumed", &seat).await;
        }
        resumed.push(seat);
    }
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "agents_resumed": sessions(&app, &resumed),
        "room": room,
    })))
}

/// Writes down that an agent was halted here, or let go on.
async fn by_command(app: &App, kind: &str, seat: &Seat) {
    let entry = Entry::by_hand(kind, &seat.room_id, "by command on this computer");
    audit::note(app, &seat.org_id, entry.agent(&seat.agent_id)).await;
}

/// Halts or resumes the room at its server. What this computer's own agents do does not wait for
/// it: that it could not be done is told with what was.
async fn whole_room(server: Server, room_id: &str, what: &'static str, here: bool) -> Value {
    if here {
        return json!({ "changed": false });
    }
    let path = format!("/v1/rooms/{room_id}/{what}");
    match beside(move || server.post(&path, &json!({}))).await {
        Ok(_) => json!({ "changed": true, "stopped": what == "stop" }),
        Err(why) => json!({ "changed": false, "error": why.code, "message": why.message }),
    }
}

fn sessions(app: &App, seats: &[Seat]) -> Vec<String> {
    let directory = app.fleet.directory();
    seats
        .iter()
        .filter_map(|seat| directory.member_by_id(&seat.agent_id))
        .map(|agent| agent.record.session.clone())
        .collect()
}
