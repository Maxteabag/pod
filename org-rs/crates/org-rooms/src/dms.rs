//! Direct messages: to open the one with somebody, to list one's own, and what each of the two
//! keeps about it for themselves.
use crate::messages::{latest, RoomMessage, OF_OTHERS};
use crate::seats;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, put};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::{record_dm_updated, record_room_notice};
use org_core::people::Profile;
use org_core::rooms::{self, last_seq, person_in, room_access, Kind, RoomAccess, Since};
use org_core::settings::{self, OpenToAgents, SEAT};
use org_core::{acts, now_ms, record_audit, ApiError, AppState, Principal, Role};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/dms", get(list).post(open_route))
        .route("/v1/rooms/{id}/read", put(read))
        .route("/v1/rooms/{id}/settings", patch(change_settings))
}

/// The other person, if there can be a direct message with them.
fn addressee(conn: &Connection, who: &Principal, user_id: &str) -> Result<Profile, ApiError> {
    let guest =
        || ApiError::forbidden("guest_forbidden", "external guests have no direct messages");
    if who.is_external_guest() {
        return Err(guest());
    }
    if user_id == who.user_id {
        return Err(ApiError::bad_request(
            "invalid_peer",
            "a direct message is between two people",
        ));
    }
    let found = Profile::load(conn, user_id)?.filter(|member| member.active);
    let found = found.ok_or_else(|| ApiError::not_found("member_not_found", "member not found"))?;
    if found.role == Role::ExternalGuest.as_str() {
        return Err(guest());
    }
    Ok(found)
}

/// The room of the caller and this member, which is made if there is none, and whether it was.
pub(crate) fn open(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    user_id: &str,
) -> Result<(String, bool), ApiError> {
    addressee(conn, who, user_id)?;
    let (room_id, made) = rooms::open_dm(conn, &who.user_id, user_id)?;
    let now = now_ms();
    conn.execute(
        "INSERT INTO room_prefs (room_id, user_id, opened_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (room_id, user_id) DO UPDATE SET opened_at = excluded.opened_at",
        params![room_id, who.user_id, now],
    )?;
    if made {
        record_audit(
            conn,
            Some(&who.user_id),
            "room.create",
            &format!("room:{room_id}"),
            "allowed",
            &json!({"room_id": room_id, "kind": Kind::Dm.as_str()}),
        )?;
        // The other one hears of it with the first message.
        let audience = Some(who.user_id.as_str());
        record_room_notice(conn, org_id, &room_id, "created", None, now, audience)?;
    }
    Ok((room_id, made))
}

#[derive(Debug, Deserialize)]
struct OpenRequest {
    user_id: String,
    /// The agent that asks, where it is a Host that does, and what it wants to read.
    agent_name: Option<String>,
    history: Option<String>,
}

async fn open_route(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<OpenRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let answer = session.write(&state.db, |conn, who| {
        if who.host_id.is_some() && !who.is_runner {
            return open_for_agent(conn, &state.org_id, &who, &req);
        }
        let who = Session::require_person(who)?;
        let (room_id, made) = open(conn, &state.org_id, &who, &req.user_id)?;
        let status = if made {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        };
        Ok((status, described(conn, &state, &who, &room_id)?))
    })?;
    state.org_events.send_replace(());
    Ok((answer.0, Json(answer.1)))
}

/// Where the owner leaves it to their agents, the one that asks is let in at once. Otherwise they
/// are asked, in an app of theirs, and until then the agent has no part in it.
fn open_for_agent(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    req: &OpenRequest,
) -> Result<(StatusCode, Value), ApiError> {
    let agent = req.agent_name.as_deref().ok_or_else(|| {
        ApiError::bad_request("agent_name_required", "a Host names the agent that asks")
    })?;
    let host = seats::own_host(conn, who)?;
    let wants = req.history.as_deref();
    let (status, room_id, seat) = match acts::owner(conn, who, &SEAT)? {
        Some(owner) => {
            let (room_id, _) = open(conn, org_id, &owner, &req.user_id)?;
            let room = room_access(conn, &owner, &room_id)?;
            let agent = (&*host, agent, wants);
            let (is_new, seat) = seats::let_in(conn, org_id, &owner, &room_id, &room, agent)?;
            let status = match is_new {
                true => StatusCode::CREATED,
                false => StatusCode::OK,
            };
            (status, room_id, seat)
        }
        None => {
            let (room_id, _) = open(conn, org_id, who, &req.user_id)?;
            let seat = seats::request(conn, org_id, who, &room_id, agent, wants)?;
            let status = match seat.is_requested() {
                true => StatusCode::ACCEPTED,
                false => StatusCode::OK,
            };
            (status, room_id, seat)
        }
    };
    Ok((
        status,
        json!({
            "asked": seat.is_requested(),
            "room_id": room_id,
            "kind": Kind::Dm.as_str(),
            "org_id": org_id,
            "peer": addressee(conn, who, &req.user_id).map(|peer| peer_of(&peer))?,
            "seat": seat.described(),
        }),
    ))
}

fn peer_of(peer: &Profile) -> Value {
    json!({
        "user_id": peer.user_id,
        "kind": "human",
        "display_name": peer.display_name,
        "avatar_url": peer.avatar_url(),
        "status": peer.status(),
    })
}

/// What one of the two has decided about the room, and how far they have read.
struct Prefs {
    last_read_seq: i64,
    muted_until: Option<i64>,
    notify: String,
    calls: String,
    transcribe: String,
    opened_at: Option<i64>,
}

impl Prefs {
    fn load(conn: &Connection, room_id: &str, user_id: &str) -> Result<Self, ApiError> {
        let found = conn
            .prepare_cached(
                "SELECT last_read_seq, muted_until, notify, calls, transcribe, opened_at
                 FROM room_prefs WHERE room_id = ?1 AND user_id = ?2",
            )?
            .query_row([room_id, user_id], |row| {
                Ok(Self {
                    last_read_seq: row.get(0)?,
                    muted_until: row.get(1)?,
                    notify: row.get(2)?,
                    calls: row.get(3)?,
                    transcribe: row.get(4)?,
                    opened_at: row.get(5)?,
                })
            })
            .optional()?;
        Ok(found.unwrap_or(Self {
            last_read_seq: 0,
            muted_until: None,
            notify: "all".to_string(),
            calls: "ring".to_string(),
            transcribe: "default".to_string(),
            opened_at: None,
        }))
    }

    fn settings(&self) -> Value {
        json!({
            "muted_until": self.muted_until,
            "notify": self.notify,
            "calls": self.calls,
            "transcribe": self.transcribe,
        })
    }
}

/// How many messages of others the reader has not seen yet.
fn unread(
    conn: &Connection,
    room_id: &str,
    user_id: &str,
    since: Since,
    last_read_seq: i64,
) -> Result<i64, ApiError> {
    let count = conn
        .prepare_cached(&format!(
            "SELECT count(*) FROM room_messages
             WHERE room_id = ?1 AND seq > ?2 AND ts_ms >= ?3 AND {OF_OTHERS}"
        ))?
        .query_row(
            params![room_id, last_read_seq.max(since.seq), since.ms, user_id],
            |row| row.get(0),
        )?;
    Ok(count)
}

/// Whether somebody is in this direct message, and wants to hear at the time `now` of what is new
/// in it. Whether it rings when they are called is another question.
pub fn wants_news(
    conn: &Connection,
    room_id: &str,
    user_id: &str,
    now: i64,
) -> Result<bool, ApiError> {
    let present = conn
        .prepare_cached(
            "SELECT 1 FROM room_members m JOIN dm_pairs p ON p.room_id = m.room_id
             WHERE m.room_id = ?1 AND m.user_id = ?2",
        )?
        .exists([room_id, user_id])?;
    let prefs = Prefs::load(conn, room_id, user_id)?;
    let muted = prefs.notify == "none" || prefs.muted_until.is_some_and(|until| until > now);
    Ok(present && !muted)
}

/// The latest message that somebody has not seen, for a device of theirs that reads from
/// `since_ms` on. `None` also where they do not want to hear of it.
pub fn news(
    conn: &Connection,
    room_id: &str,
    user_id: &str,
    since_ms: i64,
    now: i64,
) -> Result<Option<RoomMessage>, ApiError> {
    if !wants_news(conn, room_id, user_id, now)? {
        return Ok(None);
    }
    let read = Prefs::load(conn, room_id, user_id)?.last_read_seq;
    RoomMessage::unread(conn, room_id, user_id, read, since_ms)
}

fn shown_in_list(message: &RoomMessage) -> Value {
    json!({
        "seq": message.seq,
        "from_user_id": message.from_user_id,
        "from_agent": message.from_agent,
        "written_by_agent": message.written_by_agent,
        "preview": message.preview(),
        "ts_ms": message.ts_ms,
    })
}

/// The most lines of a conversation that the server tells at once.
const LINES: i64 = 200;

/// What the server has to say in the room: about the other person, what one of the two shared out of
/// it, and whose agents all read it.
fn notices(
    conn: &Connection,
    room_id: &str,
    reader: &str,
    since: Since,
    open: &[OpenToAgents],
) -> Result<Vec<Value>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT type, user_id, ts_ms, said_json FROM dm_notices
         WHERE room_id = ?1 AND (user_id != ?2 OR type IN ('shared', 'agent_left')) AND ts_ms >= ?3
         ORDER BY ts_ms DESC, rowid DESC LIMIT ?4",
    )?;
    let notices = stmt.query_map(params![room_id, reader, since.ms, LINES], |row| {
        let mut notice = json!({
            "type": row.get::<_, String>(0)?,
            "user_id": row.get::<_, String>(1)?,
            "ts_ms": row.get::<_, i64>(2)?,
        });
        let said: Option<String> = row.get(3)?;
        let said = said.and_then(|said| serde_json::from_str::<Map<_, _>>(&said).ok());
        for (name, value) in said.into_iter().flatten() {
            notice[name] = value;
        }
        Ok(notice)
    })?;
    let mut notices = notices.collect::<Result<Vec<_>, _>>()?;
    notices.reverse();
    // This holds now, also for whoever sees only what came after it was decided.
    notices.extend(open.iter().map(|one| {
        json!({
            "type": "agents_read",
            "user_id": one.user_id,
            "host_managed": one.on_managed_host,
            "ts_ms": one.since_ms.max(since.ms),
        })
    }));
    notices.sort_by_key(|notice| notice["ts_ms"].as_i64());
    Ok(notices)
}

/// Whether this one of the two knows of the room: that there is one which the other opened, and
/// where nobody has written or called yet, is not for them to know.
fn is_known(conn: &Connection, room_id: &str, user_id: &str) -> Result<bool, ApiError> {
    Ok(Prefs::load(conn, room_id, user_id)?.opened_at.is_some()
        || latest(conn, room_id, Since::START)?.is_some()
        || org_calls::last_at(conn, user_id, false, room_id, Since::START)?.is_some())
}

/// The direct messages of this member, each with the other person in it and whether that one knows
/// of it.
fn with_others(conn: &Connection, user_id: &str) -> Result<Vec<(String, String, bool)>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT room_id, CASE ?1 WHEN user_a THEN user_b ELSE user_a END FROM dm_pairs
         WHERE ?1 IN (user_a, user_b)",
    )?;
    let pairs = stmt.query_map([user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let pairs = pairs.collect::<Result<Vec<(String, String)>, _>>()?;
    let mut found = Vec::new();
    for (room_id, peer) in pairs {
        let known = is_known(conn, &room_id, &peer)?;
        found.push((room_id, peer, known));
    }
    Ok(found)
}

/// Somebody goes on as this member on a device that none of theirs vouched for. Those they talk to
/// are told, each in their own conversation with them.
pub fn tell_of_new_device(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
) -> Result<(), ApiError> {
    let now = now_ms();
    for (room_id, peer, known) in with_others(conn, &who.user_id)? {
        conn.execute(
            "INSERT INTO dm_notices (room_id, user_id, type, ts_ms) VALUES (?1, ?2, 'new_device', ?3)",
            params![room_id, who.user_id, now],
        )?;
        if known {
            record_dm_updated(conn, org_id, &room_id, "device", Some(&peer))?;
        }
    }
    Ok(())
}

/// Says to both, in their conversation, that one of them shared a copy of something from it.
pub fn tell_of_copy(
    conn: &Connection,
    org_id: &str,
    room_id: &str,
    by_user_id: &str,
    at_ms: i64,
    said: &Value,
) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO dm_notices (room_id, user_id, type, ts_ms, said_json)
         VALUES (?1, ?2, 'shared', ?3, ?4)",
        params![room_id, by_user_id, at_ms, said.to_string()],
    )?;
    let known = match rooms::peer(conn, room_id, by_user_id)? {
        Some(peer) => is_known(conn, room_id, &peer.user_id)?,
        None => false,
    };
    let audience = (!known).then_some(by_user_id);
    record_dm_updated(conn, org_id, room_id, "shared", audience)
}

/// Does what this member decides. Where other agents of theirs read all of their direct messages
/// after it, or on the Hosts of somebody else, both people of each are told.
pub fn telling_of_agents<T>(
    conn: &Connection,
    org_id: &str,
    user_id: &str,
    decide: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let before = settings::open_to_agents(conn, user_id)?;
    let decided = decide()?;
    if settings::open_to_agents(conn, user_id)? != before {
        for (room_id, _, known) in with_others(conn, user_id)? {
            let audience = (!known).then_some(user_id);
            record_dm_updated(conn, org_id, &room_id, "agents", audience)?;
        }
    }
    Ok(decided)
}

/// A direct message, as it is to the caller.
fn described(
    conn: &Connection,
    state: &AppState,
    who: &Principal,
    room_id: &str,
) -> Result<Value, ApiError> {
    let access = room_access(conn, who, room_id)?;
    let peer = rooms::peer(conn, room_id, &who.user_id)?.ok_or_else(rooms::not_found)?;
    let profile = Profile::load(conn, &peer.user_id)?.ok_or_else(rooms::not_found)?;
    let last = latest(conn, room_id, access.since)?;
    // How far somebody has read and what they want to hear is their own. A Host is not told.
    let person = who.host_id.is_none();
    let prefs = Prefs::load(conn, room_id, &who.user_id)?;
    let created_at: i64 = conn
        .prepare_cached("SELECT created_at FROM rooms WHERE id = ?1")?
        .query_row([room_id], |row| row.get(0))?;
    let called_at = org_calls::last_at(conn, &who.user_id, !person, room_id, access.since)?;
    let happened = last.as_ref().map(|message| message.ts_ms).max(called_at);
    let last_activity = happened.or(prefs.opened_at).unwrap_or(created_at);
    let mut open = Vec::new();
    for user_id in [&who.user_id, &peer.user_id] {
        open.extend(settings::open_to_agents(conn, user_id)?);
    }
    let read = prefs.last_read_seq;
    Ok(json!({
        "room_id": room_id,
        "kind": Kind::Dm.as_str(),
        "org_id": state.org_id,
        "peer": peer_of(&profile),
        "last_message": last.as_ref().map(shown_in_list),
        "last_read_seq": person.then_some(read),
        "unread": person.then_some(unread(conn, room_id, &who.user_id, access.since, read)?),
        "writable": peer.present,
        "stopped": access.stopped,
        "max_hops": access.max_hops,
        "settings": person.then(|| prefs.settings()),
        "agents": seats::shown_to(conn, room_id, who)?,
        "agents_of": open.iter().map(|one| &one.user_id).collect::<Vec<_>>(),
        "active_call": org_calls::active(conn, state, who, room_id, access.since)?,
        "last_call": org_calls::last(conn, state, who, room_id, access.since)?,
        "notices": if person {
            notices(conn, room_id, &who.user_id, access.since, &open)?
        } else {
            Vec::new()
        },
        "last_activity_ms": last_activity,
    }))
}

/// Whether the caller's list has the room: once somebody wrote in it or called the other, or where
/// they opened it themselves. That somebody else opened it is not for them to know, nor for a Host
/// that reads all of theirs. A device that began anew lists what happened since.
pub(crate) fn is_shown(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
    access: &RoomAccess,
) -> Result<bool, ApiError> {
    let since = access.since;
    let is_host = who.host_id.is_some();
    let sits = is_host && access.may_write;
    if sits
        || latest(conn, room_id, since)?.is_some()
        || org_calls::last_at(conn, &who.user_id, is_host, room_id, since)?.is_some()
    {
        return Ok(true);
    }
    let opened = Prefs::load(conn, room_id, &who.user_id)?.opened_at;
    Ok(opened.is_some_and(|at| at >= since.ms))
}

/// The rooms of the caller with one other person that they may read now.
pub(crate) fn own(
    conn: &Connection,
    who: &Principal,
) -> Result<Vec<(String, RoomAccess)>, ApiError> {
    let mut stmt =
        conn.prepare_cached("SELECT room_id FROM dm_pairs WHERE ?1 IN (user_a, user_b)")?;
    let ids = stmt.query_map([&who.user_id], |row| row.get(0))?;
    let ids = ids.collect::<Result<Vec<String>, _>>()?;
    let mut own = Vec::new();
    for id in ids {
        if let Some(access) = rooms::entered(conn, who, &id)? {
            own.push((id, access));
        }
    }
    Ok(own)
}

async fn list(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let dms = session.read(&state.db, |conn, who| {
        // The Host of a member lists what its agents were let into.
        let who = if who.host_id.is_some() && !who.is_runner {
            who
        } else {
            Session::require_person(who)?
        };
        let mut dms = Vec::new();
        for (room_id, access) in own(conn, &who)? {
            if is_shown(conn, &who, &room_id, &access)? {
                dms.push(described(conn, &state, &who, &room_id)?);
            }
        }
        dms.sort_by_key(|dm| std::cmp::Reverse(dm["last_activity_ms"].as_i64()));
        Ok(dms)
    })?;
    Ok(Json(json!({ "dms": dms })))
}

#[derive(Debug, Deserialize)]
struct ReadRequest {
    seq: i64,
}

async fn read(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(req): Json<ReadRequest>,
) -> Result<Json<Value>, ApiError> {
    let (answer, moved) = session.write(&state.db, |conn, who| {
        let (who, room) = person_in(conn, who, &room_id)?;
        let before = Prefs::load(conn, &room_id, &who.user_id)?.last_read_seq;
        // It only goes on, and not past what there is.
        let read = req.seq.min(last_seq(conn, &room_id)?).max(before);
        if read > before {
            conn.execute(
                "INSERT INTO room_prefs (room_id, user_id, last_read_seq) VALUES (?1, ?2, ?3)
                 ON CONFLICT (room_id, user_id) DO UPDATE SET last_read_seq = excluded.last_read_seq",
                params![room_id, who.user_id, read],
            )?;
            record_dm_updated(conn, &state.org_id, &room_id, "read", Some(&who.user_id))?;
        }
        let unread = unread(conn, &room_id, &who.user_id, room.since, read)?;
        let answer = json!({"room_id": room_id, "last_read_seq": read, "unread": unread});
        Ok((answer, read > before))
    })?;
    if moved {
        state.org_events.send_replace(());
    }
    Ok(Json(answer))
}

/// Tells `null` from a field that is not there.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    /// `null` ends it now. Left out, it stays.
    #[serde(default, deserialize_with = "present")]
    muted_until: Option<Option<i64>>,
    notify: Option<String>,
    calls: Option<String>,
    transcribe: Option<String>,
}

impl SettingsPatch {
    fn check(&self) -> Result<(), ApiError> {
        let fields: [(&Option<String>, &[&str], &str); 3] = [
            (&self.notify, &["all", "none"], "notify is 'all' or 'none'"),
            (
                &self.calls,
                &["ring", "silent"],
                "calls is 'ring' or 'silent'",
            ),
            (
                &self.transcribe,
                &["default", "ask", "always", "never"],
                "transcribe is 'default', 'ask', 'always' or 'never'",
            ),
        ];
        for (value, allowed, message) in fields {
            if !value
                .as_deref()
                .is_none_or(|value| allowed.contains(&value))
            {
                return Err(ApiError::bad_request("invalid_settings", message));
            }
        }
        if self.muted_until.flatten().is_some_and(|until| until < 0) {
            return Err(ApiError::bad_request(
                "invalid_settings",
                "muted_until is a time in milliseconds, or null",
            ));
        }
        if self.muted_until.is_none() && fields.iter().all(|(value, ..)| value.is_none()) {
            return Err(ApiError::bad_request(
                "empty_patch",
                "name at least one of muted_until, notify, calls and transcribe",
            ));
        }
        Ok(())
    }
}

async fn change_settings(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(patch): Json<SettingsPatch>,
) -> Result<Json<Value>, ApiError> {
    let (settings, errands) = session.write(&state.db, |conn, who| {
        let (who, _) = person_in(conn, who, &room_id)?;
        patch.check()?;
        let agreed = patch.transcribe.is_some();
        let before = Prefs::load(conn, &room_id, &who.user_id)?;
        let after = Prefs {
            muted_until: patch.muted_until.unwrap_or(before.muted_until),
            notify: patch.notify.unwrap_or(before.notify),
            calls: patch.calls.unwrap_or(before.calls),
            transcribe: patch.transcribe.unwrap_or(before.transcribe),
            ..before
        };
        conn.execute(
            "INSERT INTO room_prefs (room_id, user_id, muted_until, notify, calls, transcribe)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (room_id, user_id) DO UPDATE SET muted_until = excluded.muted_until,
                 notify = excluded.notify, calls = excluded.calls,
                 transcribe = excluded.transcribe",
            params![
                room_id,
                who.user_id,
                after.muted_until,
                after.notify,
                after.calls,
                after.transcribe
            ],
        )?;
        let errands = if agreed {
            // An "always" is one to what they had before them just now, and holds for no more.
            let terms = org_calls::current_terms(&state);
            conn.execute(
                "UPDATE room_prefs SET transcribe_text_version = ?3, transcribe_locality = ?4
                 WHERE room_id = ?1 AND user_id = ?2",
                params![
                    room_id,
                    who.user_id,
                    terms.map(|terms| terms.text_version),
                    terms.map(|terms| terms.locality.as_str())
                ],
            )?;
            org_calls::reconsider(conn, &state, &who.user_id)?
        } else {
            org_calls::Errands::default()
        };
        record_dm_updated(
            conn,
            &state.org_id,
            &room_id,
            "settings",
            Some(&who.user_id),
        )?;
        // What people set for themselves is nobody's business, but what an agent does for them is
        // written down.
        if who.by.is_some() {
            let resource = format!("room:{room_id}");
            let said = who.noting(json!({}));
            let actor = Some(who.user_id.as_str());
            record_audit(
                conn,
                actor,
                "room.settings_update",
                &resource,
                "success",
                &said,
            )?;
        }
        Ok((after.settings(), errands))
    })?;
    state.org_events.send_replace(());
    errands.begin(&state);
    Ok(Json(json!({"room_id": room_id, "settings": settings})))
}
