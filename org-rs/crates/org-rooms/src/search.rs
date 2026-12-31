//! Finds what was said in the direct messages of the caller. The word that is looked for is not
//! written down anywhere.
use crate::dms;
use crate::messages::{among, last_number, RoomMessage};
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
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
    let q = query.q.trim().to_lowercase();
    let limit = query.limit.clamp(1, 200);
    let mut before = query.before;
    let mut found: Vec<RoomMessage> = Vec::new();
    while found.len() <= limit && before.is_none_or(|before| before > 0) {
        // The right to a room is asked for anew with each part.
        let (part, from) = session.read(&state.db, |conn, who| {
            let rooms = match &query.room_id {
                Some(room_id) => {
                    let (_, access) = rooms::person_in(conn, who, room_id)?;
                    vec![(room_id.clone(), access.since)]
                }
                None => dms::own(conn, &Session::require_person(who)?)?,
            };
            if q.is_empty() {
                return Err(ApiError::bad_request("empty_query", "q is required"));
            }
            let end = last_number(conn)? + 1;
            let before = before.unwrap_or(end).min(end);
            let from = before - AT_A_TIME;
            Ok((among(conn, &rooms, from, before)?, from))
        })?;
        before = Some(from);
        let matching = |message: &RoomMessage| message.body.to_lowercase().contains(&q);
        found.extend(part.into_iter().filter(matching));
        tokio::task::yield_now().await;
    }
    let more = found.len() > limit;
    found.truncate(limit);
    let next_before = found.last().filter(|_| more).map(|message| message.seq);
    Ok(Json(json!({"messages": found, "next_before": next_before})))
}
