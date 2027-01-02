//! What the stand-in for an organization's server answers over HTTP.

#[path = "server_artifact_routes.rs"]
mod artifact_routes;
#[path = "server_computers.rs"]
mod computers;
#[path = "server_people_routes.rs"]
mod people_routes;
#[path = "server_recordings.rs"]
pub(super) mod recordings;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State as In};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde_json::{Value, json};

use super::artifacts::By;
use super::{
    Invitation, Received, Refused, SignIn, State, Told, World, artifacts, named, now_ms, random,
    refused,
};

type Answer = Result<Response, Refused>;
type Asked = HashMap<String, String>;

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

pub(super) fn served(world: Arc<World>) -> Router {
    Router::new()
        .route("/.well-known/pod-org.json", get(discovery))
        .route("/v1/auth/join", post(join))
        .route("/v1/auth/refresh", post(refresh))
        .route("/v1/auth/device/start", post(device_start))
        .route("/v1/auth/device/approve", post(device_approve))
        .route("/v1/auth/device/poll", post(device_poll))
        .route("/v1/devices/{id}", delete(device_gone))
        .route("/v1/me", get(me))
        .route("/v1/bundle", get(bundle))
        .route("/v1/invites", post(invite))
        .route("/v1/rooms", get(rooms).post(open_room))
        .route("/v1/rooms/{id}/messages", post(say))
        .route("/v1/rooms/{id}/history", get(history))
        .route("/v1/rooms/{id}/events", get(events))
        .route("/v1/rooms/{id}/stop", post(stop))
        .route("/v1/rooms/{id}/resume", post(resume))
        .route("/v1/rooms/{id}/agents", get(agents))
        .route(
            "/v1/rooms/{id}/agents/{seat}",
            get(agent_asked_for).delete(agent_gone),
        )
        .merge(people_routes::routes())
        .merge(artifact_routes::routes())
        .merge(recordings::routes())
        .merge(computers::routes())
        .layer(middleware::from_fn_with_state(world.clone(), kept))
        .layer(DefaultBodyLimit::disable())
        .with_state(world)
}

fn done(status: u16, body: Value) -> Answer {
    let status = StatusCode::from_u16(status).unwrap();
    Ok((status, Json(body)).into_response())
}

/// Writes down every request, and answers none of them while the server is away, nor one that it
/// was asked just before.
async fn kept(In(world): In<Arc<World>>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let by = signed_in(&world, &parts.headers).map(|(who, _)| (who.person, who.host_id));
    let (by, host_id) = by.unwrap_or_default();
    let away = {
        let mut state = world.state();
        state.received.push(Received {
            method: parts.method.to_string(),
            path: parts.uri.to_string(),
            by,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            agent: recordings::agent_of(&parts.headers),
            turn: recordings::header_of(&parts.headers, "pod-turn"),
        });
        let is_shut = host_id.is_some_and(|host_id| state.shut_to.contains(&host_id));
        let shut = is_shut.then(|| refused(503, "unavailable").into_response());
        gone(&state).or(shut)
    };
    if let Some(gone) = away {
        return gone;
    }
    let (path, asked) = (
        parts.uri.path().to_owned(),
        format!("{} {}", parts.method, parts.uri.path()),
    );
    let like =
        |known: &Option<String>| known.as_ref().is_some_and(|it| *it == path || *it == asked);
    let mut news = world.news.subscribe();
    while like(&world.state().held) {
        if news.changed().await.is_err() {
            break;
        }
    }
    let answer = next.run(Request::from_parts(parts, bytes.into())).await;
    let (lost, away) = {
        let mut state = world.state();
        let lost = like(&state.lost);
        if lost {
            state.lost = None;
            state.held = state.then_held.take();
            state.away |= std::mem::take(&mut state.then_away);
        }
        (lost, gone(&state))
    };
    match away {
        // Something between the two gave up.
        _ if lost => StatusCode::BAD_GATEWAY.into_response(),
        Some(gone) => gone,
        None => answer,
    }
}

/// What everybody is answered while the server is away: by itself, or by what stands in front.
fn gone(state: &State) -> Option<Response> {
    state.away.then(|| match state.fronted {
        true => StatusCode::BAD_GATEWAY.into_response(),
        false => refused(503, "unavailable").into_response(),
    })
}

/// Who asks, and whether they signed in themselves, and not a Host of theirs.
fn signed_in(world: &World, headers: &HeaderMap) -> Result<(SignIn, bool), Refused> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
    let token = token.ok_or_else(|| refused(401, "unauthorized"))?;
    let state = world.state();
    let in_person = state.access.get(token).cloned().map(|who| (who, true));
    let signed_in = in_person.or_else(|| Some((state.hosts.get(token).cloned()?, false)));
    let why = signed_in
        .as_ref()
        .and_then(|(who, _)| state.turned_away.get(&who.person));
    if let Some(why) = why {
        return Err(refused(401, why));
    }
    signed_in.ok_or_else(|| {
        let was_good = state.taken_back.contains(token);
        let why = if was_good {
            "token_revoked_or_expired"
        } else {
            "invalid_token"
        };
        refused(401, why)
    })
}

/// Who asks, and whether by a Host.
struct Who {
    person: String,
    host: bool,
    host_id: Option<String>,
}

impl Who {
    fn by(&self) -> By<'_> {
        By {
            person: &self.person,
            host: self.host,
            host_id: self.host_id.as_deref(),
        }
    }
}

fn asks(world: &World, headers: &HeaderMap) -> Result<Who, Refused> {
    let (who, themselves) = signed_in(world, headers)?;
    Ok(Who {
        person: who.person,
        host: !themselves,
        host_id: who.host_id,
    })
}

fn person(world: &World, headers: &HeaderMap) -> Result<String, Refused> {
    signed_in(world, headers).map(|(who, _)| who.person)
}

/// Somebody who signed in themselves.
fn themselves(world: &World, headers: &HeaderMap) -> Result<SignIn, Refused> {
    match signed_in(world, headers)? {
        (who, true) => Ok(who),
        (_, false) => Err(refused(403, "device_session_required")),
    }
}

fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or_default()
}

// ---- belonging to it ---------------------------------------------------------------------------

async fn discovery(In(world): In<Arc<World>>) -> Answer {
    let state = world.state();
    done(
        200,
        json!({
            "schema": "pod.org-discovery/1", "org_id": state.org_id, "org_name": state.name,
            "org_public_key": state.public_key(), "managed_mode": false, "oidc_enabled": false,
        }),
    )
}

async fn join(In(world): In<Arc<World>>, Json(asked): Json<Value>) -> Answer {
    let mut state = world.state();
    let invitation = state.invitations.remove(text(&asked, "code"));
    let Invitation { person, rooms } = invitation.ok_or_else(|| refused(400, "invalid_code"))?;
    for room in rooms {
        let room = state.rooms.get_mut(&room).unwrap();
        room.members.insert(person.id.clone());
    }
    let id = person.id.clone();
    state.people.insert(id.clone(), person);
    done(200, state.session(&id))
}

async fn refresh(In(world): In<Arc<World>>, Json(asked): Json<Value>) -> Answer {
    let mut state = world.state();
    // Good once.
    let who = state.refresh.remove(text(&asked, "refresh_token"));
    let who = who.ok_or_else(|| refused(401, "invalid_refresh_token"))?;
    let session = state.session_on(who);
    done(
        200,
        json!({
            "access_token": session["access_token"], "refresh_token": session["refresh_token"],
        }),
    )
}

async fn device_start(In(world): In<Arc<World>>) -> Answer {
    let (device, user) = (random("dc_"), random("UC-"));
    let mut state = world.state();
    state.asking.insert(device.clone(), (user.clone(), None));
    done(
        200,
        json!({ "device_code": device, "user_code": user, "expires_in": 600, "interval": 5 }),
    )
}

async fn device_approve(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = themselves(&world, &headers)?;
    let mut state = world.state();
    let mut asking = state.asking.iter_mut();
    let found = asking.find(|(_, (code, _))| code == text(&asked, "user_code"));
    let (code, (_, approved)) = found.ok_or_else(|| refused(404, "code_not_found"))?;
    *approved = Some(who);
    done(200, json!({ "ok": true, "host_id": host_id(code) }))
}

/// What the Host is known by that asked with this code.
fn host_id(device_code: &str) -> String {
    device_code.replace("dc_", "hst_")
}

async fn device_poll(In(world): In<Arc<World>>, Json(asked): Json<Value>) -> Answer {
    let mut state = world.state();
    let code = text(&asked, "device_code");
    let approved = state
        .asking
        .get(code)
        .and_then(|(_, approved)| approved.clone());
    let Some(who) = approved else {
        return done(202, json!({ "error": "authorization_pending" }));
    };
    state.asking.remove(code);
    let (token, host_id) = (random("pod_ht_"), host_id(code));
    let host = SignIn {
        host_id: Some(host_id.clone()),
        ..who.clone()
    };
    state.hosts.insert(token.clone(), host);
    state.host_ids.insert(who.person.clone(), host_id.clone());
    done(
        200,
        json!({
            "status": "approved", "host_id": host_id, "host_token": token,
            "org_id": state.org_id, "org_public_key": state.public_key(), "user_id": who.person,
        }),
    )
}

async fn device_gone(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let who = themselves(&world, &headers)?;
    let mut state = world.state();
    let left_in = match state.leaves_hosts_in {
        true => std::mem::take(&mut state.hosts),
        false => HashMap::new(),
    };
    let gone = state.takes_back(|who| who.device == id);
    state.hosts.extend(left_in);
    let host = state.host_ids.get(&who.person).filter(|_| gone > 0);
    let hosts: Vec<&String> = host.into_iter().collect();
    done(200, json!({ "ok": true, "revoked_host_ids": hosts }))
}

/// A Host is told what it is known by here beside whose it is, and that it may act for them.
async fn me(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let mut me = state.shown(&state.people[&who.person]);
    me["host_id"] = json!(who.host_id);
    me["for_owner"] = json!(who.host.then_some(true));
    done(200, me)
}

async fn bundle(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let bundle = state.bundle(&who);
    let etag = format!("\"{}-{who}\"", bundle["revision"]);
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|known| *known == etag)
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    Ok(([(header::ETAG, etag)], Json(bundle)).into_response())
}

async fn invite(In(world): In<Arc<World>>, headers: HeaderMap, Json(asked): Json<Value>) -> Answer {
    themselves(&world, &headers)?;
    let list = |key: &str| -> Vec<String> {
        serde_json::from_value(asked[key].clone()).unwrap_or_default()
    };
    let email = text(&asked, "email");
    let Some((who, _)) = email.split_once('@') else {
        return Err(refused(400, "invalid_email"));
    };
    let role = asked["role"].as_str().unwrap_or("member");
    if role == "owner" {
        return Err(refused(403, "cannot_invite_owner"));
    }
    let mut person = named(who, role, &list("groups"));
    person.name = text(&asked, "display_name").to_owned();
    let invitation = Invitation {
        person,
        rooms: list("room_ids"),
    };
    done(201, world.state().invited(invitation))
}

// ---- rooms -------------------------------------------------------------------------------------

async fn rooms(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let mine = state
        .rooms
        .keys()
        .filter(|id| state.since(who.by(), id).is_ok());
    let rows: Vec<Value> = mine.map(|id| state.room_row(&who.person, id)).collect();
    done(200, json!({ "rooms": rows }))
}

async fn open_room(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = person(&world, &headers)?;
    let made = world.state().opened(&who, &asked)?;
    done(201, made)
}

async fn say(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let message = world.state().take(who.by(), &id, &asked)?;
    world.told();
    done(201, message)
}

async fn history(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let since = state.since(who.by(), &id)?;
    let number = |key: &str, otherwise: u64| {
        asked
            .get(key)
            .map_or(otherwise, |given| given.parse().unwrap())
    };
    let mut messages = state.messages(&id, number("after_seq", 0).max(since.seq));
    let limit = number("limit", 50).clamp(1, 500) as usize;
    if state.older {
        // It takes no notice of what it does not know.
        messages.truncate(limit);
        return done(200, json!({ "room_id": id, "messages": messages }));
    }
    let before = number("before_seq", u64::MAX);
    messages.retain(|message| message["seq"].as_u64().is_some_and(|seq| seq < before));
    let over = messages.len().saturating_sub(limit);
    if asked.contains_key("before_seq") || asked.contains_key("tail") {
        messages.drain(..over);
    } else {
        messages.truncate(limit);
    }
    done(
        200,
        json!({ "room_id": id, "messages": messages, "has_more": over > 0 }),
    )
}

async fn stop(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    {
        let mut state = world.state();
        state.enters_as(who.by(), &id)?;
        state.halted(&id, &who.person);
    }
    world.told();
    done(200, json!({ "ok": true, "room_id": id, "stopped": true }))
}

async fn resume(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let mut state = world.state();
    let is_chat = state.enters_as(who.by(), &id)?.kind == "dm" && !state.before_chats;
    // That a chat between two people goes on is for one of the two to say.
    if is_chat && who.host {
        return Err(refused(403, "person_required"));
    }
    state.rooms.get_mut(&id).unwrap().stopped = false;
    done(200, json!({ "ok": true, "room_id": id, "stopped": false }))
}

async fn agents(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let agents = world.state().agents(who.by(), &id)?;
    done(200, json!({ "agents": agents }))
}

/// How a place stands that an agent asked for. It changes nothing.
async fn agent_asked_for(
    In(world): In<Arc<World>>,
    Path((id, seat)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let place = world.state().place(who.by(), &id, &seat)?;
    done(200, place)
}

async fn agent_gone(
    In(world): In<Arc<World>>,
    Path((id, seat)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    world.state().sent_away(who.by(), &id, &seat)?;
    world.told();
    done(
        200,
        json!({ "seat_id": seat, "room_id": id, "state": "removed" }),
    )
}

/// A room's stream: what was said since the message named, and then what happens.
async fn events(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let heard = headers.get("last-event-id").and_then(|id| id.to_str().ok());
    let after = heard.or(asked.get("after_seq").map(String::as_str));
    let after: Option<u64> = after.map(|after| after.parse().unwrap());
    let (missed, at, cut) = {
        let state = world.state();
        let since = state.since(who.by(), &id)?;
        let after = after.map(|after| after.max(since.seq));
        let missed: Vec<Told> = after.map_or_else(Vec::new, |after| {
            let these = state
                .log
                .iter()
                .filter(|told| told.room == id && told.name == "message" && told.id > after);
            these.cloned().collect()
        });
        (missed, state.log.len(), state.cut)
    };
    let news = world.news.subscribe();
    let follow = Follow {
        world,
        news,
        who,
        room: id,
        waiting: missed.into_iter(),
        at,
        cut,
    };
    let told = stream::unfold(follow, |mut follow| async move {
        let told = follow.next().await?;
        let event = Event::default().event(told.name).id(told.id.to_string());
        let event = event.json_data(told.data).unwrap();
        Some((Ok::<_, Infallible>(event), follow))
    });
    Ok(Sse::new(told)
        .keep_alive(KeepAlive::default())
        .into_response())
}

struct Follow {
    world: Arc<World>,
    news: tokio::sync::watch::Receiver<u64>,
    who: Who,
    room: String,
    waiting: std::vec::IntoIter<Told>,
    /// Where in the log this one has come to.
    at: usize,
    cut: u64,
}

impl Follow {
    async fn next(&mut self) -> Option<Told> {
        loop {
            if let Some(told) = self.waiting.next() {
                return Some(told);
            }
            self.news.borrow_and_update();
            {
                let state = self.world.state();
                let enters = state.since(self.who.by(), &self.room).is_ok();
                if state.cut != self.cut || !enters {
                    return None;
                }
                let new: Vec<Told> = state.log[self.at.min(state.log.len())..].to_vec();
                self.at = state.log.len();
                self.waiting = new.into_iter();
            }
            let room = self.room.clone();
            let mine: Vec<Told> = self.waiting.by_ref().filter(|t| t.room == room).collect();
            self.waiting = mine.into_iter();
            if self.waiting.len() == 0 {
                self.news.changed().await.ok()?;
            }
        }
    }
}
