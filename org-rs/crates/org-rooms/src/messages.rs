//! What is said in a room: to post a message, and to read them page by page.
use crate::files::{self, File};
use crate::mentions;
use crate::seats;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::acts::{self, ByAgent, Turn};
use org_core::artifacts::sharing;
use org_core::auth::Session;
use org_core::events::record_room_notice;
use org_core::paging::Page;
use org_core::people::agent_name;
use org_core::rooms::{self, room_access, Kind, RoomAccess, Since};
use org_core::settings::WRITE;
use org_core::{artifacts, canonical_json_bytes, now_ms, push, record_audit};
use org_core::{ApiError, AppState, OrgSigningKey, Principal, RoomSseEvent};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

/// What a sender calls a message of theirs has at most this many characters.
const KEY_CHARS: usize = 64;
/// How much of a message is shown where there is no room for all of it, in characters.
const PREVIEW_CHARS: usize = 140;
/// The messages that somebody (?4) did not write themselves. Those of an agent of their own are
/// among them, also those in their name, for it wrote them while its owner was elsewhere.
pub(crate) const OF_OTHERS: &str =
    "NOT (from_user_id = ?4 AND from_agent IS NULL AND written_by_agent IS NULL)";

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/rooms/{id}/messages", post(post_message))
        .route("/v1/rooms/{id}/history", get(get_history))
}

#[derive(Debug, Deserialize)]
struct PostMessageRequest {
    body: String,
    #[serde(default)]
    from_agent: Option<String>,
    /// The agent that writes this in the name of its owner.
    #[serde(default)]
    written_by_agent: Option<String>,
    #[serde(default)]
    mentions: Vec<String>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    hop_count: i64,
    #[serde(default)]
    artifacts: Vec<String>,
    /// The same one again is the same message, however often it is sent.
    #[serde(default)]
    client_message_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMessage {
    pub id: String,
    pub seq: i64,
    pub room_id: String,
    pub from_user_id: String,
    pub from_display_name: String,
    pub from_agent: Option<String>,
    /// The agent that wrote it in the name of its owner, whose message it is. Any other message
    /// reads as it did before there was this, for a signature is over all that is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_by_agent: Option<String>,
    pub trust_tier: String,
    pub body: String,
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
    pub hop_count: i64,
    pub artifacts: Vec<String>,
    pub ts_ms: i64,
    pub org_signature: String,
    /// What those of its artifacts are that its reader may read, where that is a person. It is
    /// neither stored nor signed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
}

/// The columns of a [`RoomMessage`].
const COLUMNS: &str = "id, seq, room_id, from_user_id, from_display_name, from_agent, trust_tier,
    body, mentions_json, reply_to, hop_count, artifacts_json, ts_ms, org_signature,
    written_by_agent";

impl RoomMessage {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let list = |json: String| serde_json::from_str(&json).unwrap_or_default();
        Ok(Self {
            id: row.get(0)?,
            seq: row.get(1)?,
            room_id: row.get(2)?,
            from_user_id: row.get(3)?,
            from_display_name: row.get(4)?,
            from_agent: row.get(5)?,
            trust_tier: row.get(6)?,
            body: row.get(7)?,
            mentions: list(row.get(8)?),
            reply_to: row.get(9)?,
            hop_count: row.get(10)?,
            artifacts: list(row.get(11)?),
            ts_ms: row.get(12)?,
            org_signature: row.get(13)?,
            written_by_agent: row.get(14)?,
            files: Vec::new(),
        })
    }

    /// The beginning of what was said, on one line.
    pub fn preview(&self) -> String {
        let one_line = self.body.split_whitespace().collect::<Vec<_>>().join(" ");
        one_line.chars().take(PREVIEW_CHARS).collect()
    }

    /// The latest message of a room from this time on that the reader has not seen yet.
    pub(crate) fn unread(
        conn: &Connection,
        room_id: &str,
        reader: &str,
        after: i64,
        since_ms: i64,
    ) -> Result<Option<Self>, ApiError> {
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM room_messages
             WHERE room_id = ?1 AND seq > ?2 AND ts_ms >= ?3 AND {OF_OTHERS}
             ORDER BY seq DESC LIMIT 1"
        ))?;
        let key = params![room_id, after, since_ms, reader];
        Ok(stmt.query_row(key, Self::from_row).optional()?)
    }

    /// The message with this number.
    pub fn load(conn: &Connection, seq: i64) -> Result<Self, ApiError> {
        let sql = format!("SELECT {COLUMNS} FROM room_messages WHERE seq = ?1");
        let mut stmt = conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([seq], Self::from_row)?)
    }

    /// The organization vouches for who said this, and that nobody changed it.
    fn sign(&mut self, key: &OrgSigningKey) {
        let mut signable = json!({
            "id": self.id,
            "seq": self.seq,
            "room_id": self.room_id,
            "from_user_id": self.from_user_id,
            "from_display_name": self.from_display_name,
            "from_agent": self.from_agent,
            "trust_tier": self.trust_tier,
            "body": self.body,
            "mentions": self.mentions,
            "reply_to": self.reply_to,
            "hop_count": self.hop_count,
            "artifacts": self.artifacts,
            "ts_ms": self.ts_ms,
        });
        if let Some(agent) = &self.written_by_agent {
            signable["written_by_agent"] = json!(agent);
        }
        self.org_signature = key.sign_b64(&canonical_json_bytes(&signable));
    }
}

/// Which part of a conversation. Both ends are left out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Between {
    pub after: i64,
    pub before: i64,
}

impl Between {
    pub const ALL: Self = Self {
        after: 0,
        before: i64::MAX,
    };
}

/// The first or the last `most` messages of a part of a room, as far as the reader sees them, and
/// fewer where they are long. The oldest comes first.
pub(crate) fn page(
    conn: &Connection,
    room_id: &str,
    since: Since,
    part: Between,
    most: usize,
    from_the_end: bool,
) -> Result<Page<RoomMessage>, ApiError> {
    let order = if from_the_end { "DESC" } else { "ASC" };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM room_messages
         WHERE room_id = ?1 AND seq > ?2 AND seq < ?3 AND ts_ms >= ?4
         ORDER BY seq {order}"
    ))?;
    let after = part.after.max(since.seq);
    let mut found = stmt.query(params![room_id, after, part.before, since.ms])?;
    let mut page = Page::new(most);
    while let Some(row) = found.next()? {
        if !page.take(RoomMessage::from_row(row)?)? {
            break;
        }
    }
    if from_the_end {
        page.rows.reverse();
    }
    Ok(page)
}

/// The latest messages that the reader sees, at most so many, and fewer where they are long. The
/// oldest of them comes first.
pub fn last_said(
    conn: &Connection,
    room_id: &str,
    since: Since,
    most: usize,
) -> Result<Vec<RoomMessage>, ApiError> {
    Ok(page(conn, room_id, since, Between::ALL, most, true)?.rows)
}

/// The latest message that the reader sees.
pub(crate) fn latest(
    conn: &Connection,
    room_id: &str,
    since: Since,
) -> Result<Option<RoomMessage>, ApiError> {
    Ok(last_said(conn, room_id, since, 1)?.pop())
}

/// The number of the last message of all.
pub(crate) fn last_number(conn: &Connection) -> Result<i64, ApiError> {
    let last = conn
        .prepare_cached("SELECT coalesce(max(seq), 0) FROM room_messages")?
        .query_row([], |row| row.get(0))?;
    Ok(last)
}

/// The messages of these rooms from number `from` to before `before`, as far as the reader sees
/// them, and fewer where they are long. The latest comes first.
pub(crate) fn among(
    conn: &Connection,
    rooms: &[(String, Since)],
    from: i64,
    before: i64,
) -> Result<Page<RoomMessage>, ApiError> {
    let ids: Vec<_> = rooms.iter().map(|(id, _)| id).collect();
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM room_messages
         WHERE seq >= ?2 AND seq < ?3 AND room_id IN (SELECT value FROM json_each(?1))
         ORDER BY seq DESC"
    ))?;
    let mut found = stmt.query(params![serde_json::to_string(&ids)?, from, before])?;
    let since: HashMap<_, _> = rooms.iter().map(|(id, since)| (id, *since)).collect();
    let mut seen = Page::new(usize::MAX);
    while let Some(row) = found.next()? {
        let message = RoomMessage::from_row(row)?;
        let since = since.get(&message.room_id);
        let is_seen = since.is_some_and(|since| since.admits(Some(message.seq), message.ts_ms));
        if is_seen && !seen.take(message)? {
            break;
        }
    }
    Ok(seen)
}

/// Between two people a person writes as themselves, and a Host only as an agent of its own that
/// sits in the room. So nobody takes an agent's words for its owner's.
fn check_voice(
    conn: &Connection,
    who: &Principal,
    room_id: &str,
    from_agent: Option<&str>,
) -> Result<(), ApiError> {
    match (&who.host_id, from_agent) {
        (None, None) => Ok(()),
        (None, Some(_)) => Err(ApiError::bad_request(
            "agent_not_allowed",
            "a person writes as themselves",
        )),
        (Some(host), Some(agent)) if seats::sits(conn, room_id, host, &who.user_id, agent)? => {
            Ok(())
        }
        (Some(_), _) => Err(ApiError::forbidden(
            "agent_seat_required",
            "from_agent must be an agent of this Host that sits in the room",
        )),
    }
}

impl PostMessageRequest {
    fn check(&self) -> Result<(), ApiError> {
        if self.body.is_empty() {
            return Err(ApiError::bad_request(
                "empty_body",
                "message body must not be empty",
            ));
        }
        if self.hop_count < 0 {
            return Err(ApiError::bad_request(
                "invalid_hop_count",
                "hop_count must be non-negative",
            ));
        }
        let fits = |key: &String| (1..=KEY_CHARS).contains(&key.chars().count());
        if !self.client_message_id.as_ref().is_none_or(fits) {
            return Err(ApiError::bad_request(
                "invalid_client_message_id",
                "client_message_id has 1 to 64 characters",
            ));
        }
        Ok(())
    }

    /// Whoever speaks: the sender, or the owner of the agent that writes in their name. That one
    /// needs no place in the room, but its owner has to leave it to their agents. It writes in
    /// their name also where only the headers say that it is an agent.
    fn speaker(&mut self, conn: &Connection, mut who: Principal) -> Result<Principal, ApiError> {
        if self.written_by_agent.is_none() && self.from_agent.is_none() {
            self.written_by_agent = who.by.as_ref().map(|by| by.name.clone());
        }
        let Some(agent) = &self.written_by_agent else {
            return Ok(who);
        };
        let name = agent_name(agent)?;
        if self.from_agent.is_some() {
            return Err(ApiError::bad_request(
                "agent_not_allowed",
                "a message is from an agent, or one wrote it in the name of its owner",
            ));
        }
        let host_id = who.host_id.clone();
        who.by = Some(ByAgent {
            name,
            turn: who.by.as_ref().map_or(Turn::Person, |by| by.turn),
            host_id,
            request: None,
        });
        match acts::owner(conn, &who, &WRITE)? {
            Some(owner) => Ok(owner),
            None => Session::require_person(who),
        }
    }

    /// The message that this one was already, if the sender did not hear that it arrived.
    fn sent_before(
        &self,
        conn: &Connection,
        who: &Principal,
        room_id: &str,
    ) -> Result<Option<RoomMessage>, ApiError> {
        let Some(key) = &self.client_message_id else {
            return Ok(None);
        };
        let agent = self.from_agent.as_deref().unwrap_or_default();
        let seq: Option<i64> = conn
            .prepare_cached(
                "SELECT seq FROM message_keys WHERE room_id = ?1 AND from_user_id = ?2
                 AND from_agent = ?3 AND client_message_id = ?4",
            )?
            .query_row([room_id, &who.user_id, agent, key], |row| row.get(0))
            .optional()?;
        seq.map(|seq| RoomMessage::load(conn, seq)).transpose()
    }

    /// Whether the room takes this message now.
    fn may_go(
        &self,
        conn: &Connection,
        who: &Principal,
        room_id: &str,
        room: &RoomAccess,
    ) -> Result<(), ApiError> {
        if room.kind == Kind::Dm {
            rooms::require_open(conn, room_id, &who.user_id)?;
            for id in &self.artifacts {
                if !artifacts::is_readable(conn, who, id)? {
                    return Err(ApiError::bad_request(
                        "artifact_not_readable",
                        "you can only send an artifact that you may read",
                    ));
                }
            }
        }
        // Between two people it is the agents that are stopped, and not the people.
        let by_agent = who.host_id.is_some() || self.written_by_agent.is_some();
        if room.stopped && (room.kind == Kind::Group || by_agent) {
            return Err(ApiError::conflict(
                "room_stopped",
                "room is halted; resume before posting messages",
            ));
        }
        if self.hop_count > room.max_hops {
            return Err(ApiError::conflict(
                "hop_limit_exceeded",
                format!(
                    "hop_count {} exceeds room max_hops {}",
                    self.hop_count, room.max_hops
                ),
            ));
        }
        Ok(())
    }
}

async fn post_message(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(mut req): Json<PostMessageRequest>,
) -> Result<(StatusCode, Json<RoomMessage>), ApiError> {
    let (message, is_new) = session.write(&state.db, |conn, sender| {
        let who = req.speaker(conn, sender.clone())?;
        let room = room_access(conn, &who, &room_id)?;
        req.check()?;
        if room.kind == Kind::Dm {
            check_voice(conn, &who, &room_id, req.from_agent.as_deref())?;
        }
        let before = req.sent_before(conn, &who, &room_id)?;
        let is_new = before.is_none();
        let mut message = match before {
            Some(message) => message,
            None => {
                req.may_go(conn, &who, &room_id, &room)?;
                post_new(conn, &state, who, room_id, &room, req)?
            }
        };
        files::tell(conn, &sender, std::slice::from_mut(&mut message))?;
        Ok((message, is_new))
    })?;
    if !is_new {
        return Ok((StatusCode::OK, Json(message)));
    }

    state.room_events.publish(
        &message.room_id,
        RoomSseEvent {
            event_type: "message".to_string(),
            id: message.seq.to_string(),
            data: Value::Null,
        },
    );
    state.org_events.send_replace(());

    Ok((StatusCode::CREATED, Json(message)))
}

fn post_new(
    conn: &Connection,
    state: &AppState,
    who: Principal,
    room_id: String,
    room: &RoomAccess,
    req: PostMessageRequest,
) -> Result<RoomMessage, ApiError> {
    let trust_tier = if room.is_guest {
        "external_peer"
    } else {
        who.trust_tier()
    };
    let by_agent = req.from_agent.is_some() || req.written_by_agent.is_some();
    let by_person = who.is_person() && !by_agent;
    let mut message = RoomMessage {
        id: format!("msg_{}", uuid::Uuid::new_v4().simple()),
        seq: 0,
        room_id,
        from_user_id: who.user_id,
        from_display_name: who.display_name,
        from_agent: req.from_agent,
        written_by_agent: req.written_by_agent,
        trust_tier: trust_tier.to_string(),
        body: req.body,
        mentions: req.mentions,
        reply_to: req.reply_to,
        hop_count: req.hop_count,
        artifacts: req.artifacts,
        ts_ms: now_ms(),
        org_signature: String::new(),
        files: Vec::new(),
    };
    conn.execute(
        "INSERT INTO room_messages (
            id, room_id, from_user_id, from_display_name, from_agent, trust_tier,
            body, mentions_json, reply_to, hop_count, artifacts_json, ts_ms, org_signature,
            written_by_agent
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '', ?13)",
        params![
            message.id,
            message.room_id,
            message.from_user_id,
            message.from_display_name,
            message.from_agent,
            message.trust_tier,
            message.body,
            serde_json::to_string(&message.mentions)?,
            message.reply_to,
            message.hop_count,
            serde_json::to_string(&message.artifacts)?,
            message.ts_ms,
            message.written_by_agent
        ],
    )?;
    message.seq = conn.last_insert_rowid();
    message.sign(&state.signing_key);
    conn.execute(
        "UPDATE room_messages SET org_signature = ?1 WHERE seq = ?2",
        params![message.org_signature, message.seq],
    )?;
    if let Some(key) = &req.client_message_id {
        conn.execute(
            "INSERT INTO message_keys (room_id, from_user_id, from_agent, client_message_id, seq)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                message.room_id,
                message.from_user_id,
                message.from_agent.as_deref().unwrap_or_default(),
                key,
                message.seq
            ],
        )?;
    }
    record_room_notice(
        conn,
        &state.org_id,
        &message.room_id,
        "message",
        Some(message.seq),
        message.ts_ms,
        None,
    )?;
    if room.kind == Kind::Group {
        mentions::note(conn, &message, by_agent)?;
    }
    if state.push.is_some() {
        let tell = match room.kind {
            Kind::Dm => push::message_came,
            Kind::Group => push::message_came_to_a_group,
        };
        tell(
            conn,
            &message.room_id,
            message.seq,
            message.ts_ms,
            &message.from_user_id,
            by_agent,
        )?;
    }
    if room.kind == Kind::Dm && by_person {
        let_read(conn, &state.org_id, &message)?;
    }
    Ok(message)
}

/// Whoever sends something of their own to somebody lets them read it. An agent does not decide
/// that for its owner.
fn let_read(conn: &Connection, org_id: &str, message: &RoomMessage) -> Result<(), ApiError> {
    let sender = &message.from_user_id;
    let Some(peer) = rooms::peer(conn, &message.room_id, sender)? else {
        return Ok(());
    };
    for id in &message.artifacts {
        if sharing::send_along(conn, org_id, id, sender, &peer.user_id)? {
            let said = json!({"given_to": peer.user_id, "role": "view"});
            record_audit(conn, Some(sender), "artifact.share", id, "success", &said)?;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct HistoryQuery {
    after_seq: Option<i64>,
    before_seq: Option<i64>,
    /// 1: the newest page.
    tail: Option<u8>,
    #[serde(default = "default_history_limit")]
    limit: i64,
}

fn default_history_limit() -> i64 {
    50
}

impl HistoryQuery {
    /// The part that is asked for, and whether the page is at the end of it.
    fn part(&self) -> Result<(Between, bool), ApiError> {
        let tail = self.tail.is_some_and(|tail| tail != 0);
        match (self.after_seq, self.before_seq, tail) {
            (after, None, false) => {
                let after = after.unwrap_or(0);
                Ok((
                    Between {
                        after,
                        ..Between::ALL
                    },
                    false,
                ))
            }
            (None, Some(before), false) => Ok((
                Between {
                    before,
                    ..Between::ALL
                },
                true,
            )),
            (None, None, true) => Ok((Between::ALL, true)),
            _ => Err(ApiError::bad_request(
                "invalid_paging",
                "after_seq, before_seq and tail exclude each other",
            )),
        }
    }
}

async fn get_history(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let most = query.limit.clamp(1, 500) as usize;
    let page = session.read(&state.db, |conn, who| {
        let room = room_access(conn, &who, &room_id)?;
        let (part, from_the_end) = query.part()?;
        let mut page = page(conn, &room_id, room.since, part, most, from_the_end)?;
        files::tell(conn, &who, &mut page.rows)?;
        Ok(page)
    })?;

    Ok(Json(json!({
        "room_id": room_id,
        "messages": page.rows,
        "has_more": page.has_more,
    })))
}
