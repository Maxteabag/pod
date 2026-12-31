//! What the stand-in for an organization's server answers over HTTP.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State as In};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde_json::{Value, json};

use super::{Invitation, Received, Refused, SignIn, Told, World, named, random, refused};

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
        .route("/v1/artifacts", get(artifacts).post(publish))
        .route("/v1/artifacts/{id}", get(artifact).put(revise))
        .route("/v1/artifacts/{id}/revisions", get(revisions))
        .route("/v1/artifacts/{id}/revisions/{revision}", get(revision))
        .route("/v1/media", post(upload))
        .route("/v1/media/{id}", get(file))
        .layer(middleware::from_fn_with_state(world.clone(), kept))
        .layer(DefaultBodyLimit::disable())
        .with_state(world)
}

fn done(status: u16, body: Value) -> Answer {
    let status = StatusCode::from_u16(status).unwrap();
    Ok((status, Json(body)).into_response())
}

/// Writes down every request, and answers none of them while the server is away.
async fn kept(In(world): In<Arc<World>>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let by = signed_in(&world, &parts.headers).map(|(who, _)| who.person);
    let away = {
        let mut state = world.state();
        state.received.push(Received {
            method: parts.method.to_string(),
            path: parts.uri.to_string(),
            by: by.unwrap_or_default(),
            body: String::from_utf8_lossy(&bytes).into_owned(),
        });
        state.away
    };
    if away {
        return refused(503, "unavailable").into_response();
    }
    let mut news = world.news.subscribe();
    while world.state().held.as_deref() == Some(parts.uri.path()) {
        if news.changed().await.is_err() {
            break;
        }
    }
    next.run(Request::from_parts(parts, bytes.into())).await
}

/// Who asks, and whether they signed in themselves, and not a Host of theirs.
fn signed_in(world: &World, headers: &HeaderMap) -> Result<(SignIn, bool), Refused> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
    let token = token.ok_or_else(|| refused(401, "unauthorized"))?;
    let state = world.state();
    if let Some(who) = state.access.get(token) {
        return Ok((who.clone(), true));
    }
    let host = state.hosts.get(token).cloned();
    host.map(|who| (who, false))
        .ok_or_else(|| refused(401, "unauthorized"))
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
    let mut asking = state.asking.values_mut();
    let found = asking.find(|(code, _)| code == text(&asked, "user_code"));
    let (_, approved) = found.ok_or_else(|| refused(404, "code_not_found"))?;
    *approved = Some(who);
    done(200, json!({ "ok": true, "host_id": random("host_") }))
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
    let token = random("pod_ht_");
    state.hosts.insert(token.clone(), who.clone());
    done(
        200,
        json!({
            "status": "approved", "host_id": random("host_"), "host_token": token,
            "org_id": state.org_id, "org_public_key": state.public_key(), "user_id": who.person,
        }),
    )
}

async fn device_gone(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    themselves(&world, &headers)?;
    let mut state = world.state();
    let before = state.hosts.len();
    state.access.retain(|_, who| who.device != id);
    state.refresh.retain(|_, who| who.device != id);
    state.hosts.retain(|_, who| who.device != id);
    let gone = before - state.hosts.len();
    done(
        200,
        json!({ "ok": true, "revoked_host_ids": vec!["host"; gone] }),
    )
}

async fn me(In(world): In<Arc<World>>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    done(200, state.shown(&state.people[&who]))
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
    let who = person(&world, &headers)?;
    let state = world.state();
    let mine = state
        .rooms
        .keys()
        .filter(|id| state.enters(&who, id).is_ok());
    let rows: Vec<Value> = mine.map(|id| state.room_row(id)).collect();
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
    let who = person(&world, &headers)?;
    let message = world.state().take(&who, &id, &asked)?;
    world.told();
    done(201, message)
}

async fn history(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    state.enters(&who, &id)?;
    let number = |key: &str, otherwise: u64| {
        asked
            .get(key)
            .map_or(otherwise, |given| given.parse().unwrap())
    };
    let mut messages = state.messages(&id, number("after_seq", 0));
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
    done(200, json!({ "room_id": id, "messages": messages, "has_more": over > 0 }))
}

async fn stop(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    {
        let mut state = world.state();
        state.enters(&who, &id)?;
        state.halted(&id, &who);
    }
    world.told();
    done(200, json!({ "ok": true, "room_id": id, "stopped": true }))
}

async fn resume(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let mut state = world.state();
    state.enters(&who, &id)?;
    state.rooms.get_mut(&id).unwrap().stopped = false;
    done(200, json!({ "ok": true, "room_id": id, "stopped": false }))
}

/// A room's stream: what was said since the message named, and then what happens.
async fn events(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let heard = headers.get("last-event-id").and_then(|id| id.to_str().ok());
    let after = heard.or(asked.get("after_seq").map(String::as_str));
    let after: Option<u64> = after.map(|after| after.parse().unwrap());
    let (missed, at, cut) = {
        let state = world.state();
        state.enters(&who, &id)?;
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
                if state.cut != self.cut {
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

// ---- artifacts ---------------------------------------------------------------------------------

fn without_content(mut artifact: Value) -> Value {
    artifact.as_object_mut().unwrap().remove("content");
    artifact
}

fn whole(status: u16, artifact: Value) -> Answer {
    let etag = [(header::ETAG, format!("\"{}\"", artifact["revision"]))];
    let status = StatusCode::from_u16(status).unwrap();
    Ok((status, etag, Json(artifact)).into_response())
}

async fn artifacts(
    In(world): In<Arc<World>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let words = asked.get("q").map(|words| words.to_lowercase());
    let found = state.artifacts.values().filter_map(|revisions| {
        let artifact = revisions.last()?;
        let named = words.as_ref().is_none_or(|words| {
            let said = format!("{} {}", artifact["title"], artifact["content"]);
            said.to_lowercase().contains(words)
        });
        let scope = asked
            .get("scope")
            .is_none_or(|scope| artifact["scope"] == *scope);
        (named && scope && state.may_read(&who, artifact))
            .then(|| without_content(artifact.clone()))
    });
    let found: Vec<Value> = found.collect();
    done(200, json!({ "artifacts": found }))
}

async fn publish(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = person(&world, &headers)?;
    let made = world.state().publish(&who, &asked)?;
    whole(201, made)
}

async fn artifact(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let found = world.state().readable(&who, &id)?.last().unwrap().clone();
    whole(200, found)
}

async fn revise(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = person(&world, &headers)?;
    let seen = headers.get(header::IF_MATCH).map(|seen| {
        let seen = seen.to_str().unwrap().trim_matches('"');
        seen.parse().map_err(|_| refused(400, "invalid_revision"))
    });
    let made = world.state().revise(&who, &id, &asked, seen.transpose()?)?;
    whole(200, made)
}

async fn revisions(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let all = state.readable(&who, &id)?.iter().rev().cloned();
    let all: Vec<Value> = all.map(without_content).collect();
    done(200, json!({ "artifact_id": id, "revisions": all }))
}

async fn revision(
    In(world): In<Arc<World>>,
    Path((id, revision)): Path<(String, u64)>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let mut all = state.readable(&who, &id)?.iter();
    let found = all.find(|artifact| artifact["revision"] == revision);
    whole(
        200,
        found
            .cloned()
            .ok_or_else(|| refused(404, "revision_not_found"))?,
    )
}

async fn upload(In(world): In<Arc<World>>, headers: HeaderMap, bytes: Bytes) -> Answer {
    person(&world, &headers)?;
    if bytes.is_empty() {
        return Err(refused(400, "empty_media"));
    }
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok());
    let kind = kind.unwrap_or("application/octet-stream").to_owned();
    let id = random("med_");
    let answer = json!({ "media_id": id, "size_bytes": bytes.len(), "content_type": kind });
    world.state().media.insert(id, (kind, bytes.to_vec()));
    done(201, answer)
}

async fn file(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    person(&world, &headers)?;
    let found = world.state().media.get(&id).cloned();
    let (kind, bytes) = found.ok_or_else(|| refused(404, "media_not_found"))?;
    Ok(([(header::CONTENT_TYPE, kind)], bytes).into_response())
}
