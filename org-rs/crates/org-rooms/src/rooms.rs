//! The rooms themselves: to make one, to list them, to stop and resume one.
use crate::dms;
use crate::files::Files;
use crate::prefs::Prefs;
use crate::reading::Reading;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{patch, post};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::{record_dm_updated, record_room_notice};
use org_core::people::Profile;
use org_core::rooms::{self, last_seq, room_access, Kind, RoomAccess, Since};
use org_core::{now_ms, record_audit, ApiError, AppState, Principal, RoomSseEvent};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/rooms", post(create_room).get(list_rooms))
        .route("/v1/rooms/{id}", patch(change_room))
        .route("/v1/rooms/{id}/stop", post(stop_room))
        .route("/v1/rooms/{id}/resume", post(resume_room))
}

#[derive(Debug, Deserialize)]
struct CreateRoomRequest {
    name: String,
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default)]
    group_slug: Option<String>,
    #[serde(default)]
    member_user_ids: Vec<String>,
    #[serde(default)]
    guest_user_ids: Vec<String>,
    #[serde(default = "default_max_hops")]
    max_hops: i64,
}

fn default_kind() -> String {
    "group".to_string()
}

fn default_max_hops() -> i64 {
    rooms::MAX_HOPS
}

#[derive(Debug, Clone, Serialize)]
struct RoomSummary {
    room_id: String,
    name: String,
    kind: String,
    group_slug: Option<String>,
    max_hops: i64,
    stopped: bool,
    created_at: i64,
    /// The lines in it that are no messages. A direct message has its own in the list of these.
    #[serde(skip_serializing_if = "Option::is_none")]
    notices: Option<Vec<Value>>,
    /// What the caller has set for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<Value>,
    /// What is new in it. Neither of the two where the messages themselves stand beside it.
    #[serde(flatten)]
    reading: Option<Reading>,
}

fn check_max_hops(max_hops: i64) -> Result<(), ApiError> {
    if max_hops < 0 {
        return Err(ApiError::bad_request(
            "invalid_max_hops",
            "max_hops must be non-negative",
        ));
    }
    Ok(())
}

fn validate_room(principal: &Principal, req: &CreateRoomRequest) -> Result<(), ApiError> {
    if principal.is_external_guest() {
        return Err(ApiError::forbidden(
            "guest_forbidden",
            "external guests cannot create rooms",
        ));
    }
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_room",
            "room name must be non-empty",
        ));
    }
    if !matches!(req.kind.as_str(), "group" | "dm") {
        return Err(ApiError::bad_request(
            "invalid_room_kind",
            "kind must be 'group' or 'dm'",
        ));
    }
    check_max_hops(req.max_hops)
}

/// The other person that somebody names who asks for a room between two.
fn only_other<'a>(principal: &Principal, req: &'a CreateRoomRequest) -> Result<&'a str, ApiError> {
    if req.group_slug.is_some() {
        return Err(ApiError::bad_request(
            "dm_group_forbidden",
            "a direct message belongs to no group",
        ));
    }
    if !req.guest_user_ids.is_empty() {
        return Err(ApiError::bad_request(
            "dm_guest_forbidden",
            "a direct message has no guests",
        ));
    }
    let mut others = req
        .member_user_ids
        .iter()
        .filter(|id| **id != principal.user_id);
    match (others.next(), others.next()) {
        (Some(other), None) => Ok(other),
        _ => Err(ApiError::bad_request(
            "dm_needs_two_people",
            "a direct message has exactly one other member",
        )),
    }
}

fn load_summary(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
) -> Result<RoomSummary, ApiError> {
    let mut room = conn
        .prepare_cached(
            "SELECT id, name, kind, group_slug, max_hops, stopped, created_at FROM rooms
             WHERE id = ?1",
        )?
        .query_row([room_id], |row| {
            Ok(RoomSummary {
                room_id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                group_slug: row.get(3)?,
                max_hops: row.get(4)?,
                stopped: row.get(5)?,
                created_at: row.get(6)?,
                notices: None,
                settings: None,
                reading: None,
            })
        })?;
    if room.kind == Kind::Group.as_str() {
        let notices = dms::notices(conn, room_id, &who.user_id, Since::START, &[])?;
        room.notices = Some(notices);
    }
    // Between two people the room has no name of its own. It is called what the other one is.
    if let Some(peer) = rooms::peer(conn, room_id, &who.user_id)? {
        if let Some(profile) = Profile::load(conn, &peer.user_id)? {
            room.name = profile.display_name;
        }
    }
    Ok(room)
}

/// The room as an app shows it in a list.
fn shown(
    conn: &Connection,
    files: &mut Files<'_>,
    who: &Principal,
    room_id: &str,
    access: &RoomAccess,
) -> Result<RoomSummary, ApiError> {
    let mut room = load_summary(conn, who, room_id)?;
    let prefs = Prefs::load(conn, room_id, &who.user_id)?;
    room.settings = Some(prefs.shown_to(conn, who, access)?);
    room.reading = Some(Reading::of(conn, files, who, room_id, access)?);
    Ok(room)
}

async fn create_room(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<CreateRoomRequest>,
) -> Result<(StatusCode, Json<RoomSummary>), ApiError> {
    let (status, room) = session.write(&state.db, |conn, principal| {
        validate_room(&principal, &req)?;
        if req.kind == Kind::Dm.as_str() {
            let other = only_other(&principal, &req)?;
            let person = Session::require_person(principal)?;
            let (room_id, made) = dms::open(conn, &state.org_id, &person, other)?;
            let status = if made {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            let access = room_access(conn, &person, &room_id)?;
            let files = &mut Files::of(conn, &person);
            return Ok((status, shown(conn, files, &person, &room_id, &access)?));
        }
        if let Some(slug) = &req.group_slug {
            if !principal.is_org_admin() && !principal.is_member_of(slug) {
                return Err(ApiError::forbidden(
                    "forbidden_group",
                    "caller must belong to the target group to create a group room",
                ));
            }
        }
        let room = RoomSummary {
            room_id: format!("room_{}", uuid::Uuid::new_v4().simple()),
            name: req.name,
            kind: req.kind,
            group_slug: req.group_slug,
            max_hops: req.max_hops,
            stopped: false,
            created_at: now_ms(),
            notices: Some(Vec::new()),
            settings: Some(Prefs::default().settings(Kind::Group)),
            reading: Some(Reading::begun(&principal)),
        };
        conn.execute(
            "INSERT INTO rooms (id, name, kind, group_slug, max_hops, stopped, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)",
            params![
                room.room_id,
                room.name,
                room.kind,
                room.group_slug,
                room.max_hops,
                principal.user_id,
                room.created_at
            ],
        )?;

        if !principal.is_runner {
            conn.execute(
                "INSERT OR IGNORE INTO room_members (room_id, user_id, is_guest)
                 VALUES (?1, ?2, 0)",
                params![room.room_id, principal.user_id],
            )?;
        }

        // Filter each supplied user in the insert itself. A missing or
        // inactive recipient aborts the entire room, including earlier adds.
        let mut add = conn.prepare_cached(
            "INSERT INTO room_members (room_id, user_id, is_guest)
             SELECT ?1, id, ?3 FROM users WHERE id = ?2 AND active = 1
             ON CONFLICT(room_id, user_id) DO UPDATE SET is_guest = excluded.is_guest",
        )?;
        for (ids, guest) in [(&req.member_user_ids, false), (&req.guest_user_ids, true)] {
            for uid in ids {
                if add.execute(params![room.room_id, uid, guest])? == 0 {
                    return Err(ApiError::bad_request(
                        "invalid_room_member",
                        "room members and guests must be active users",
                    ));
                }
            }
        }

        // What a room is called is for those in it, and the log of actions is read by others.
        record_audit(
            conn,
            Some(&principal.user_id),
            "room.create",
            &format!("room:{}", room.room_id),
            "allowed",
            &principal.noting(json!({
                "room_id": room.room_id,
                "kind": room.kind,
                "group_slug": room.group_slug,
                "max_hops": room.max_hops,
            })),
        )?;
        let at = room.created_at;
        record_room_notice(conn, &state.org_id, &room.room_id, "created", None, at, None)?;
        Ok((StatusCode::CREATED, room))
    })?;
    state.org_events.send_replace(());
    Ok((status, Json(room)))
}

/// The IDs of all rooms there are, from the oldest on.
pub fn all(conn: &Connection) -> Result<Vec<String>, ApiError> {
    let mut stmt = conn.prepare_cached("SELECT id FROM rooms ORDER BY created_at, rowid")?;
    let ids = stmt.query_map([], |row| row.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

/// What somebody may do in a room that is in their list.
fn in_list(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
) -> Result<Option<RoomAccess>, ApiError> {
    let Some(access) = rooms::entered(conn, who, room_id)? else {
        return Ok(None);
    };
    if access.kind == Kind::Dm && !dms::is_shown(conn, who, room_id, &access)? {
        return Ok(None);
    }
    Ok(Some(access))
}

/// A room that is in the list of the reader, and from when on they see it. For an answer that has
/// its messages beside it.
pub fn listed(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
) -> Result<Option<(Value, Since)>, ApiError> {
    let Some(access) = in_list(conn, who, room_id)? else {
        return Ok(None);
    };
    let room = serde_json::to_value(load_summary(conn, who, room_id)?)?;
    Ok(Some((room, access.since)))
}

async fn list_rooms(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Value>, ApiError> {
    let rooms = session.read(&state.db, |conn, who| {
        let files = &mut Files::of(conn, &who);
        let mut rooms = Vec::new();
        for id in all(conn)? {
            if let Some(access) = in_list(conn, &who, &id)? {
                rooms.push(shown(conn, files, &who, &id, &access)?);
            }
        }
        Ok(rooms)
    })?;
    Ok(Json(json!({ "rooms": rooms })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoomPatch {
    max_hops: i64,
}

/// How often agents answer each other before a person has to say something. Whoever is in the room
/// decides that, as they may stop it, and everybody in it sees who did.
async fn change_room(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(RoomPatch { max_hops }): Json<RoomPatch>,
) -> Result<Json<RoomSummary>, ApiError> {
    check_max_hops(max_hops)?;
    let room = session.write(&state.db, |conn, principal| {
        let access = room_access(conn, &principal, &room_id)?;
        // For how long agents go on by themselves is for a person to say.
        let who = match access.kind {
            Kind::Dm => Session::require_person(principal)?,
            Kind::Group => Session::require_app(principal)?,
        };
        if access.max_hops != max_hops {
            set_max_hops(conn, &who, &room_id, max_hops)?;
            match access.kind {
                Kind::Dm => record_dm_updated(conn, &state.org_id, &room_id, "max_hops", None)?,
                Kind::Group => {
                    let (org, at) = (&state.org_id, now_ms());
                    record_room_notice(conn, org, &room_id, "max_hops", None, at, None)?;
                }
            }
        }
        shown(conn, &mut Files::of(conn, &who), &who, &room_id, &access)
    })?;
    state.org_events.send_replace(());
    Ok(Json(room))
}

fn set_max_hops(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
    max_hops: i64,
) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE rooms SET max_hops = ?2 WHERE id = ?1",
        params![room_id, max_hops],
    )?;
    let by_agent = who.by.as_ref().map(|by| &by.name);
    let said = json!({"by_agent": by_agent, "max_hops": max_hops});
    let line = ("max_hops", now_ms());
    dms::add_line(conn, room_id, &who.user_id, line, &said)?;
    record_audit(
        conn,
        Some(&who.user_id),
        "room.max_hops",
        &format!("room:{room_id}"),
        "allowed",
        &who.noting(json!({"room_id": room_id, "max_hops": max_hops})),
    )?;
    Ok(())
}

async fn stop_room(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    stop_or_resume(&state, &session, &room_id, true)
}

async fn resume_room(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    stop_or_resume(&state, &session, &room_id, false)
}

/// Stops the agents in a room or lets them go on, and says so to those who listen there.
fn stop_or_resume(
    state: &AppState,
    session: &Session,
    room_id: &str,
    stopped: bool,
) -> Result<Json<Value>, ApiError> {
    let now = now_ms();
    let (seq, by) = session.write(&state.db, |conn, principal| {
        let access = room_access(conn, &principal, room_id)?;
        let principal = match access.kind {
            _ if stopped => {
                access.require_write()?;
                principal
            }
            // An agent that was stopped does not let itself go on.
            Kind::Dm => Session::require_person(principal)?,
            Kind::Group => principal,
        };
        set_stopped(conn, state, &principal, room_id, stopped, now)?;
        Ok((last_seq(conn, room_id)?, principal.user_id))
    })?;
    let event_type = match stopped {
        true => "room-stopped",
        false => "room-resumed",
    };
    state.room_events.publish(
        room_id,
        RoomSseEvent {
            event_type: event_type.to_string(),
            id: seq.to_string(),
            data: json!({
                "room_id": room_id,
                "stopped": stopped,
                "stopped_by": by,
                "ts_ms": now,
            }),
        },
    );
    state.org_events.send_replace(());

    Ok(Json(json!({
        "ok": true,
        "room_id": room_id,
        "stopped": stopped,
    })))
}

fn set_stopped(
    conn: &Connection,
    state: &AppState,
    who: &Principal,
    room_id: &str,
    stopped: bool,
    at_ms: i64,
) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE rooms SET stopped = ?2 WHERE id = ?1",
        params![room_id, stopped],
    )?;
    let (action, notice) = if stopped {
        ("room.stop", "stopped")
    } else {
        ("room.resume", "resumed")
    };
    record_audit(
        conn,
        Some(&who.user_id),
        action,
        &format!("room:{room_id}"),
        "allowed",
        &who.noting(json!({ "room_id": room_id, "stopped": stopped })),
    )?;
    record_room_notice(conn, &state.org_id, room_id, notice, None, at_ms, None)
}
