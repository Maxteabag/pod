//! Finds what was said in the direct messages of the caller. What they look for is not written down
//! anywhere.
use crate::dms;
use crate::messages::{among, last_number, RoomMessage};
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::paging::Page;
use org_core::search::Sought;
use org_core::{rooms, ApiError, AppState};
use serde::Deserialize;
use serde_json::{json, Value};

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

/// The latest first.
async fn search(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let sought = Sought::new(&query.q);
    let mut before = query.before;
    let mut page = Page::new(query.limit.clamp(1, 200));
    while !page.has_more && before.is_none_or(|before| before > 0) {
        // The right to a room is asked for anew with each part.
        let (part, from) = session.read(&state.db, |conn, who| {
            let rooms = match &query.room_id {
                Some(room_id) => {
                    let (_, access) = rooms::person_in(conn, who, room_id)?;
                    vec![(room_id.clone(), access.since)]
                }
                None => {
                    let own = dms::own(conn, &Session::require_person(who)?)?.into_iter();
                    own.map(|(id, access)| (id, access.since)).collect()
                }
            };
            if sought.is_empty() {
                return Err(ApiError::bad_request("empty_query", "q is required"));
            }
            let end = last_number(conn)? + 1;
            let before = before.unwrap_or(end).min(end);
            let from = before - AT_A_TIME;
            let part = among(conn, &rooms, from, before)?;
            // Where these were long, it has not looked any farther than to the last of them.
            let last = part.rows.last().filter(|_| part.has_more);
            let from = last.map_or(from, |message| message.seq);
            Ok((part.rows, from))
        })?;
        before = Some(from);
        let matching = |message: &RoomMessage| sought.is_in(&message.body);
        for message in part.into_iter().filter(matching) {
            if !page.take(message)? {
                break;
            }
        }
        tokio::task::yield_now().await;
    }
    let last = page.rows.last().filter(|_| page.has_more);
    let next_before = last.map(|message| message.seq);
    Ok(Json(
        json!({"messages": page.rows, "next_before": next_before}),
    ))
}
