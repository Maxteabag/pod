//! The agents in a direct message. Only a person lets one in, in an app of their own: the server
//! cannot tell what a Host's owner clicked from what one of its agents did, so a Host can only ask.
use crate::dms::{dm_required, person_in};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::record_dm_updated;
use org_core::people::chosen_name;
use org_core::rooms::{self, last_seq, room_access, Kind, RoomAccess};
use org_core::{now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/rooms/{id}/agents", get(list).post(invite))
        .route("/v1/rooms/{id}/agents/request", post(request_route))
        .route("/v1/rooms/{id}/agents/{seat}/answer", post(answer))
        .route("/v1/rooms/{id}/agents/{seat}", delete(remove))
}

/// A place for an agent in a direct message.
#[derive(Debug, Clone)]
pub(crate) struct Seat {
    id: String,
    room_id: String,
    owner_user_id: String,
    owner_display_name: String,
    host_id: String,
    host_managed: bool,
    agent_name: String,
    history: String,
    from_seq: i64,
    state: String,
    created_at: i64,
    removed_at: Option<i64>,
    removed_by: Option<String>,
}

/// The columns of a [`Seat`], of `room_agents s`.
const COLUMNS: &str = "s.id, s.room_id, s.owner_user_id,
    (SELECT display_name FROM users WHERE id = s.owner_user_id), s.host_id,
    EXISTS (SELECT 1 FROM managed_hosts WHERE id = s.host_id), s.agent_name, s.history,
    s.from_seq, s.state, s.created_at, s.removed_at, s.removed_by";

impl Seat {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            room_id: row.get(1)?,
            owner_user_id: row.get(2)?,
            owner_display_name: row.get(3)?,
            host_id: row.get(4)?,
            host_managed: row.get(5)?,
            agent_name: row.get(6)?,
            history: row.get(7)?,
            from_seq: row.get(8)?,
            state: row.get(9)?,
            created_at: row.get(10)?,
            removed_at: row.get(11)?,
            removed_by: row.get(12)?,
        })
    }

    fn load(conn: &Connection, room_id: &str, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!("SELECT {COLUMNS} FROM room_agents s WHERE s.id = ?1 AND s.room_id = ?2");
        let mut stmt = conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([id, room_id], Self::from_row).optional()?)
    }

    /// The seat in this room of an agent that sits there or has asked to.
    fn current(
        conn: &Connection,
        room_id: &str,
        host_id: &str,
        agent: &str,
    ) -> Result<Option<Self>, ApiError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM room_agents s
             WHERE s.room_id = ?1 AND s.host_id = ?2 AND s.agent_name = ?3
               AND s.state IN ('active', 'requested') ORDER BY s.state LIMIT 1"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let found = stmt.query_row([room_id, host_id, agent], Self::from_row);
        Ok(found.optional()?)
    }

    pub(crate) fn is_requested(&self) -> bool {
        self.state == "requested"
    }

    fn is_active(&self) -> bool {
        self.state == "active"
    }

    pub(crate) fn described(&self) -> Value {
        json!({
            "seat_id": self.id,
            "room_id": self.room_id,
            "owner_user_id": self.owner_user_id,
            "owner_display_name": self.owner_display_name,
            "host_id": self.host_id,
            "host_managed": self.host_managed,
            "agent_name": self.agent_name,
            "history": self.history,
            "from_seq": self.from_seq,
            "state": self.state,
            "created_at": self.created_at,
            "removed_at": self.removed_at,
            "removed_by": self.removed_by,
        })
    }

    /// Writes down what happened to the seat, without who the agent is or what it may read.
    fn log(&self, conn: &Connection, who: &Principal, action: &str) -> Result<(), ApiError> {
        record_audit(
            conn,
            Some(&who.user_id),
            action,
            &format!("room:{}", self.room_id),
            "success",
            &json!({"seat_id": self.id, "host_id": self.host_id, "state": self.state}),
        )?;
        Ok(())
    }
}

fn not_found() -> ApiError {
    ApiError::not_found("seat_not_found", "no such agent in this room")
}

fn host_not_found() -> ApiError {
    ApiError::not_found("host_not_found", "you have no such Host")
}

fn agent_name(raw: &str) -> Result<String, ApiError> {
    chosen_name(raw).map_err(|_| {
        ApiError::bad_request(
            "invalid_agent_name",
            "the name of an agent has 1 to 80 visible characters",
        )
    })
}

/// Whether this Host is the member's own and signed in. That of a group is not: others run it too.
fn is_own_host(conn: &Connection, user_id: &str, host_id: &str) -> Result<bool, ApiError> {
    let own = conn
        .prepare_cached(
            "SELECT 1 FROM tokens WHERE kind = 'host' AND host_id = ?1 AND user_id = ?2
             AND revoked = 0 AND expires_at > ?3 AND NOT EXISTS
                 (SELECT 1 FROM managed_hosts m WHERE m.id = ?1
                  AND (m.disabled != 0 OR m.user_id IS NOT ?2))",
        )?
        .exists(params![host_id, user_id, now_ms()])?;
    Ok(own)
}

/// Refuses whoever is not a Host that its member runs for themselves.
pub(crate) fn own_host(conn: &Connection, who: &Principal) -> Result<String, ApiError> {
    if let Some(host) = who.host_id.as_ref().filter(|_| !who.is_runner) {
        if is_own_host(conn, &who.user_id, host)? {
            return Ok(host.clone());
        }
    }
    Err(ApiError::forbidden(
        "host_required",
        "only a member's own Host asks for its agents",
    ))
}

/// Whether this agent of the Host sits in the room.
pub(crate) fn sits(
    conn: &Connection,
    room_id: &str,
    host_id: &str,
    owner_user_id: &str,
    agent: &str,
) -> Result<bool, ApiError> {
    let sits = conn
        .prepare_cached(
            "SELECT 1 FROM room_agents WHERE room_id = ?1 AND host_id = ?2
             AND owner_user_id = ?3 AND agent_name = ?4 AND state = 'active'",
        )?
        .exists([room_id, host_id, owner_user_id, agent])?;
    Ok(sits)
}

/// The agents that the caller sees in the room: those that sit there and whose Host is still
/// signed in, and to a person their own that ask to be let in.
pub(crate) fn shown_to(
    conn: &Connection,
    room_id: &str,
    who: &Principal,
) -> Result<Vec<Value>, ApiError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM room_agents s
         WHERE s.room_id = ?1
           AND (s.state = 'active' OR (s.state = 'requested' AND s.owner_user_id = ?2 AND ?3))
           AND EXISTS (SELECT 1 FROM tokens t WHERE t.kind = 'host' AND t.host_id = s.host_id
                       AND t.user_id = s.owner_user_id AND t.revoked = 0 AND t.expires_at > ?4)
         ORDER BY s.created_at, s.rowid"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let seats = stmt.query_map(
        params![room_id, who.user_id, who.host_id.is_none(), now_ms()],
        Seat::from_row,
    )?;
    let seats = seats.collect::<Result<Vec<_>, _>>()?;
    Ok(seats.iter().map(Seat::described).collect())
}

async fn list(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let agents = session.read(&state.db, |conn, who| {
        if room_access(conn, &who, &room_id)?.kind != Kind::Dm {
            return Err(dm_required());
        }
        shown_to(conn, &room_id, &who)
    })?;
    Ok(Json(json!({ "agents": agents })))
}

/// From when on an agent reads the room. With `all` it reads what the device reads that lets it
/// in, which on one that began anew is less than everything.
struct Start {
    history: &'static str,
    seq: i64,
    ms: i64,
}

impl Start {
    fn chosen(
        conn: &Connection,
        room_id: &str,
        room: &RoomAccess,
        history: Option<&str>,
    ) -> Result<Self, ApiError> {
        match history {
            None | Some("new") => Ok(Self {
                history: "new",
                seq: last_seq(conn, room_id)?,
                ms: now_ms(),
            }),
            Some("all") => {
                let older = conn
                    .prepare_cached(
                        "SELECT coalesce(max(seq), 0) FROM room_messages
                         WHERE room_id = ?1 AND ts_ms < ?2",
                    )?
                    .query_row(params![room_id, room.since.ms], |row| row.get(0))?;
                Ok(Self {
                    history: "all",
                    seq: older,
                    ms: room.since.ms,
                })
            }
            Some(_) => Err(ApiError::bad_request(
                "invalid_history",
                "history is 'new' or 'all'",
            )),
        }
    }
}

/// Lets the agent of a request in.
fn activate(conn: &Connection, seat_id: &str, start: &Start) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE room_agents SET state = 'active', history = ?2, from_seq = ?3, from_ms = ?4
         WHERE id = ?1",
        params![seat_id, start.history, start.seq, start.ms],
    )?;
    Ok(())
}

fn insert(
    conn: &Connection,
    room_id: &str,
    owner: &str,
    host_id: &str,
    agent: &str,
    state: &str,
    start: &Start,
) -> Result<String, ApiError> {
    let id = format!("seat_{}", uuid::Uuid::new_v4().simple());
    conn.execute(
        "INSERT INTO room_agents (id, room_id, owner_user_id, host_id, agent_name, history,
                                  from_seq, from_ms, state, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            id,
            room_id,
            owner,
            host_id,
            agent,
            start.history,
            start.seq,
            start.ms,
            state,
            now_ms()
        ],
    )?;
    Ok(id)
}

#[derive(Debug, Deserialize)]
struct InviteRequest {
    host_id: String,
    agent_name: String,
    history: Option<String>,
}

async fn invite(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(req): Json<InviteRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (status, seat) = session.write(&state.db, |conn, who| {
        let (who, room) = person_in(conn, who, &room_id)?;
        let agent = agent_name(&req.agent_name)?;
        let start = Start::chosen(conn, &room_id, &room, req.history.as_deref())?;
        rooms::require_open(conn, &room_id, &who.user_id)?;
        if !is_own_host(conn, &who.user_id, &req.host_id)? {
            return Err(host_not_found());
        }
        let id = match Seat::current(conn, &room_id, &req.host_id, &agent)? {
            Some(seat) if seat.is_active() => return Ok((StatusCode::OK, seat)),
            // It had asked already. This is the answer.
            Some(seat) => {
                activate(conn, &seat.id, &start)?;
                seat.id
            }
            None => insert(
                conn,
                &room_id,
                &who.user_id,
                &req.host_id,
                &agent,
                "active",
                &start,
            )?,
        };
        let seat = Seat::load(conn, &room_id, &id)?.ok_or_else(not_found)?;
        seat.log(conn, &who, "room.agent_invite")?;
        record_dm_updated(conn, &state.org_id, &room_id, "agents", None)?;
        Ok((StatusCode::CREATED, seat))
    })?;
    state.org_events.send_replace(());
    Ok((status, Json(seat.described())))
}

/// Asks the owner of the Host to let its agent in. Asking again changes nothing.
pub(crate) fn request(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    room_id: &str,
    agent: &str,
) -> Result<Seat, ApiError> {
    let host = own_host(conn, who)?;
    let agent = agent_name(agent)?;
    if let Some(seat) = Seat::current(conn, room_id, &host, &agent)? {
        return Ok(seat);
    }
    // Where it would begin is settled when it is let in.
    let start = Start {
        history: "new",
        seq: last_seq(conn, room_id)?,
        ms: now_ms(),
    };
    let id = insert(
        conn,
        room_id,
        &who.user_id,
        &host,
        &agent,
        "requested",
        &start,
    )?;
    let seat = Seat::load(conn, room_id, &id)?.ok_or_else(not_found)?;
    seat.log(conn, who, "room.agent_request")?;
    record_dm_updated(conn, org_id, room_id, "agents", Some(&who.user_id))?;
    Ok(seat)
}

#[derive(Debug, Deserialize)]
struct SeatRequest {
    agent_name: String,
}

async fn request_route(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(req): Json<SeatRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let seat = session.write(&state.db, |conn, who| {
        let kind = rooms::kind_of(conn, &room_id)?.ok_or_else(rooms::not_found)?;
        if kind != Kind::Dm {
            room_access(conn, &who, &room_id)?;
            return Err(dm_required());
        }
        // Nothing lets a Host in yet that asks. It is enough that its owner is one of the two.
        let owner_is_in = who.host_id.is_some()
            && !who.is_runner
            && conn
                .prepare_cached("SELECT 1 FROM room_members WHERE room_id = ?1 AND user_id = ?2")?
                .exists([&room_id, &who.user_id])?;
        if !owner_is_in {
            room_access(conn, &who, &room_id)?;
        }
        rooms::require_open(conn, &room_id, &who.user_id)?;
        request(conn, &state.org_id, &who, &room_id, &req.agent_name)
    })?;
    state.org_events.send_replace(());
    let status = if seat.is_requested() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(seat.described())))
}

#[derive(Debug, Deserialize)]
struct Answer {
    answer: String,
    history: Option<String>,
}

async fn answer(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
    Json(req): Json<Answer>,
) -> Result<Json<Value>, ApiError> {
    let seat = session.write(&state.db, |conn, who| {
        let (who, room) = person_in(conn, who, &room_id)?;
        let own = |seat: &Seat| seat.owner_user_id == who.user_id;
        let seat = Seat::load(conn, &room_id, &seat_id)?.filter(own);
        let seat = seat.ok_or_else(not_found)?;
        let yes = match req.answer.as_str() {
            "yes" => true,
            "no" => false,
            _ => {
                return Err(ApiError::bad_request(
                    "invalid_answer",
                    "answer is 'yes' or 'no'",
                ))
            }
        };
        if !seat.is_requested() {
            return Err(ApiError::conflict(
                "seat_answered",
                "this request has been answered",
            ));
        }
        if yes {
            let start = Start::chosen(conn, &room_id, &room, req.history.as_deref())?;
            rooms::require_open(conn, &room_id, &who.user_id)?;
            if !is_own_host(conn, &who.user_id, &seat.host_id)? {
                return Err(host_not_found());
            }
            activate(conn, &seat.id, &start)?;
        } else {
            conn.execute(
                "UPDATE room_agents SET state = 'declined' WHERE id = ?1",
                [&seat.id],
            )?;
        }
        let seat = Seat::load(conn, &room_id, &seat.id)?.ok_or_else(not_found)?;
        seat.log(conn, &who, "room.agent_answer")?;
        // The other one hears of an agent that comes in, and not of one that does not.
        let audience = (!yes).then_some(who.user_id.as_str());
        record_dm_updated(conn, &state.org_id, &room_id, "agents", audience)?;
        Ok(seat)
    })?;
    state.org_events.send_replace(());
    Ok(Json(seat.described()))
}

/// Either of the two sends an agent away, and so does the Host that it is of.
async fn remove(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let seat = session.write(&state.db, |conn, who| {
        if room_access(conn, &who, &room_id)?.kind != Kind::Dm {
            return Err(dm_required());
        }
        let own = |seat: &Seat| match &who.host_id {
            Some(host) => seat.host_id == *host && seat.owner_user_id == who.user_id,
            None => seat.owner_user_id == who.user_id,
        };
        // Of a request nobody knows but its owner.
        let seen = |seat: &Seat| own(seat) || (who.host_id.is_none() && !seat.is_requested());
        let seat = Seat::load(conn, &room_id, &seat_id)?.filter(seen);
        let seat = seat.ok_or_else(not_found)?;
        if !seat.is_active() && !seat.is_requested() {
            return Ok(seat);
        }
        let who = match who.host_id {
            Some(_) => who,
            None => Session::require_person(who)?,
        };
        conn.execute(
            "UPDATE room_agents SET state = 'removed', removed_at = ?2, removed_by = ?3
             WHERE id = ?1",
            params![seat.id, now_ms(), who.user_id],
        )?;
        let audience = seat.is_requested().then_some(who.user_id.as_str());
        let seat = Seat::load(conn, &room_id, &seat.id)?.ok_or_else(not_found)?;
        seat.log(conn, &who, "room.agent_remove")?;
        record_dm_updated(conn, &state.org_id, &room_id, "agents", audience)?;
        Ok(seat)
    })?;
    state.org_events.send_replace(());
    Ok(Json(seat.described()))
}
