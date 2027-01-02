//! What the two people of a direct message do to call each other, and what of it their devices and
//! the agents they let in may read.
use crate::consent::Consent;
use crate::rules::{Around, Call, Media, Refusal, State as CallState, TranscriptState};
use crate::store::{self, Errand, Kept};
use crate::token::{self, identity};
use crate::watch::{look, Errands, Left};
use crate::{doctor, scribe, standing, transcript};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::map_response;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::calls::Calls;
use org_core::people::{agent_name, Profile};
use org_core::rooms::{person_in, require_open, room_access, Since};
use org_core::settings::DECIDE;
use org_core::{acts, now_ms, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

/// More calls to one person within a minute than anybody makes by hand. It stops a program that
/// goes round in a circle, and nobody else.
const CALLS_A_MINUTE: i64 = 30;
const MINUTE_MS: i64 = 60_000;
const PAGE: usize = 50;
const PAGE_MOST: usize = 200;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/rooms/{id}/calls", get(history).post(start))
        .route("/v1/calls/webhook", post(webhook))
        .route("/v1/calls/{id}", get(read))
        .route("/v1/calls/{id}/answer", post(answer))
        .route("/v1/calls/{id}/decline", post(leave))
        .route("/v1/calls/{id}/cancel", post(leave))
        .route("/v1/calls/{id}/end", post(end))
        .route("/v1/calls/{id}/join", post(join))
        .route("/v1/calls/{id}/consent", post(consent))
        .route("/v1/calls/{id}/sign", post(sign))
        .route(
            "/v1/calls/{id}/transcript",
            get(read_transcript).delete(delete_transcript),
        )
        .merge(standing::router())
        .merge(scribe::router())
        .layer(map_response(with_headers))
}

/// Ways into calls are in these answers, and nobody on the way keeps them.
async fn with_headers(mut answer: Response) -> Response {
    let headers = answer.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if answer.status() == StatusCode::TOO_MANY_REQUESTS {
        let minute = HeaderValue::from_static("60");
        answer.headers_mut().insert(RETRY_AFTER, minute);
    }
    answer
}

fn no_calls() -> ApiError {
    unavailable("this organization has no calls")
}

fn unavailable(message: &str) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "calls_unavailable",
        message,
    )
}

/// A call that the caller may read. One from before their view of the room begins is none for
/// them, and a Host hears of a call once it is over.
fn known(conn: &Connection, who: &Principal, call_id: &str, now: i64) -> Result<Kept, ApiError> {
    let missing = || ApiError::not_found("call_not_found", "call not found");
    let kept = store::find(conn, call_id)?.ok_or_else(missing)?;
    let room = room_access(conn, who, &kept.call.room_id)?;
    let on = !kept.now(now).call.state.is_over();
    if !room.since.admits(None, kept.call.created_at) || (on && who.host_id.is_some()) {
        return Err(missing());
    }
    Ok(kept)
}

async fn read(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let now = now_ms();
    let call = session.read(&state.db, |conn, who| {
        let kept = known(conn, &who, &id, now)?.now(now);
        store::described(conn, &state, &kept, &who.user_id)
    })?;
    Ok(Json(json!({ "call": call })))
}

#[derive(Deserialize)]
struct HistoryQuery {
    before: Option<i64>,
    limit: Option<usize>,
}

/// The calls of a room, the latest first.
async fn history(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let now = now_ms();
    let limit = query.limit.unwrap_or(PAGE).clamp(1, PAGE_MOST);
    let answer = session.read(&state.db, |conn, who| {
        let since = room_access(conn, &who, &room_id)?.since;
        let part = (since.ms, query.before.unwrap_or(i64::MAX));
        // One more says that there are more, and one is the call that a Host is not told of.
        let found = store::history(conn, &room_id, part, limit + 2)?;
        let found = found.into_iter().map(|kept| kept.now(now));
        let is_shown = |kept: &Kept| who.host_id.is_none() || kept.call.state.is_over();
        let mut found: Vec<Kept> = found.filter(is_shown).collect();
        let more = found.len() > limit;
        found.truncate(limit);
        let next = found.last().filter(|_| more);
        let next = next.map(|kept| kept.call.created_at);
        let calls = found
            .iter()
            .map(|kept| store::described(conn, &state, kept, &who.user_id));
        let calls = calls.collect::<Result<Vec<_>, _>>()?;
        Ok(json!({"calls": calls, "next_before": next}))
    })?;
    Ok(Json(answer))
}

/// The call that goes on in a direct message, as far as the caller is to know of it.
pub fn active(
    conn: &Connection,
    state: &AppState,
    who: &Principal,
    room_id: &str,
    since: Since,
) -> Result<Option<Value>, ApiError> {
    if who.host_id.is_some() {
        return Ok(None);
    }
    let kept = store::in_room(conn, room_id)?.map(|kept| kept.now(now_ms()));
    let shown = kept.filter(|Kept { call, .. }| {
        let quiet =
            call.state == CallState::Ringing && call.silent && call.callee().user_id == who.user_id;
        !call.state.is_over() && !quiet && since.admits(None, call.created_at)
    });
    Ok(shown.map(|kept| store::news(&state.org_id, &kept)))
}

/// The latest call that is over, as far as the caller is to know of it.
pub fn last(
    conn: &Connection,
    state: &AppState,
    who: &Principal,
    room_id: &str,
    since: Since,
) -> Result<Option<Value>, ApiError> {
    // At most one goes on.
    let found = store::history(conn, room_id, (since.ms, i64::MAX), 2)?;
    let mut found = found.into_iter().map(|kept| kept.now(now_ms()));
    let over = found.find(|kept| kept.call.state.is_over());
    over.map(|kept| store::described(conn, state, &kept, &who.user_id))
        .transpose()
}

/// When the latest call was made that this member is to know of, or a Host of theirs.
pub fn last_at(
    conn: &Connection,
    user_id: &str,
    is_host: bool,
    room_id: &str,
    since: Since,
) -> Result<Option<i64>, ApiError> {
    let at = conn
        .prepare_cached(
            "SELECT max(created_at) FROM calls WHERE room_id = ?1 AND created_at >= ?2
             AND (state NOT IN ('ringing', 'connecting', 'active')
                  OR (?3 AND NOT (state = 'ringing' AND silent != 0 AND callee_user_id = ?4)))",
        )?
        .query_row(params![room_id, since.ms, !is_host, user_id], |row| {
            row.get(0)
        })?;
    Ok(at)
}

/// Lets this device into the call. The media server is told first that there is one, for it may
/// have started anew since.
async fn way_in(state: &AppState, who: &Principal, call_id: &str) -> Result<Value, ApiError> {
    let calls = state.calls.as_ref().ok_or_else(no_calls)?;
    open(calls, call_id).await?;
    // It may have ended meanwhile, and then nobody is left to close what was opened just now.
    let over = state.db.with_conn(|conn| {
        let kept = store::find(conn, call_id)?;
        Ok(kept.is_none_or(|kept| kept.call.state.is_over()))
    })?;
    if over {
        Errands(vec![Errand::Close(call_id.to_string())]).begin(state);
        return Err(store::refused(Refusal::Over));
    }
    let now = now_ms();
    let name = identity(&who.user_id, device(who));
    Ok(json!({
        "provider": "livekit",
        "url": calls.url,
        "token": token::join(&calls.key, call_id, &name, now)?,
        "expires_at": (now + token::TOKEN_MS) / 1000 * 1000,
    }))
}

pub(crate) async fn open(calls: &Calls, call_id: &str) -> Result<(), ApiError> {
    calls.server.open(call_id).await.map_err(|why| {
        eprintln!("the media server has no room for a call: {}", why.0);
        unavailable("calls do not work at the moment; try again")
    })
}

#[derive(Deserialize)]
struct StartRequest {
    media: String,
    client_nonce: String,
    /// The agent of the caller that asked this app to call.
    started_by_agent: Option<String>,
}

impl StartRequest {
    /// What kind of call it is, and the agent that asked for it.
    fn check(&self) -> Result<(Media, Option<String>), ApiError> {
        let media = Media::parse(&self.media)
            .ok_or_else(|| ApiError::bad_request("invalid_media", "media is 'audio' or 'video'"))?;
        let nonce = &self.client_nonce;
        if !(1..=128).contains(&nonce.len()) || !nonce.bytes().all(|sign| sign.is_ascii_graphic()) {
            return Err(ApiError::bad_request(
                "invalid_client_nonce",
                "client_nonce has 1 to 128 visible characters",
            ));
        }
        let agent = self.started_by_agent.as_deref().map(agent_name);
        Ok((media, agent.transpose()?))
    }
}

/// The call that came of asking for one.
struct Started {
    who: Principal,
    kept: Kept,
    made: bool,
    /// Whether it is the one that the other person was just making.
    crossed: bool,
}

/// What a person is in, or is being called to, with what time has made of it written down.
fn going_on(
    conn: &Connection,
    state: &AppState,
    user_id: &str,
    now: i64,
    errands: &mut Vec<Errand>,
) -> Result<Vec<Call>, ApiError> {
    let mut going_on = Vec::new();
    for mut kept in store::of_person(conn, user_id)? {
        errands.extend(store::look_again(conn, state, &mut kept, now)?);
        if !kept.call.state.is_over() {
            going_on.push(kept.call);
        }
    }
    Ok(going_on)
}

/// Which of their apps it is that asks. A person always asks from one.
fn device(who: &Principal) -> &str {
    who.device_id.as_deref().unwrap_or_default()
}

fn already_in_call() -> ApiError {
    ApiError::conflict("already_in_call", "you are in another call")
}

/// Finds the call that the caller asks for, or makes it under the name `id`. `None`: there is
/// none, and without a name none is made.
fn attempt(
    conn: &Connection,
    state: &AppState,
    who: Principal,
    room_id: &str,
    req: &StartRequest,
    id: Option<&str>,
    errands: &mut Vec<Errand>,
) -> Result<Option<Started>, ApiError> {
    let (who, _) = person_in(conn, who, room_id)?;
    if state.calls.is_none() {
        return Err(no_calls());
    }
    let (media, agent) = req.check()?;
    let now = now_ms();
    if let Some(mut kept) = store::by_nonce(conn, &who.user_id, &req.client_nonce)? {
        if kept.call.room_id != room_id {
            return Err(ApiError::conflict(
                "client_nonce_used",
                "this client_nonce was used for a call in another conversation",
            ));
        }
        errands.extend(store::look_again(conn, state, &mut kept, now)?);
        return Ok(Some(Started {
            who,
            kept,
            made: false,
            crossed: false,
        }));
    }
    let peer = require_open(conn, room_id, &who.user_id)?;
    let own = going_on(conn, state, &who.user_id, now, errands)?;
    let theirs = going_on(conn, state, &peer.user_id, now, errands)?;
    let is_held = own.iter().any(|call| call.holds(&who.user_id));
    if let Some(call) = own.iter().find(|call| call.room_id == room_id) {
        // They call each other at the same time. The second one answers the first.
        if is_held {
            return Err(already_in_call());
        }
        let kept = store::find(conn, &call.id)?;
        let mut kept = kept.ok_or_else(|| ApiError::internal("a call went away"))?;
        errands.extend(store::change(
            conn,
            state,
            &mut kept,
            now,
            &mut |call, _| call.answer(&who.user_id, device(&who), now),
        )?);
        return Ok(Some(Started {
            who,
            kept,
            made: false,
            crossed: true,
        }));
    }
    if is_held {
        return Err(already_in_call());
    }
    if theirs.iter().any(|call| call.holds(&peer.user_id)) {
        let name = name_of(conn, &peer.user_id)?;
        return Err(ApiError::conflict(
            "busy",
            format!("{name} is in another call"),
        ));
    }
    let lately: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM calls
             WHERE caller_user_id = ?1 AND callee_user_id = ?2 AND created_at > ?3",
        )?
        .query_row(params![who.user_id, peer.user_id, now - MINUTE_MS], |row| {
            row.get(0)
        })?;
    if lately >= CALLS_A_MINUTE {
        let name = name_of(conn, &peer.user_id)?;
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_calls",
            format!("wait a minute before calling {name} again"),
        ));
    }
    let Some(id) = id else {
        return Ok(None);
    };
    let caller = (who.user_id.as_str(), device(&who));
    let mut call = Call::new(id, room_id, media, caller, &peer.user_id, now);
    call.silent = conn
        .prepare_cached("SELECT calls FROM room_prefs WHERE room_id = ?1 AND user_id = ?2")?
        .query_row([room_id, &peer.user_id], |row| row.get::<_, String>(0))
        .optional()?
        .is_some_and(|calls| calls == "silent");
    let kept = store::begin(conn, state, call, agent, &req.client_nonce, now)?;
    Ok(Some(Started {
        who,
        kept,
        made: true,
        crossed: false,
    }))
}

fn name_of(conn: &Connection, user_id: &str) -> Result<String, ApiError> {
    let profile = Profile::load(conn, user_id)?;
    Ok(profile.map_or_else(String::new, |profile| profile.display_name))
}

async fn start(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(req): Json<StartRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let attempt = |id: Option<&str>| {
        let started = session.write(&state.db, |conn, who| {
            let mut errands = Vec::new();
            let started = attempt(conn, &state, who, &room_id, &req, id, &mut errands)?;
            Ok((started, errands))
        });
        let (started, errands) = started?;
        state.org_events.send_replace(());
        Errands(errands).begin(&state);
        Ok::<_, ApiError>(started)
    };
    let started = match attempt(None)? {
        Some(started) => started,
        // Nobody is rung for a call that then does not work.
        None => {
            let calls = state.calls.as_ref().ok_or_else(no_calls)?;
            let id = format!("call_{}", uuid::Uuid::new_v4().simple());
            open(calls, &id).await?;
            let started = attempt(Some(&id));
            if !matches!(&started, Ok(Some(started)) if started.made) {
                Errands(vec![Errand::Close(id)]).begin(&state);
            }
            started?.ok_or_else(|| ApiError::internal("a call was not made"))?
        }
    };
    let Started {
        who,
        kept,
        made,
        crossed,
    } = started;
    let call = &kept.call;
    // The same request sent again may come after the call, or from another device.
    let own = call.person(&who.user_id).device_id.as_deref() == Some(device(&who));
    let join = if own && !call.state.is_over() {
        way_in(&state, &who, &call.id).await?
    } else {
        Value::Null
    };
    let (described, can_ring) = state.db.with_conn(|conn| {
        let can_ring = match call.state {
            CallState::Ringing => state.can_ring(conn, &call.callee().user_id)?,
            // Whoever answers does so on something.
            _ => None,
        };
        let described = store::described(conn, &state, &kept, &who.user_id)?;
        Ok((described, can_ring))
    })?;
    let status = if made {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let answer = json!({
        "call": described,
        "join": join,
        "crossed": crossed,
        "can_ring": can_ring,
    });
    Ok((status, Json(answer)))
}

/// What one of the two does to their call.
type Act<'a> = dyn Fn(&Principal, &mut Call, &Around, i64) -> Result<(), Refusal> + 'a;

/// Does it, and says how the call is then.
fn act(
    state: &AppState,
    session: &Session,
    call_id: &str,
    check: impl FnOnce(&Connection, &Principal, &Kept, i64) -> Result<(), ApiError>,
    act: &Act<'_>,
) -> Result<(Principal, Value), ApiError> {
    let now = now_ms();
    let (who, call, errands) = session.write(&state.db, |conn, who| {
        let mut kept = known(conn, &who, call_id, now)?;
        let who = Session::require_person(who)?;
        check(conn, &who, &kept, now)?;
        let errands = store::change(conn, state, &mut kept, now, &mut |call, around| {
            act(&who, call, around, now)
        })?;
        let call = store::described(conn, state, &kept, &who.user_id)?;
        Ok((who, call, errands))
    })?;
    state.org_events.send_replace(());
    Errands(errands).begin(state);
    Ok((who, call))
}

fn anyway(_: &Connection, _: &Principal, _: &Kept, _: i64) -> Result<(), ApiError> {
    Ok(())
}

async fn answer(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let is_free = |conn: &Connection, who: &Principal, kept: &Kept, now: i64| {
        for other in store::of_person(conn, &who.user_id)? {
            let other = other.now(now).call;
            if other.id != kept.call.id && other.holds(&who.user_id) {
                return Err(already_in_call());
            }
        }
        Ok(())
    };
    let (who, call) = act(&state, &session, &id, is_free, &|who, call, _, now| {
        call.answer(&who.user_id, device(who), now)
    })?;
    let join = way_in(&state, &who, &id).await?;
    Ok(Json(json!({"call": call, "join": join})))
}

/// A device that was cut off asks for a new way in, or one whose first was too old by the time.
async fn join(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (who, call) = act(&state, &session, &id, anyway, &|who, call, _, _| {
        call.rejoin(&who.user_id, device(who))
    })?;
    let join = way_in(&state, &who, &id).await?;
    Ok(Json(json!({"call": call, "join": join})))
}

async fn leave(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (_, call) = act(&state, &session, &id, anyway, &|who, call, _, now| {
        call.leave(&who.user_id, device(who), now)
    })?;
    Ok(Json(json!({ "call": call })))
}

#[derive(Deserialize, Default)]
struct EndRequest {
    reason: Option<String>,
}

async fn end(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    req: Option<Json<EndRequest>>,
) -> Result<Json<Value>, ApiError> {
    let reason = req.and_then(|Json(req)| req.reason);
    match reason.as_deref() {
        None => leave(State(state), session, Path(id)).await,
        // The media server lets one in for each name. If somebody else came in under the name of
        // this device, they have its way in, and nobody can tell what they have heard.
        Some("replaced") => {
            let note = |conn: &Connection, who: &Principal, kept: &Kept, now: i64| {
                if kept.now(now).call.state.is_over() {
                    return Ok(());
                }
                let said = json!({"reason": "replaced", "device_id": device(who)});
                store::audit(conn, &kept.call, Some(&who.user_id), "call.security", &said)
            };
            let (_, call) = act(&state, &session, &id, note, &|who, call, _, now| {
                call.replaced(&who.user_id, device(who), now)
            })?;
            Ok(Json(json!({ "call": call })))
        }
        Some(_) => Err(ApiError::bad_request(
            "invalid_reason",
            "reason is 'replaced', or left out",
        )),
    }
}

#[derive(Deserialize)]
struct ConsentRequest {
    answer: String,
}

async fn consent(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Json(req): Json<ConsentRequest>,
) -> Result<Json<Value>, ApiError> {
    let yes = match req.answer.as_str() {
        "yes" => true,
        "no" | "withdrawn" => false,
        _ => {
            return Err(ApiError::bad_request(
                "invalid_answer",
                "answer is 'yes', 'no' or 'withdrawn'",
            ))
        }
    };
    let may = |conn: &Connection, who: &Principal, _: &Kept, _| match yes {
        true => acts::only_if_asked(conn, who, &DECIDE),
        false => acts::in_app(conn, who, &DECIDE),
    };
    let (_, call) = act(&state, &session, &id, may, &|who, call, around, now| {
        if yes {
            return call.agree(&who.user_id, device(who), around, now);
        }
        // Which of the two words it is depends on what they said before, and not on the button
        // that they had before them.
        let had = call.person(&who.user_id).consent;
        let now_is = if had.is_yes() || had == Consent::Withdrawn {
            Consent::Withdrawn
        } else {
            Consent::No
        };
        call.object(&who.user_id, now_is, now)
    })?;
    Ok(Json(json!({ "call": call })))
}

#[derive(Deserialize)]
struct SignRequest {
    shown: bool,
}

async fn sign(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Json(req): Json<SignRequest>,
) -> Result<Json<Value>, ApiError> {
    let (_, call) = act(&state, &session, &id, anyway, &|who, call, _, now| {
        call.sign(&who.user_id, device(who), req.shown, now)
    })?;
    Ok(Json(json!({ "call": call })))
}

fn no_transcript() -> ApiError {
    ApiError::not_found("transcript_not_found", "this call has no transcript")
}

async fn read_transcript(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let whole = session.read(&state.db, |conn, who| {
        let kept = known(conn, &who, &id, now_ms())?;
        if kept.call.transcript.state == TranscriptState::Deleted {
            return Err(ApiError::gone(
                "transcript_deleted",
                "this transcript was deleted",
            ));
        }
        transcript::load(conn, &id)?.ok_or_else(no_transcript)
    })?;
    Ok(Json(whole))
}

async fn delete_transcript(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let now = now_ms();
    let call = session.write(&state.db, |conn, who| {
        let mut kept = known(conn, &who, &id, now)?;
        let who = Session::require_person(who)?;
        match kept.call.transcript.state {
            _ if !kept.now(now).call.state.is_over() => {
                return Err(ApiError::conflict(
                    "call_not_over",
                    "the call is not over; stop the transcription instead",
                ))
            }
            TranscriptState::Deleted => {}
            _ if kept.call.windows.is_empty() => return Err(no_transcript()),
            _ => transcript::delete(conn, &state, &mut kept, &who.user_id, now)?,
        }
        store::described(conn, &state, &kept, &who.user_id)
    })?;
    state.org_events.send_replace(());
    transcript::forget_audio(&state, &id);
    state.db.leave_no_trace()?;
    Ok(Json(json!({ "call": call })))
}

#[derive(Deserialize, Default)]
struct Room {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Participant {
    #[serde(default)]
    identity: String,
    #[serde(default)]
    disconnect_reason: String,
}

#[derive(Deserialize, Default)]
struct Word {
    #[serde(default)]
    event: String,
    #[serde(default)]
    room: Room,
    #[serde(default)]
    participant: Participant,
}

/// Something happened at the media server. What it says is a reason to ask it, and nothing more:
/// it may come late, twice, or in another order than it happened in.
async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let refused = || ApiError::unauthorized("invalid_signature", "not signed by the media server");
    let calls = state.calls.as_ref().ok_or_else(refused)?;
    let said = headers
        .get(AUTHORIZATION)
        .and_then(|said| said.to_str().ok());
    let said = said.unwrap_or_default();
    let said = said.strip_prefix("Bearer ").unwrap_or(said);
    if !token::is_from_server(&calls.key, said, &body, now_ms()) {
        return Err(refused());
    }
    let word: Word = serde_json::from_slice(&body).unwrap_or_default();
    let call_id = word.room.name;
    if doctor::is_probe(&call_id) {
        state
            .db
            .with_conn(|conn| doctor::heard_of(conn, &call_id))?;
        return Ok(Json(json!({})));
    }
    // Others may share the media server, and their rooms are none of this one's business.
    if state.db.with_conn(|conn| store::exists(conn, &call_id))? {
        let left = (word.event == "participant_left").then(|| Left {
            identity: word.participant.identity,
            cut_off: word.participant.disconnect_reason == "CONNECTION_TIMEOUT",
        });
        let state = state.clone();
        tokio::spawn(async move { look(&state, &call_id, left.as_ref()).await });
    }
    Ok(Json(json!({})))
}
