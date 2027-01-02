//! Finds what was said in the direct messages of the caller. What they look for is not written down
//! anywhere.
use crate::dms;
use crate::files;
use crate::messages::{among, last_number, RoomMessage};
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::paging::Page;
use org_core::rooms::{self, Since};
use org_core::search::Sought;
use org_core::{ApiError, AppState, Principal};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// How many messages of the organization are passed over before others get to the database again.
const AT_A_TIME: i64 = 2000;

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/dms/search", get(search))
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    room_id: Option<String>,
    /// Only messages from before this one.
    before: Option<i64>,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    50
}

/// Something that somebody looks for in their direct messages, or in one of them.
struct Search {
    state: AppState,
    session: Session,
    room_id: Option<String>,
    sought: Sought,
}

/// The rooms to look in, and what the caller sees of each.
fn rooms_of(
    conn: &Connection,
    who: Principal,
    room_id: Option<&str>,
) -> Result<Vec<(String, Since)>, ApiError> {
    if let Some(room_id) = room_id {
        let (_, access) = rooms::person_in(conn, who, room_id)?;
        return Ok(vec![(room_id.to_string(), access.since)]);
    }
    let own = dms::own(conn, &Session::require_person(who)?)?.into_iter();
    Ok(own.map(|(id, access)| (id, access.since)).collect())
}

impl Search {
    /// Looks through the messages that came right before this one. The answer is where it goes on.
    fn step(
        &self,
        before: Option<i64>,
        mut page: Page<RoomMessage>,
    ) -> Result<(Page<RoomMessage>, Option<i64>), ApiError> {
        // The right to a room is asked for anew with each step.
        let (part, from) = self.session.read(&self.state.db, |conn, who| {
            let rooms = rooms_of(conn, who, self.room_id.as_deref())?;
            let end = last_number(conn)? + 1;
            let before = before.unwrap_or(end).min(end);
            let from = before - AT_A_TIME;
            let part = among(conn, &rooms, from, before)?;
            // Where these were long, it has not looked any farther than to the last of them.
            let last = part.rows.last().filter(|_| part.has_more);
            let from = last.map_or(from, |message| message.seq);
            Ok((part.rows, from))
        })?;
        for message in part {
            if self.sought.is_in(&[&message.body]) && !page.take(message)? {
                break;
            }
        }
        Ok((page, Some(from)))
    }
}

/// The latest first.
async fn search(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let room_id = query.room_id;
    let whose = session.read(&state.db, |conn, who| {
        let whose = who.whose();
        rooms_of(conn, who, room_id.as_deref())?;
        Ok(whose)
    })?;
    let empty = || ApiError::bad_request("empty_query", "q is required");
    let (sought, turn) = Sought::read(&whose, query.q).await?.ok_or_else(empty)?;
    let search = Arc::new(Search {
        state,
        session,
        room_id,
        sought,
    });
    let mut before = query.before;
    let mut page = Page::new(query.limit.clamp(1, 200));
    while !page.has_more && before.is_none_or(|before| before > 0) {
        let search = Arc::clone(&search);
        let step = move || search.step(before, page);
        (page, before) = turn.run(step).await??;
    }
    search.session.read(&search.state.db, |conn, who| {
        files::tell(conn, &who, &mut page.rows)
    })?;
    let last = page.rows.last().filter(|_| page.has_more);
    let next_before = last.map(|message| message.seq);
    Ok(Json(
        json!({"messages": page.rows, "next_before": next_before}),
    ))
}
