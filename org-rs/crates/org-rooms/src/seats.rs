//! The agents in a direct message. A person lets one in, in an app of their own or by an agent to
//! whom they leave that. The server cannot tell what a Host's owner clicked from what one of its
//! agents did, so a Host that says nothing of an agent can only ask.
use crate::dms;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::{record_dm_updated, Passing};
use org_core::people::agent_name;
use org_core::rooms::{self, dm_required, last_seq, person_in, room_access, Kind, RoomAccess};
use org_core::settings::SEAT;
use org_core::{acts, hosts, now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/rooms/{id}/agents", get(list).post(invite))
        .route("/v1/rooms/{id}/agents/request", post(request_route))
        .route("/v1/rooms/{id}/agents/{seat}/answer", post(answer))
        .route("/v1/rooms/{id}/agents/{seat}/working", post(working))
        .route("/v1/rooms/{id}/agents/{seat}/move", post(move_to))
        .route("/v1/rooms/{id}/agents/{seat}", get(look).delete(remove))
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
    from_ms: i64,
    state: String,
    created_at: i64,
    joined_at: Option<i64>,
    /// Since when the agent is on its way to this Host. `None`: it is there.
    moving_since: Option<i64>,
    removed_at: Option<i64>,
    removed_by: Option<String>,
}

/// The columns of a [`Seat`], of `room_agents s`.
const COLUMNS: &str = "s.id, s.room_id, s.owner_user_id,
    (SELECT display_name FROM users WHERE id = s.owner_user_id), s.host_id,
    EXISTS (SELECT 1 FROM managed_hosts WHERE id = s.host_id), s.agent_name, s.history,
    s.from_seq, s.from_ms, s.state, s.created_at, s.joined_at, s.moving_since, s.removed_at,
    s.removed_by";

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
            from_ms: row.get(9)?,
            state: row.get(10)?,
            created_at: row.get(11)?,
            joined_at: row.get(12)?,
            moving_since: row.get(13)?,
            removed_at: row.get(14)?,
            removed_by: row.get(15)?,
        })
    }

    fn load(conn: &Connection, room_id: &str, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!("SELECT {COLUMNS} FROM room_agents s WHERE s.id = ?1 AND s.room_id = ?2");
        let mut stmt = conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([id, room_id], Self::from_row).optional()?)
    }

    /// The seat that the agent asked for when it went on elsewhere and this one ended.
    fn asked_instead(conn: &Connection, room_id: &str, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM room_agents s
             WHERE s.id = (SELECT moved_to FROM room_agents WHERE id = ?1) AND s.room_id = ?2"
        );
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

    /// Whether this agent asked to sit in the room the last time, and had no yes.
    fn asked_in_vain(
        conn: &Connection,
        room_id: &str,
        host_id: &str,
        agent: &str,
    ) -> Result<bool, ApiError> {
        let last: Option<bool> = conn
            .prepare_cached(
                "SELECT joined_at IS NULL FROM room_agents
                 WHERE room_id = ?1 AND host_id = ?2 AND agent_name = ?3
                 ORDER BY rowid DESC LIMIT 1",
            )?
            .query_row([room_id, host_id, agent], |row| row.get(0))
            .optional()?;
        Ok(last == Some(true))
    }

    /// Whether the Host that asks had this seat before the one that has it now.
    fn was_of(conn: &Connection, id: &str, who: &Principal) -> Result<bool, ApiError> {
        let had = conn
            .prepare_cached("SELECT 1 FROM room_agents_before WHERE seat_id = ?1 AND host_id = ?2")?
            .exists(params![id, who.host_id])?;
        Ok(had)
    }

    pub(crate) fn is_requested(&self) -> bool {
        self.state == "requested"
    }

    fn is_active(&self) -> bool {
        self.state == "active"
    }

    fn is_over(&self) -> bool {
        !self.is_active() && !self.is_requested()
    }

    /// Whether whoever asks is the Host of this agent.
    fn is_of(&self, who: &Principal) -> bool {
        who.host_id.as_ref() == Some(&self.host_id)
            && !who.is_runner
            && self.owner_user_id == who.user_id
    }

    /// What its Host learns of a seat that is over: that it is, and not who ended it or when.
    fn for_its_host(self) -> Self {
        Self {
            removed_at: None,
            removed_by: None,
            ..self
        }
    }

    /// Who hears of a change. Of a request nobody knows but its owner.
    fn audience(&self) -> Option<&str> {
        self.is_requested().then_some(&*self.owner_user_id)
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
            "from_ms": self.from_ms,
            "state": self.state,
            "created_at": self.created_at,
            "joined_at": self.joined_at,
            "moving_since": self.moving_since,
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
            &who.noting(json!({"seat_id": self.id, "host_id": self.host_id, "state": self.state})),
        )?;
        Ok(())
    }
}

fn not_found() -> ApiError {
    ApiError::not_found("seat_not_found", "no such agent in this room")
}

/// Refuses whoever is not a Host that its member runs for themselves.
pub(crate) fn own_host(conn: &Connection, who: &Principal) -> Result<String, ApiError> {
    if let Some(host) = who.host_id.as_ref().filter(|_| !who.is_runner) {
        if hosts::is_own(conn, &who.user_id, host)? {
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

/// How much of a room an agent is to read: all of it, unless somebody says that less will do.
#[derive(Clone, Copy)]
enum History {
    All,
    New,
}

impl History {
    fn parse(history: &str) -> Result<Self, ApiError> {
        match history {
            "all" => Ok(Self::All),
            "new" => Ok(Self::New),
            _ => Err(ApiError::bad_request(
                "invalid_history",
                "history is 'new' or 'all'",
            )),
        }
    }

    fn named(history: Option<&str>) -> Result<Option<Self>, ApiError> {
        history.map(Self::parse).transpose()
    }

    /// What whoever lets the agent in says. Without a word about it the agent gets what it asked
    /// for, if it did.
    fn chosen(says: Option<Self>, asked: Option<&Seat>) -> Result<Self, ApiError> {
        match (says, asked) {
            (Some(history), _) => Ok(history),
            (None, Some(seat)) => Self::parse(&seat.history),
            (None, None) => Ok(Self::All),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::New => "new",
        }
    }
}

/// From when on an agent reads the room.
struct Start {
    history: History,
    seq: i64,
    ms: i64,
}

impl Start {
    /// From now on.
    fn now(conn: &Connection, room_id: &str, history: History) -> Result<Self, ApiError> {
        Ok(Self {
            history,
            seq: last_seq(conn, room_id)?,
            ms: now_ms(),
        })
    }

    /// All of it is what the device reads that lets the agent in, which on one that began anew is
    /// less than everything.
    fn of(
        conn: &Connection,
        room_id: &str,
        room: &RoomAccess,
        history: History,
    ) -> Result<Self, ApiError> {
        if matches!(history, History::New) {
            return Self::now(conn, room_id, history);
        }
        let older = conn
            .prepare_cached(
                "SELECT coalesce(max(seq), 0) FROM room_messages
                 WHERE room_id = ?1 AND ts_ms < ?2",
            )?
            .query_row(params![room_id, room.since.ms], |row| row.get(0))?;
        Ok(Self {
            history,
            seq: older,
            ms: room.since.ms,
        })
    }
}

/// Lets the agent of a request in.
fn activate(conn: &Connection, seat_id: &str, start: &Start) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE room_agents SET state = 'active', history = ?2, from_seq = ?3, from_ms = ?4,
                                joined_at = ?5
         WHERE id = ?1",
        params![
            seat_id,
            start.history.as_str(),
            start.seq,
            start.ms,
            now_ms()
        ],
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
                                  from_seq, from_ms, state, created_at, joined_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, iif(?9 = 'active', ?10, NULL))",
        params![
            id,
            room_id,
            owner,
            host_id,
            agent,
            start.history.as_str(),
            start.seq,
            start.ms,
            state,
            now_ms()
        ],
    )?;
    Ok(id)
}

fn end(conn: &Connection, seat_id: &str, by: &str) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE room_agents SET state = 'removed', removed_at = ?2, removed_by = ?3 WHERE id = ?1",
        params![seat_id, now_ms(), by],
    )?;
    Ok(())
}

/// Whoever decides about the agents in this room: one of the two in an app of theirs, or an agent of
/// one to whom they leave it.
fn decides(
    conn: &Connection,
    who: Principal,
    room_id: &str,
) -> Result<(Principal, RoomAccess), ApiError> {
    let owner = acts::owner(conn, &who, &SEAT)?;
    person_in(conn, owner.unwrap_or(who), room_id)
}

/// Lets the agent of this Host in, and says whether it was not there before.
pub(crate) fn let_in(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    room_id: &str,
    room: &RoomAccess,
    (host_id, agent, history): (&str, &str, Option<&str>),
) -> Result<(bool, Seat), ApiError> {
    let agent = agent_name(agent)?;
    let says = History::named(history)?;
    rooms::require_open(conn, room_id, &who.user_id)?;
    if !hosts::is_own(conn, &who.user_id, host_id)? {
        return Err(hosts::not_found());
    }
    let current = Seat::current(conn, room_id, host_id, &agent)?;
    let history = History::chosen(says, current.as_ref())?;
    let start = Start::of(conn, room_id, room, history)?;
    let id = match current {
        Some(seat) if seat.is_active() => return Ok((false, seat)),
        // It had asked already. This is the answer.
        Some(seat) => {
            acts::only_if_asked(conn, who, &SEAT)?;
            activate(conn, &seat.id, &start)?;
            seat.id
        }
        None => {
            // Its owner said no to it, or it took back what it asked for.
            if Seat::asked_in_vain(conn, room_id, host_id, &agent)? {
                acts::only_if_asked(conn, who, &SEAT)?;
            }
            let owner = &who.user_id;
            insert(conn, room_id, owner, host_id, &agent, "active", &start)?
        }
    };
    let seat = Seat::load(conn, room_id, &id)?.ok_or_else(not_found)?;
    seat.log(conn, who, "room.agent_invite")?;
    record_dm_updated(conn, org_id, room_id, "agents", None)?;
    Ok((true, seat))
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
    let (is_new, seat) = session.write(&state.db, |conn, who| {
        let (who, room) = decides(conn, who, &room_id)?;
        let agent = (&*req.host_id, &*req.agent_name, req.history.as_deref());
        let_in(conn, &state.org_id, &who, &room_id, &room, agent)
    })?;
    let status = match is_new {
        true => StatusCode::CREATED,
        false => StatusCode::OK,
    };
    state.org_events.send_replace(());
    Ok((status, Json(seat.described())))
}

/// Asks the owner of the Host to let its agent in. Asking again changes nothing, unless the agent
/// wants to read something else now and has no answer yet.
pub(crate) fn request(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    room_id: &str,
    agent: &str,
    history: Option<&str>,
) -> Result<Seat, ApiError> {
    let host = own_host(conn, who)?;
    let agent = agent_name(agent)?;
    let wants = History::named(history)?;
    let id = match Seat::current(conn, room_id, &host, &agent)? {
        Some(seat) => match wants {
            Some(wants) if seat.is_requested() && wants.as_str() != seat.history => {
                conn.execute(
                    "UPDATE room_agents SET history = ?2 WHERE id = ?1",
                    [&seat.id, wants.as_str()],
                )?;
                seat.id
            }
            _ => return Ok(seat),
        },
        // Where it begins is settled when it is let in.
        None => insert(
            conn,
            room_id,
            &who.user_id,
            &host,
            &agent,
            "requested",
            &Start::now(conn, room_id, wants.unwrap_or(History::All))?,
        )?,
    };
    let seat = Seat::load(conn, room_id, &id)?.ok_or_else(not_found)?;
    seat.log(conn, who, "room.agent_request")?;
    record_dm_updated(conn, org_id, room_id, "agents", Some(&who.user_id))?;
    Ok(seat)
}

#[derive(Debug, Deserialize)]
struct SeatRequest {
    agent_name: String,
    /// What it wants to read.
    history: Option<String>,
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
        let wants = req.history.as_deref();
        request(conn, &state.org_id, &who, &room_id, &req.agent_name, wants)
    })?;
    state.org_events.send_replace(());
    let status = if seat.is_requested() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(seat.described())))
}

/// Says to the Host of an agent what became of its request: a yes, a no, or that it is gone. Nothing
/// may have let that Host in, so it is told no more than this, and everybody else has the list.
async fn look(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let seat = session.read(&state.db, |conn, who| {
        rooms::kind_of(conn, &room_id)?.ok_or_else(rooms::not_found)?;
        let seat = Seat::load(conn, &room_id, &seat_id)?;
        seat.filter(|seat| seat.is_of(&who)).ok_or_else(not_found)
    })?;
    Ok(Json(json!({
        "seat_id": seat.id,
        "room_id": seat.room_id,
        "agent_name": seat.agent_name,
        "state": seat.state,
    })))
}

#[derive(Debug, Deserialize)]
struct Answer {
    answer: String,
    history: Option<String>,
    /// The Host that stood in the question.
    host_id: Option<String>,
}

async fn answer(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
    Json(req): Json<Answer>,
) -> Result<Json<Value>, ApiError> {
    let seat = session.write(&state.db, |conn, who| {
        let (who, room) = decides(conn, who, &room_id)?;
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
            acts::only_if_asked(conn, &who, &SEAT)?;
            // An agent may go on from another one while its owner looks at the question.
            let shown = req.host_id.as_deref();
            if shown.is_some_and(|shown| shown != seat.host_id) {
                return Err(ApiError::conflict(
                    "seat_moved",
                    "this agent asks from another Host by now",
                ));
            }
            let says = History::named(req.history.as_deref())?;
            let history = History::chosen(says, Some(&seat))?;
            let start = Start::of(conn, &room_id, &room, history)?;
            rooms::require_open(conn, &room_id, &who.user_id)?;
            if !hosts::is_own(conn, &who.user_id, &seat.host_id)? {
                return Err(hosts::not_found());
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

#[derive(Debug, Deserialize)]
struct Work {
    working: bool,
    /// By when its Host says it again, if the agent is still at it.
    until_ms: Option<i64>,
}

/// Passes on to the two people that an agent is at work, or has ended. Nothing of it is kept.
async fn working(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
    Json(work): Json<Work>,
) -> Result<StatusCode, ApiError> {
    let to = session.read(&state.db, |conn, who| {
        room_access(conn, &who, &room_id)?;
        let host = own_host(conn, &who)?;
        let its_own = |seat: &Seat| {
            seat.is_active() && seat.host_id == host && seat.owner_user_id == who.user_id
        };
        let seat = Seat::load(conn, &room_id, &seat_id)?.filter(its_own);
        seat.ok_or_else(not_found)?;
        let peer = rooms::peer(conn, &room_id, &who.user_id)?;
        let peer = peer.map(|peer| peer.user_id);
        Ok([Some(who.user_id), peer].into_iter().flatten().collect())
    })?;
    let data = json!({
        "org_id": state.org_id,
        "room_id": room_id,
        "seat_id": seat_id,
        "working": work.working,
        "until_ms": work.until_ms,
        "ts_ms": now_ms(),
    });
    // Where nobody listens, there is nobody to tell.
    let _ = state.passing.send(Passing {
        room_id,
        to,
        event_type: "agent_working",
        data,
    });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct Move {
    /// The Host from which the agent goes on.
    host_id: String,
}

/// An agent goes on from another Host of its owner, and its place goes along. The one that has the
/// place says so, or else the owner, for it may be gone for good. The other one says so once the
/// agent is there.
async fn move_to(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
    Json(Move { host_id }): Json<Move>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (asks, seat) = session.write(&state.db, |conn, who| {
        rooms::kind_of(conn, &room_id)?.ok_or_else(rooms::not_found)?;
        // The answer that named the other seat may have been lost, and then its Host only knows the
        // one that ended.
        let instead = Seat::asked_instead(conn, &room_id, &seat_id)?;
        let found = match instead.filter(|seat| seat.is_of(&who)) {
            Some(seat) if seat.is_over() => return Ok((false, seat.for_its_host())),
            Some(seat) => Some(seat),
            None => Seat::load(conn, &room_id, &seat_id)?,
        };
        let is_hosts_own = found.as_ref().is_some_and(|seat| seat.is_of(&who));
        let who = match is_hosts_own {
            true => who,
            // Another Host does not learn whether there is such an agent.
            false if who.host_id.is_some() && who.by.is_none() => return Err(not_found()),
            // The one that had it may never have heard that it is gone, and hands it over once
            // more. An agent there can only take it back.
            false
                if who.host_id.as_ref() != Some(&host_id)
                    && Seat::was_of(conn, &seat_id, &who)? =>
            {
                return Err(not_found())
            }
            false => decides(conn, who, &room_id)?.0,
        };
        let goes_on = |seat: &Seat| seat.owner_user_id == who.user_id && !seat.is_over();
        let seat = found.filter(goes_on).ok_or_else(not_found)?;
        let (asks, id) = if seat.host_id != host_id {
            hand_over(conn, &who, &seat, &host_id)?
        } else if is_hosts_own && seat.moving_since.is_some() {
            conn.execute(
                "UPDATE room_agents SET moving_since = NULL WHERE id = ?1",
                [&seat.id],
            )?;
            (false, seat.id.clone())
        } else {
            return Ok((false, seat));
        };
        record_dm_updated(conn, &state.org_id, &room_id, "agents", seat.audience())?;
        let seat = Seat::load(conn, &room_id, &id)?.ok_or_else(not_found)?;
        Ok((asks, seat))
    })?;
    state.org_events.send_replace(());
    let status = match asks {
        true => StatusCode::ACCEPTED,
        false => StatusCode::OK,
    };
    Ok((status, Json(seat.described())))
}

/// Gives the place of an agent to this Host of its owner.
///
/// The administrators of the organization can read what an agent reads on a Host that they run. That
/// is for the owner to open, and a Host cannot tell whether they want it. So where only the Host
/// says so, the place ends, and the agent asks for one from there: `true`, and the ID of that one.
fn hand_over(
    conn: &Connection,
    who: &Principal,
    seat: &Seat,
    host_id: &str,
) -> Result<(bool, String), ApiError> {
    let (room_id, owner) = (&seat.room_id, &seat.owner_user_id);
    if !hosts::is_own(conn, owner, host_id)? {
        return Err(hosts::not_found());
    }
    if Seat::current(conn, room_id, host_id, &seat.agent_name)?.is_some() {
        return Err(ApiError::conflict(
            "seat_exists",
            "an agent of this name sits there from that Host, or asks to",
        ));
    }
    let now = now_ms();
    let is_managed = hosts::is_managed(conn, host_id)?;
    let changes_readers = seat.is_active() && is_managed != seat.host_managed;
    let asks = changes_readers
        && is_managed
        && who.host_id.is_some()
        && !acts::is_for_owner(conn, who, &SEAT)?;
    let id = if asks {
        rooms::require_open(conn, room_id, owner)?;
        end(conn, &seat.id, owner)?;
        let start = Start::now(conn, room_id, History::parse(&seat.history)?)?;
        let agent = &seat.agent_name;
        let id = insert(conn, room_id, owner, host_id, agent, "requested", &start)?;
        conn.execute(
            "UPDATE room_agents SET moved_to = ?2 WHERE id = ?1",
            [&seat.id, &id],
        )?;
        id
    } else {
        // Only its owner lets an agent in that asked. So it does not take an open question away
        // from where it asked, and does not come to where it had no yes.
        if !seat.is_active() || Seat::asked_in_vain(conn, room_id, host_id, &seat.agent_name)? {
            acts::only_if_asked(conn, who, &SEAT)?;
        }
        if changes_readers {
            let said = json!({
                "seat_id": seat.id,
                "agent_name": seat.agent_name,
                "host_managed": is_managed,
            });
            dms::add_line(conn, room_id, owner, ("agent_moved", now), &said)?;
        }
        seat.id.clone()
    };
    conn.execute(
        "UPDATE room_agents SET host_id = ?2, moving_since = ?3 WHERE id = ?1",
        params![id, host_id, now],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO room_agents_before (seat_id, host_id) VALUES (?1, ?2)",
        [&id, &seat.host_id],
    )?;
    let said = json!({
        "seat_id": id,
        "from_host_id": seat.host_id,
        "to_host_id": host_id,
        "asks": asks,
    });
    record_audit(
        conn,
        Some(&who.user_id),
        "room.agent_move",
        &format!("room:{room_id}"),
        "success",
        &who.noting(said),
    )?;
    Ok((asks, id))
}

/// Either of the two sends an agent away, and so does the Host that it is of.
async fn remove(
    State(state): State<AppState>,
    session: Session,
    Path((room_id, seat_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let seat = session.write(&state.db, |conn, who| {
        let found = Seat::load(conn, &room_id, &seat_id)?;
        // A Host takes back what its agent asked for, although nothing has let it in yet. What is
        // not its own is for its owner to decide.
        let is_hosts_own = found.as_ref().is_some_and(|seat| seat.is_of(&who));
        let who = match is_hosts_own {
            true => who,
            false => acts::owner(conn, &who, &SEAT)?.unwrap_or(who),
        };
        if !is_hosts_own && room_access(conn, &who, &room_id)?.kind != Kind::Dm {
            return Err(dm_required());
        }
        let own = |seat: &Seat| match who.host_id {
            Some(_) => seat.is_of(&who),
            None => seat.owner_user_id == who.user_id,
        };
        // Of a request nobody knows but its owner.
        let seen = |seat: &Seat| own(seat) || (who.host_id.is_none() && !seat.is_requested());
        let seat = found.filter(seen).ok_or_else(not_found)?;
        if seat.is_over() {
            return Ok(match who.host_id {
                Some(_) => seat.for_its_host(),
                None => seat,
            });
        }
        let who = match who.host_id {
            Some(_) => who,
            None => Session::require_person(who)?,
        };
        end(conn, &seat.id, &who.user_id)?;
        record_dm_updated(conn, &state.org_id, &room_id, "agents", seat.audience())?;
        let seat = Seat::load(conn, &room_id, &seat.id)?.ok_or_else(not_found)?;
        seat.log(conn, &who, "room.agent_remove")?;
        Ok(seat)
    })?;
    state.org_events.send_replace(());
    Ok(Json(seat.described()))
}
