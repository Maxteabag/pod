//! What the agents of a Host ask to be told of. The stream then leaves out everything else, and says
//! with each event who asked for it, so that the Host wakes that agent. To ask opens nothing:
//! whether an agent may know of something is decided each time that it is told.
use crate::artifacts::Body;
use crate::events::Logged;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use org_calls::rules::TranscriptState;
use org_core::artifacts::{self, Access};
use org_core::auth::Session;
use org_core::events::{
    last_place, ACCESS_CHANGED, ARTIFACT_CREATED, ARTIFACT_UPDATED, CALL_UPDATED, ROOM_NOTICE,
};
use org_core::people::agent_name;
use org_core::rooms::{self, dm_required, room_access, Kind};
use org_core::{now_ms, ApiError, AppState, Principal};
use rusqlite::{params, Connection, Row};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/subscriptions", get(list).post(subscribe))
        .route("/v1/subscriptions/{id}", delete(unsubscribe))
}

pub(crate) fn not_found() -> ApiError {
    ApiError::not_found(
        "subscription_not_found",
        "this Host has no such subscription",
    )
}

/// The Host that asks. A person hears of everything in their app, and needs none of this.
fn host_of(who: &Principal) -> Result<&str, ApiError> {
    who.host_id.as_deref().ok_or_else(|| {
        ApiError::forbidden("host_required", "only a Host subscribes, for its agents")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Topic {
    Created,
    Updated,
    Recording,
    Transcript,
    Message,
}

const TOPICS: [(&str, Topic); 5] = [
    ("artifact.created", Topic::Created),
    ("artifact.updated", Topic::Updated),
    ("call.recording_ready", Topic::Recording),
    ("call.transcript_ready", Topic::Transcript),
    ("dm.message", Topic::Message),
];

fn invalid_topic(message: &str) -> ApiError {
    ApiError::bad_request("invalid_topic", message)
}

impl Topic {
    fn named(name: &str) -> Option<Self> {
        let known = TOPICS.iter().find(|(known, _)| *known == name);
        known.map(|(_, topic)| *topic)
    }

    fn name(self) -> &'static str {
        TOPICS[self as usize].0
    }

    /// These, each once and in order.
    fn all(names: &[String]) -> Result<Vec<Self>, ApiError> {
        let topics: Option<Vec<_>> = names.iter().map(|name| Self::named(name)).collect();
        let mut topics = topics.filter(|topics| !topics.is_empty()).ok_or_else(|| {
            invalid_topic(
                "a topic is artifact.created, artifact.updated, call.recording_ready, \
                 call.transcript_ready or dm.message",
            )
        })?;
        topics.sort();
        topics.dedup();
        Ok(topics)
    }

    /// What an event is to somebody who asks to be told. `None`: nobody can ask for it.
    fn of(conn: &Connection, event: &Logged) -> Result<Option<Self>, ApiError> {
        Ok(match event.event_type.as_str() {
            ARTIFACT_CREATED => Some(Self::Created),
            // What was opened to somebody is as new to them as what was just made.
            ACCESS_CHANGED if event.said()?["access"] != Access::None.as_str() => {
                Some(Self::Created)
            }
            ARTIFACT_UPDATED => Some(Self::Updated),
            // A Host hears of a call when there is something to play, and when there is a text.
            CALL_UPDATED => {
                let state = event.said()?["transcript_state"].take();
                match state.as_str().and_then(TranscriptState::parse) {
                    Some(TranscriptState::NoText) => Some(Self::Recording),
                    Some(TranscriptState::Ready) => Some(Self::Transcript),
                    _ => None,
                }
            }
            ROOM_NOTICE if event.message_seq.is_some() => {
                let room = event.room_id.as_deref().unwrap_or_default();
                let is_dm = rooms::kind_of(conn, room)? == Some(Kind::Dm);
                is_dm.then_some(Self::Message)
            }
            _ => None,
        })
    }
}

/// What a subscription is about.
#[derive(Debug)]
enum About {
    /// Everything that the agent may know of.
    All,
    Artifact(String),
    Room(String),
    Scope(String),
}

impl About {
    fn new(
        artifact_id: Option<String>,
        room_id: Option<String>,
        scope: Option<String>,
    ) -> Option<Self> {
        match (artifact_id, room_id, scope) {
            (None, None, None) => Some(Self::All),
            (Some(id), None, None) => Some(Self::Artifact(id)),
            (None, Some(id), None) => Some(Self::Room(id)),
            (None, None, Some(scope)) => Some(Self::Scope(scope)),
            _ => None,
        }
    }

    /// The artifact, the room and the scope, of which it is one at most.
    fn parts(&self) -> [Option<&str>; 3] {
        match self {
            Self::All => [None, None, None],
            Self::Artifact(id) => [Some(id), None, None],
            Self::Room(id) => [None, Some(id), None],
            Self::Scope(scope) => [None, None, Some(scope)],
        }
    }

    /// Refuses what the agent may not know of as it is now, and what it would never be told.
    fn check(&self, conn: &Connection, who: &Principal, topics: &[Topic]) -> Result<(), ApiError> {
        let only =
            |allowed: &[Topic], message| match topics.iter().all(|topic| allowed.contains(topic)) {
                true => Ok(()),
                false => Err(invalid_topic(message)),
            };
        match self {
            Self::All => Ok(()),
            Self::Artifact(id) => {
                let access = artifacts::placed(conn, id, |it| artifacts::access(conn, who, it))?;
                access.ok_or_else(artifacts::not_found)?;
                only(&[Topic::Updated], "an artifact has only artifact.updated")
            }
            Self::Room(id) => {
                let is_dm = room_access(conn, who, id)?.kind == Kind::Dm;
                let between_two = [Topic::Recording, Topic::Transcript, Topic::Message];
                if !is_dm && topics.iter().any(|topic| between_two.contains(topic)) {
                    return Err(dm_required());
                }
                Ok(())
            }
            Self::Scope(scope) => {
                let group = scope.strip_prefix("group:");
                if scope != "org" && group.is_none_or(str::is_empty) {
                    return Err(ApiError::bad_request(
                        "invalid_scope",
                        "a scope is org or group:<slug>",
                    ));
                }
                if !who.can_read_scope(scope) {
                    return Err(ApiError::forbidden(
                        "forbidden",
                        "the agent does not read this scope",
                    ));
                }
                only(
                    &[Topic::Created, Topic::Updated],
                    "a scope has only artifact.created and artifact.updated",
                )
            }
        }
    }

    fn covers(&self, conn: &Connection, event: &Logged) -> Result<bool, ApiError> {
        Ok(match self {
            Self::All => true,
            Self::Artifact(id) => event.artifact()?.as_ref() == Some(id),
            Self::Room(id) => event.room_id.as_ref() == Some(id),
            Self::Scope(scope) => {
                let id = event.artifact()?.unwrap_or_default();
                let has = artifacts::placed(conn, &id, |artifact| Ok(artifact.scope == scope))?;
                has.unwrap_or(false)
            }
        })
    }
}

/// What an agent asked to be told of.
#[derive(Debug)]
pub(crate) struct Subscription {
    id: String,
    agent_name: String,
    topics: Vec<Topic>,
    about: About,
    created_at: i64,
}

/// The columns of a [`Subscription`].
const COLUMNS: &str = "id, agent_name, topics_json, artifact_id, room_id, scope, created_at";

impl Subscription {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let topics: String = row.get(2)?;
        let topics: Vec<String> = serde_json::from_str(&topics).unwrap_or_default();
        Ok(Self {
            id: row.get(0)?,
            agent_name: row.get(1)?,
            // One that this server does not know is told of nothing.
            topics: topics
                .iter()
                .filter_map(|name| Topic::named(name))
                .collect(),
            about: About::new(row.get(3)?, row.get(4)?, row.get(5)?).unwrap_or(About::All),
            created_at: row.get(6)?,
        })
    }

    fn described(&self) -> Value {
        let topics: Vec<_> = self.topics.iter().map(|topic| topic.name()).collect();
        let [artifact_id, room_id, scope] = self.about.parts();
        json!({
            "id": self.id,
            "agent_name": self.agent_name,
            "topics": topics,
            "artifact_id": artifact_id,
            "room_id": room_id,
            "scope": scope,
            "created_at": self.created_at,
        })
    }
}

/// Which subscriptions of a Host a stream is for.
#[derive(Debug)]
pub(crate) enum Which {
    All,
    One(String),
}

impl Which {
    pub fn named(name: String) -> Self {
        match name.as_str() {
            "all" => Self::All,
            _ => Self::One(name),
        }
    }
}

/// What the agents of the caller, which is a Host, ask to be told of. `None`: the one that is named
/// is not there.
pub(crate) fn of(
    conn: &Connection,
    who: &Principal,
    which: &Which,
) -> Result<Option<Vec<Subscription>>, ApiError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM event_subscriptions WHERE host_id = ?1 AND user_id = ?2
         ORDER BY created_at, rowid"
    ))?;
    let found = stmt.query_map([host_of(who)?, &who.user_id], Subscription::from_row)?;
    let mut found = found.collect::<Result<Vec<_>, _>>()?;
    if let Which::One(id) = which {
        found.retain(|one| one.id == *id);
        return Ok((!found.is_empty()).then_some(found));
    }
    Ok(Some(found))
}

/// Whether this agent did it itself. To be told so would have it answer itself without end.
fn is_by(conn: &Connection, agent: &Principal, event: &Logged) -> Result<bool, ApiError> {
    let (user, name): (Option<String>, Option<String>) = match event.message_seq {
        Some(seq) => conn
            .prepare_cached("SELECT from_user_id, from_agent FROM room_messages WHERE seq = ?1")?
            .query_row([seq], |row| row.try_into())?,
        None => {
            let said = event.said()?;
            let word = |field: &str| said[field].as_str().map(str::to_string);
            (word("updated_by"), word("updated_by_agent"))
        }
    };
    Ok(user.as_ref() == Some(&agent.user_id) && name == agent.agent)
}

/// The event as the reader's Host is told it, with the subscriptions that asked for it. `None`:
/// none did whose agent may know of it.
pub(crate) fn tell(
    conn: &Connection,
    reader: &Principal,
    asked: &[Subscription],
    event: Logged,
) -> Result<Option<Logged>, ApiError> {
    let Some(topic) = Topic::of(conn, &event)? else {
        return Ok(None);
    };
    let (mut ids, mut told) = (Vec::new(), None);
    for one in asked {
        if !one.topics.contains(&topic) || !one.about.covers(conn, &event)? {
            continue;
        }
        let agent = reader.clone().for_themselves(Some(&one.agent_name));
        if is_by(conn, &agent, &event)? {
            continue;
        }
        let Some(event) = event.clone().told_to(conn, &agent)? else {
            continue;
        };
        // What was opened to them may have been closed again since.
        if Topic::of(conn, &event)?.is_some() {
            ids.push(&one.id);
            told = Some(event);
        }
    }
    let Some(mut event) = told else {
        return Ok(None);
    };
    let mut said = event.said()?;
    said["subscriptions"] = json!(ids);
    event.data = said.to_string();
    Ok(Some(event))
}

#[derive(Debug, Deserialize)]
struct Asked {
    agent_name: String,
    topics: Vec<String>,
    artifact_id: Option<String>,
    room_id: Option<String>,
    scope: Option<String>,
}

/// An agent that asks for the same thing again is told of these topics from now on.
async fn subscribe(
    State(state): State<AppState>,
    session: Session,
    Body(asked): Body<Asked>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (status, answer) = session.write(&state.db, |conn, who| {
        let host = host_of(&who)?.to_string();
        let agent = agent_name(&asked.agent_name)?;
        let topics = Topic::all(&asked.topics)?;
        let about = About::new(asked.artifact_id, asked.room_id, asked.scope);
        let about = about.ok_or_else(|| {
            ApiError::bad_request(
                "invalid_subscription",
                "name one of artifact_id, room_id and scope, or none of them",
            )
        })?;
        let who = who.for_themselves(Some(&agent));
        about.check(conn, &who, &topics)?;

        let id = format!("sub_{}", uuid::Uuid::new_v4().simple());
        let [artifact_id, room_id, scope] = about.parts();
        let names: Vec<_> = topics.iter().map(|topic| topic.name()).collect();
        let row = conn.query_row(
            &format!(
                "INSERT INTO event_subscriptions (id, user_id, host_id, agent_name, artifact_id,
                                                  room_id, scope, topics_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (host_id, user_id, agent_name,
                              coalesce(artifact_id, room_id, scope, ''))
                 DO UPDATE SET topics_json = excluded.topics_json
                 RETURNING {COLUMNS}"
            ),
            params![
                id,
                who.user_id,
                host,
                agent,
                artifact_id,
                room_id,
                scope,
                serde_json::to_string(&names)?,
                now_ms()
            ],
            Subscription::from_row,
        )?;
        let status = match row.id == id {
            true => StatusCode::CREATED,
            false => StatusCode::OK,
        };
        // Whoever listens from there on misses nothing that happens before the stream is open.
        let cursor = last_place(conn)?.to_string();
        Ok((
            status,
            json!({"subscription": row.described(), "cursor": cursor}),
        ))
    })?;
    state.org_events.send_replace(());
    Ok((status, Json(answer)))
}

async fn list(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let asked = session.read(&state.db, |conn, who| {
        Ok(of(conn, &who, &Which::All)?.unwrap_or_default())
    })?;
    let asked: Vec<_> = asked.iter().map(Subscription::described).collect();
    Ok(Json(json!({ "subscriptions": asked })))
}

async fn unsubscribe(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.write(&state.db, |conn, who| {
        let gone = conn.execute(
            "DELETE FROM event_subscriptions WHERE id = ?1 AND host_id = ?2 AND user_id = ?3",
            params![id, host_of(&who)?, who.user_id],
        )?;
        (gone > 0).then_some(()).ok_or_else(not_found)
    })?;
    state.org_events.send_replace(());
    Ok(Json(json!({"ok": true})))
}
