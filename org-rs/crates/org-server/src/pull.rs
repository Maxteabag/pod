//! What is new to somebody, in one answer. It is read from the log that the stream is read from, and
//! by the same rule. In place of each event it says how the thing is now that the event was about,
//! so that whoever reads it need not ask for each of them.
use crate::artifacts;
use crate::events::{look, Logged, Next};
use crate::pieces::{self, Writer};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::{
    last_place, place_before, ACCESS_CHANGED, ARTIFACT_CREATED, ARTIFACT_DELETED, ARTIFACT_UPDATED,
    ROOM_NOTICE,
};
use org_core::paging::{length, FULL, PIECE};
use org_core::people::agent_name;
use org_core::rooms::Since;
use org_core::{ApiError, AppState, Principal};
use org_rooms::RoomMessage;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::vec::IntoIter;

/// A number from here on is a time in milliseconds, in September of 2020 or later. No log gets
/// that long.
const TIMES: i64 = 1_600_000_000_000;

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/pull", get(pull))
}

#[derive(Debug, Deserialize)]
struct Asked {
    /// The `cursor` of an earlier answer, or a time. Without it, everything that is there.
    since: Option<i64>,
    /// 1: also what happened in the rooms.
    include_rooms: Option<u8>,
    /// The agent of a Host that it is for.
    agent_name: Option<String>,
    /// `none`: every artifact without it.
    payload: Option<String>,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_limit() -> i64 {
    100
}

impl Asked {
    fn reader(&self, who: Principal) -> Result<Principal, ApiError> {
        if self.agent_name.is_some() && who.is_person() {
            return Err(ApiError::bad_request(
                "agent_name_not_allowed",
                "a person reads as themselves; only a Host names one of its agents",
            ));
        }
        let agent = self.agent_name.as_deref().map(agent_name).transpose()?;
        Ok(who.for_themselves(agent.as_deref()))
    }

    fn has_rooms(&self) -> bool {
        self.include_rooms.is_some_and(|yes| yes != 0)
    }

    /// The place in the log to go on from. `None`: this log has none, and so everything that is
    /// there may be new.
    fn place(&self, conn: &Connection) -> Result<Option<i64>, ApiError> {
        match self.since {
            Some(time) if time >= TIMES => place_before(conn, time),
            // One that this log has not come to is from another log.
            Some(place) if (1..=last_place(conn)?).contains(&place) => Ok(Some(place)),
            _ => Ok(None),
        }
    }

    /// Whether an event is about something that is told here.
    fn wants(&self, event: &Logged) -> bool {
        match event.event_type.as_str() {
            ARTIFACT_CREATED | ARTIFACT_UPDATED | ACCESS_CHANGED => true,
            ARTIFACT_DELETED => self.has_rooms() || event.room_id.is_none(),
            ROOM_NOTICE => self.has_rooms() && event.message_seq.is_some(),
            _ => false,
        }
    }
}

/// What an event was about.
#[derive(Debug, PartialEq)]
enum Thing {
    /// Its ID, and the room that it was deleted in.
    Artifact(String, Option<String>),
    Message(i64),
}

impl Thing {
    fn of(event: Logged) -> Result<Self, ApiError> {
        if let Some(seq) = event.message_seq {
            return Ok(Self::Message(seq));
        }
        let id = event.artifact()?.unwrap_or_default();
        let room = event.room_id;
        Ok(Self::Artifact(
            id,
            room.filter(|_| event.event_type == ARTIFACT_DELETED),
        ))
    }
}

struct Room {
    id: String,
    listed: Value,
    since: Since,
    messages: Vec<RoomMessage>,
    artifacts: Vec<Value>,
    gone: Vec<String>,
}

/// An answer, as it is put together.
struct Answer<'a> {
    conn: &'a Connection,
    org_id: &'a str,
    reader: &'a Principal,
    has_rooms: bool,
    is_lean: bool,
    /// How much of what was asked for it has come to.
    bytes: usize,
    artifacts: Vec<Value>,
    gone: Vec<String>,
    rooms: Vec<Room>,
}

impl Answer<'_> {
    /// The room in the answer, if the reader has it.
    fn room(&mut self, id: &str) -> Result<Option<&mut Room>, ApiError> {
        let mut at = self.rooms.iter().position(|room| room.id == id);
        if at.is_none() {
            if let Some((listed, since)) = org_rooms::listed(self.conn, self.reader, id)? {
                at = Some(self.rooms.len());
                self.rooms.push(Room {
                    id: id.to_string(),
                    listed,
                    since,
                    messages: Vec::new(),
                    artifacts: Vec::new(),
                    gone: Vec::new(),
                });
            }
        }
        Ok(at.map(|at| &mut self.rooms[at]))
    }

    /// Adds the artifact as it is now, and says whether it is there for the reader.
    fn artifact(&mut self, id: &str) -> Result<bool, ApiError> {
        let (conn, lean) = (self.conn, self.is_lean);
        let listed = artifacts::listed(conn, self.reader, self.org_id, id, lean)?;
        let Some((room, listed)) = listed else {
            return Ok(false);
        };
        self.bytes += length(&listed)?;
        match room {
            None => self.artifacts.push(listed),
            Some(room) if self.has_rooms => {
                if let Some(room) = self.room(&room)? {
                    room.artifacts.push(listed);
                }
            }
            Some(_) => {}
        }
        Ok(true)
    }

    fn thing(&mut self, thing: Thing) -> Result<(), ApiError> {
        match thing {
            Thing::Artifact(id, deleted_in) => {
                if self.artifact(&id)? {
                    return Ok(());
                }
                let gone = match deleted_in {
                    Some(room) => self.room(&room)?.map(|room| &mut room.gone),
                    None => Some(&mut self.gone),
                };
                if let Some(gone) = gone {
                    gone.push(id);
                }
            }
            Thing::Message(seq) => {
                let message = RoomMessage::load(self.conn, seq)?;
                self.bytes += length(&message)?;
                let room = self.room(&message.room_id)?;
                let sees = |room: &&mut Room| room.since.admits(Some(seq), message.ts_ms);
                if let Some(room) = room.filter(sees) {
                    room.messages.push(message);
                }
            }
        }
        Ok(())
    }

    fn json(self, cursor: i64, has_more: bool) -> Value {
        let rooms = self.rooms.into_iter().map(|room| {
            let mut listed = room.listed;
            listed["messages"] = json!(room.messages);
            listed["artifacts"] = json!(room.artifacts);
            listed["gone"] = json!(room.gone);
            listed
        });
        json!({
            "org_id": self.org_id,
            "cursor": cursor.to_string(),
            "has_more": has_more,
            "from_start": false,
            "artifacts": self.artifacts,
            "gone": self.gone,
            "rooms": rooms.collect::<Vec<_>>(),
        })
    }
}

/// What happened after a place in the log, each thing once and as it was first come upon.
struct Found {
    /// Each with the place of the event that it was come upon in.
    things: Vec<(i64, Thing)>,
    /// Up to where the log was read.
    place: i64,
    has_more: bool,
}

/// Reads on until there is nothing more, or `limit` events were found that are for the reader.
async fn find(
    state: &AppState,
    session: &Session,
    asked: &Asked,
    limit: i64,
    from: i64,
) -> Result<Found, ApiError> {
    let mut found = Found {
        things: Vec::new(),
        place: from,
        has_more: false,
    };
    let mut events = 0;
    loop {
        // The database is held for one step at a time, however long the log is.
        let next = session.read(&state.db, |conn, who| {
            let reader = asked.reader(who)?;
            look(conn, found.place, |event| match asked.wants(&event) {
                true => event.told_to(conn, &reader),
                false => Ok(None),
            })
        })?;
        match next {
            Next::Told(_) if events == limit => {
                found.has_more = true;
                return Ok(found);
            }
            Next::Told(event) => {
                events += 1;
                found.place = event.seq;
                let thing = Thing::of(event)?;
                if found.things.iter().all(|(_, known)| *known != thing) {
                    found.things.push((found.place, thing));
                }
            }
            Next::PassedOver(place) => {
                found.place = place;
                state.db.others_first().await;
            }
            Next::Nothing => return Ok(found),
        }
    }
}

/// How many artifacts are looked at in one go, however few of them are for the reader.
const LOOKED_AT: usize = 200;

/// Everything that is there for somebody, and of each room what was said last. That may be a lot,
/// so it is sent in pieces, each of them read by itself.
struct Everything {
    state: AppState,
    session: Session,
    asked: Asked,
    limit: i64,
    is_lean: bool,
}

impl Everything {
    fn read<T>(
        &self,
        read: impl FnOnce(&Connection, &Principal) -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        self.session.read(&self.state.db, |conn, who| {
            read(conn, &self.asked.reader(who)?)
        })
    }

    fn answer(self) -> Result<Response, ApiError> {
        // What changes from here on is told again to whoever goes on from this place.
        let (place, ids, rooms) = self.read(|conn, _| {
            let rooms = match self.asked.has_rooms() {
                true => org_rooms::all(conn)?,
                false => Vec::new(),
            };
            Ok((last_place(conn)?, artifacts::all(conn)?, rooms))
        })?;
        Ok(pieces::answer(move |answer| {
            self.write(answer, place, ids.into_iter(), rooms)
        }))
    }

    async fn write(
        self,
        mut answer: Writer,
        place: i64,
        mut ids: IntoIter<String>,
        rooms: Vec<String>,
    ) -> Result<Writer, ApiError> {
        let head = json!({"org_id": self.state.org_id, "cursor": place.to_string(),
            "has_more": false, "from_start": true, "gone": []});
        answer.open(&head, "artifacts").await?;
        let mut of_rooms: HashMap<String, Vec<String>> = HashMap::new();
        while ids.len() > 0 {
            let mut open = Vec::new();
            for (id, room, listed) in self.some(&mut ids)? {
                match room {
                    None => open.push(listed),
                    Some(room) => of_rooms.entry(room).or_default().push(id),
                }
            }
            answer.rows(open).await?;
            self.state.db.others_first().await;
        }
        answer.text(r#"],"rooms":["#);
        let mut between = "";
        for room in rooms {
            self.state.db.others_first().await;
            let Some(listed) = self.room(&room)? else {
                continue;
            };
            answer.text(between);
            between = ",";
            answer.open(&listed, "artifacts").await?;
            let mut ids = of_rooms.remove(&room).unwrap_or_default().into_iter();
            while ids.len() > 0 {
                let some = self.some(&mut ids)?.into_iter();
                let some: Vec<_> = some.map(|(_, _, listed)| listed).collect();
                answer.rows(some).await?;
                self.state.db.others_first().await;
            }
            answer.text("]}");
        }
        answer.text("]}");
        Ok(answer)
    }

    /// The next of these artifacts, as many as go into a piece, each with its ID and the room that
    /// it belongs to.
    fn some(
        &self,
        ids: &mut IntoIter<String>,
    ) -> Result<Vec<(String, Option<String>, Value)>, ApiError> {
        self.read(|conn, reader| {
            let (mut some, mut bytes) = (Vec::new(), 0);
            for id in ids.by_ref().take(LOOKED_AT) {
                let org_id = &self.state.org_id;
                let listed = artifacts::listed(conn, reader, org_id, &id, self.is_lean)?;
                if let Some((room, listed)) = listed {
                    bytes += length(&listed)?;
                    some.push((id, room, listed));
                }
                if bytes >= PIECE {
                    break;
                }
            }
            Ok(some)
        })
    }

    /// The room with what was said in it last, if the reader has it.
    fn room(&self, id: &str) -> Result<Option<Value>, ApiError> {
        self.read(|conn, reader| {
            let Some((mut listed, since)) = org_rooms::listed(conn, reader, id)? else {
                return Ok(None);
            };
            let said = org_rooms::last_said(conn, id, since, self.limit as usize)?;
            listed["messages"] = json!(said);
            listed["gone"] = json!([]);
            Ok(Some(listed))
        })
    }
}

async fn pull(
    State(state): State<AppState>,
    session: Session,
    Query(asked): Query<Asked>,
) -> Result<Response, ApiError> {
    let limit = asked.limit.clamp(1, 500);
    let is_lean = artifacts::is_lean(asked.payload.as_deref())?;
    let from = session.read(&state.db, |conn, who| {
        asked.reader(who)?;
        asked.place(conn)
    })?;
    let Some(from) = from else {
        let everything = Everything {
            state,
            session,
            asked,
            limit,
            is_lean,
        };
        return everything.answer();
    };
    let mut found = find(&state, &session, &asked, limit, from).await?;
    let answer = session.read(&state.db, |conn, who| {
        let reader = asked.reader(who)?;
        let mut answer = Answer {
            conn,
            org_id: &state.org_id,
            reader: &reader,
            has_rooms: asked.has_rooms(),
            is_lean,
            bytes: 0,
            artifacts: Vec::new(),
            gone: Vec::new(),
            rooms: Vec::new(),
        };
        for (place, thing) in found.things {
            // What is left is for the next answer, and so is every event from there on.
            if answer.bytes >= FULL {
                (found.place, found.has_more) = (place - 1, true);
                break;
            }
            answer.thing(thing)?;
        }
        Ok(answer.json(found.place, found.has_more))
    })?;
    Ok(Json(answer).into_response())
}
