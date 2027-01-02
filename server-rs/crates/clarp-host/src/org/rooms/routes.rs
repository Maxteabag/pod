//! What the Host answers about an organization's rooms and the agents that sit in them.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_org::{StoppedBy, Verified, envelope, verify_message, who};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::chats::Whom;
use super::places::{self, Held};
use super::say::Saying;
use super::sit::{self, Terms, may_sit, sit};
use super::{
    Goes, Seat, calls, change, chats, files, history, limit, no_such_room, seat_in, seat_key,
    seats_in, told_to, two,
};
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::org::ask;
use crate::org::audit::{self, Entry};
use crate::org::follow;
use crate::org::routes::{beside, fields, org_of, text};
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
        .merge(chats::routes())
        .merge(calls::routes())
        .merge(limit::routes())
}

/// How many messages are given at once where nobody says, and at most.
const SHOWN: usize = 50;
const SHOWN_MOST: usize = 500;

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
    let server = org_of(&app, &org_id)?.server();
    let mut said = beside(move || server.get("/v1/rooms")).await?;
    let agent_id = asker.0.agent_id();
    let seats = told_to(&app, &org_id, agent_id)
        .await
        .map_err(OrgRefusal::from)?;
    let limits = limit::limits_in(&app, &org_id).await;
    let limits = limits.map_err(OrgRefusal::from)?;
    let mut rooms = match said["rooms"].take() {
        Value::Array(rooms) => rooms,
        _ => Vec::new(),
    };
    rooms.retain_mut(|room| {
        let here: Vec<&Seat> = seats
            .iter()
            .filter(|s| room["room_id"] == s.room_id)
            .collect();
        let is_told = agent_id.is_none() || !two::is_chat(room) || !here.is_empty();
        let here: Vec<Value> = here.into_iter().map(|seat| shown(&app, seat)).collect();
        room["agents_here"] = json!(here);
        let limit = room["room_id"].as_str().and_then(|id| limits.get(id));
        room["answers_an_hour"] = json!(limit);
        is_told
    });
    Ok(Json(json!({ "org_id": org_id, "rooms": rooms })))
}

/// A seat as it is shown.
pub(super) fn shown(app: &App, seat: &Seat) -> Value {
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
        "history": seat.history(),
        "stopped_by": seat.memory.stopped.map(|stopped| stopped.by),
        "answering": app.org.rooms().turns.busy(&seat.key()),
        "waiting": app.org.rooms().turns.waiting(&seat.key()),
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
    let server = org_of(&app, &org_id)?.server();
    let made = beside(move || server.post("/v1/rooms", &room)).await?;
    let answer = json!({ "ok": true, "org_id": org_id, "room": made });
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

#[derive(Deserialize)]
struct Page {
    after_seq: Option<u64>,
    before_seq: Option<u64>,
    limit: Option<usize>,
}

/// `GET /orgs/{org_id}/rooms/{room_id}/history`: what was said, the oldest first: the last
/// messages, the last ones before `before_seq`, or those after `after_seq`. Each message is shown
/// with who wrote it, as the Host knows it, and what it says as a quotation. One the organization
/// did not sign is left out, and counted. An agent reads a chat between two people where it sits
/// in it, from where it was let in.
async fn history(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    Query(page): Query<Page>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    valid(&room_id)?;
    if page.after_seq.is_some() && page.before_seq.is_some() {
        let why = "Say after which message, or before which one. Not both.";
        return Err(OrgRefusal::new(400, "invalid_paging", why).into());
    }
    let member = org_of(&app, &org_id)?;
    let seat = match asker.0.agent_id() {
        Some(agent) => seat_in(&app, &org_id, &room_id, agent)
            .await
            .map_err(OrgRefusal::from)?,
        None => None,
    };
    let (is_agent, sits) = (asker.0.agent_id().is_some(), seat.is_some());
    // A chat that no agent of this computer is in is not known to it. One that asked to come in
    // hears what became of that, and not that there is no such chat.
    if let Some(agent) = asker.0.agent_id()
        && !sits
        && let Some(how) = chats::asked_for(&app, &org_id, &Whom::Room(room_id.clone()), agent)
            .await
            .map_err(OrgRefusal::from)?
    {
        let mut why = two::not_let_in();
        why.message = format!("This agent is not in that chat. {how}");
        return Err(why.into());
    }
    let from = seat.as_ref().map_or(0, Seat::reads_after);
    let (server, id) = (member.server(), room_id.clone());
    let most = page.limit.unwrap_or(SHOWN).clamp(1, SHOWN_MOST);
    let (room, raw) = beside(move || {
        let room = super::known(&server, &id)?;
        if is_agent && !sits && two::is_chat(&room) {
            return Err(two::not_let_in());
        }
        let mut raw = match (page.after_seq, page.before_seq) {
            (Some(after), _) => history::since(&server, &id, after.max(from), most)?,
            (None, None) => history::last(&server, &id, None, most)?,
            // Nothing that this agent may read comes before the first message it was let in for.
            (None, Some(before)) if before <= from + 1 => Vec::new(),
            (None, Some(before)) => history::last(&server, &id, Some(before - 1), most)?,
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
pub(super) fn about(
    app: &App,
    asker: &Asker,
    asked: &Map<String, Value>,
) -> Result<Arc<Member>, OrgRefusal> {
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
    let org = org_of(&app, &org_id)?;
    may_sit(&app, record, &org_id)?;
    let terms = Terms::read(&asked)?;
    let sat = seat_in(&app, &org_id, &room_id, &record.agent_id).await;
    let just_now = sat.map_err(OrgRefusal::from)?.is_none();
    let seat = sit(&app, &org, &room_id, record, terms).await?;
    let mut said = json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "seat": shown(&app, &seat),
    });
    if let Some(note) = ask::answers_without(&asker, &seat, just_now) {
        said["note"] = json!(note);
    }
    Ok(Json(said))
}

/// The same with the room it is in, for a list that is about no room.
pub(crate) fn seated(app: &App, seat: &Seat) -> Value {
    let mut row = shown(app, seat);
    row["room_id"] = json!(seat.room_id);
    row["room_name"] = json!(seat.room_name);
    row
}

/// `POST …/leave` `{session}`: the agent sits there no more, and waits no more to come in. Where
/// somebody had let it in there, `seat_given_back` says whether the organization's server knows
/// that it has left. It is told later where it could not be told now. The same holds for a request
/// that is given up (`stopped_asking`): a yes to it that comes meanwhile lets nobody in.
async fn leave(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let agent = about(&app, &asker, &fields(&body)?)?;
    let key = seat_key(&org_id, &room_id, &agent.record.agent_id);
    // It stops asking first: a yes that comes meanwhile seats it no more.
    let asked = sit::stop_asking(&app, |wish| wish.key() == key).await;
    let asked = asked.map_err(OrgRefusal::from)?;
    let gone = super::unseat(&app, Goes::Away, |seat| seat.key() == key).await;
    let gone = gone.map_err(OrgRefusal::from)?;
    if let Some(org) = app.org.reach(&org_id)
        && let Err(why) = places::give_back(&app, &org, Some(&room_id)).await
    {
        eprintln!("clarp-host: an agent left a chat, and its organization was not told: {why}");
        sit::let_in_meanwhile(&app, &org, Some(room_id.clone()));
    }
    let held = Held::read(&app, (&org_id, &room_id)).await;
    let held = held.map_err(OrgRefusal::from)?;
    let place = gone.first().and_then(|seat| seat.let_in.as_ref());
    let given_back = place.map(|place| !held.was_left(&place.seat_id));
    Ok(Json(json!({
        "ok": true,
        "org_id": org_id,
        "room_id": room_id,
        "session": agent.record.session,
        "left": !gone.is_empty(),
        "stopped_asking": !asked.is_empty(),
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
    let saying = Saying::read(&asked)?;
    let agent = match asker.agent(&app) {
        Some(itself) => Some(itself),
        None if text(&asked, "session").is_empty() => None,
        None => Some(about(&app, &asker, &asked)?),
    };
    let org = org_of(&app, &org_id)?;
    let said = saying
        .said_in(&app, &asker, (&org, &room_id), agent.as_deref())
        .await?;
    Ok((StatusCode::CREATED, Json(said)).into_response())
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
        let stopped = change(&app, &seat.key(), |s| s.memory.stop(StoppedBy::Owner, now)).await;
        stopped.map_err(OrgRefusal::from)?;
        super::full_access::withdraw_waiting(&app, &seat.org_id, Some(&seat.key())).await;
        app.org.rooms().turns.halt(&seat.key());
        follow::halted(&app, &seat);
        by_command(&app, "stopped", &seat).await;
        halted.push(seat);
    }
    let server = org_of(&app, &org_id)?.server();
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
    let server = org_of(&app, &org_id)?.server();
    let room = whole_room(server, &room_id, "resume", here).await;
    let mut resumed = Vec::new();
    for seat in seats_in(&app, &org_id, &room_id)
        .await
        .map_err(OrgRefusal::from)?
    {
        let on = change(&app, &seat.key(), |seat| seat.memory.resume()).await;
        on.map_err(OrgRefusal::from)?;
        follow::goes_on(&app, &seat)
            .await
            .map_err(OrgRefusal::from)?;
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
