//! The calls of a chat between two people, and what is left of them: what was recorded where both
//! wanted that ([`recording`]), and what was written down of it.
//!
//! A computer hears of a call once it is over, and of none from before an agent of its came into
//! the chat. Which of its agents that was the organization's server does not know: here an agent is
//! told of what came after it was let in itself. Nothing on a computer calls anybody, or answers.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use super::{no_such_room, seat_in, told_to, two, valid_room_id};
use crate::edge::{ApiError, App};
use crate::org::members::Membership;
use crate::org::routes::{beside, by_others, only, org_of, queried};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

mod recording;

pub(in crate::org) use recording::deleted;

/// What is told of a call, and of somebody in it. How it was rung and carried is not.
const TOLD: [&str; 16] = [
    "call_id",
    "room_id",
    "media",
    "state",
    "end_reason",
    "caller_user_id",
    "callee_user_id",
    "created_at",
    "answered_at",
    "ended_at",
    "transcript_state",
    "transcript_detail",
    "transcript_artifact_id",
    "transcript_posted_by",
    "recorded",
    "recording",
];
const OF_SOMEBODY: [&str; 5] = ["user_id", "display_name", "joined_at", "left_at", "consent"];

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/rooms/{room_id}/calls", get(list))
        .route("/orgs/{org_id}/calls/{call_id}", get(one))
        .merge(recording::routes())
}

fn of_it(of: &Value, names: &[&str]) -> Value {
    let named = names
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), of.get(*name)?.clone())));
    Value::Object(named.collect())
}

fn told(call: &Value) -> Value {
    let mut told = of_it(call, &TOLD);
    let people = call["people"].as_array().into_iter().flatten();
    told["people"] = people.map(|one| of_it(one, &OF_SOMEBODY)).collect();
    told
}

fn no_such_call() -> OrgRefusal {
    OrgRefusal::new(404, "call_not_found", "There is no such call.")
}

/// Refuses what an organization without calls has nothing to say to. Blocks.
fn has_calls(org: &Membership) -> Result<(), OrgRefusal> {
    if org.card()?.calls {
        return Ok(());
    }
    let why = "This organization has no calls, or its server needs an update.";
    Err(OrgRefusal::new(409, "calls_unavailable", why))
}

/// From when on whoever asks is told of the calls of a chat: an agent from when on it reads it. One
/// that does not sit there is refused.
async fn since(app: &App, asker: &Asker, org_id: &str, room_id: &str) -> Result<i64, OrgRefusal> {
    let Some(agent_id) = asker.0.agent_id() else {
        return Ok(0);
    };
    let seat = seat_in(app, org_id, room_id, agent_id).await?;
    let seat = seat.filter(|seat| seat.dm).ok_or_else(two::not_let_in)?;
    Ok(seat.reads_since())
}

fn is_after(call: &Value, since: i64) -> bool {
    call["created_at"].as_i64().is_some_and(|at| at >= since)
}

/// `GET /orgs/{org_id}/rooms/{room_id}/calls?before=&limit=`: the calls of a chat that are over,
/// the latest first. `next_before` goes on from the last one, where there are more.
async fn list(
    State(app): State<App>,
    Path((org_id, room_id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    if !valid_room_id(&room_id) {
        return Err(no_such_room().into());
    }
    let org = org_of(&app, &org_id)?;
    let since = since(&app, &asker, &org_id, &room_id).await?;
    let path = format!(
        "/v1/rooms/{room_id}/calls?{}",
        only(query.as_deref(), &["before", "limit"])
    );
    let listed = beside(move || {
        has_calls(&org)?;
        org.server().get(&path)
    });
    let listed = listed.await?;
    let all = || listed["calls"].as_array().into_iter().flatten();
    let calls: Vec<Value> = all()
        .filter(|call| is_after(call, since))
        .map(told)
        .collect();
    // Beyond one that is not for whoever asks there are only older ones.
    let is_all = calls.len() == all().count();
    let next = if is_all {
        &listed["next_before"]
    } else {
        &Value::Null
    };
    let said = json!({
        "org_id": org_id, "room_id": room_id, "calls": calls, "next_before": next,
    });
    Ok(Json(by_others(&asker, said)))
}

/// A call as its server tells of it, where it is one for whoever asks. That there is another is not
/// said.
async fn known(
    app: &App,
    asker: &Asker,
    org: &Arc<Membership>,
    call_id: &str,
) -> Result<Value, OrgRefusal> {
    let org_id = org.org_id();
    if let Some(agent_id) = asker.0.agent_id() {
        let seats = told_to(app, &org_id, Some(agent_id)).await?;
        if !seats
            .iter()
            .any(|seat| seat.dm && seat.agent_id == agent_id)
        {
            return Err(two::not_let_in());
        }
    }
    if !valid_room_id(call_id) {
        return Err(no_such_call());
    }
    let (of, path) = (org.clone(), format!("/v1/calls/{call_id}"));
    let said = beside(move || {
        has_calls(&of)?;
        of.server().get(&path)
    });
    let mut said = match said.await {
        Err(why) if why.status == 403 => return Err(no_such_call()),
        said => said?,
    };
    let call = said["call"].take();
    let room_id = call["room_id"].as_str().unwrap_or_default();
    match since(app, asker, &org_id, room_id).await {
        Ok(since) if is_after(&call, since) => Ok(call),
        Err(why) if why.passing() => Err(why),
        _ => Err(no_such_call()),
    }
}

/// `GET /orgs/{org_id}/calls/{call_id}?room_id=`: a call that is over, of this chat where one is
/// named.
async fn one(
    State(app): State<App>,
    Path((org_id, call_id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let call = known(&app, &asker, &org, &call_id).await?;
    let room_id = queried(query.as_deref(), "room_id");
    if room_id.is_some_and(|room_id| call["room_id"] != room_id) {
        return Err(no_such_call().into());
    }
    let said = json!({ "org_id": org_id, "call": told(&call) });
    Ok(Json(by_others(&asker, said)))
}

/// `GET /orgs/{org_id}/calls/{call_id}/transcript?format=md|json`: what was said in a call, as one
/// text, or piece by piece with who said it and when, and who wrote that down. One that was added as
/// one text has no pieces.
async fn transcript(
    State(app): State<App>,
    Path((org_id, call_id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let in_pieces = match queried(query.as_deref(), "format").as_deref() {
        None | Some("md") => false,
        Some("json") => true,
        Some(_) => {
            return Err(OrgRefusal::new(400, "invalid_request", "format is md or json.").into());
        }
    };
    let org = org_of(&app, &org_id)?;
    known(&app, &asker, &org, &call_id).await?;
    let said = beside(move || {
        let server = org.server();
        let read = server.get(&format!("/v1/calls/{call_id}/transcript"))?;
        let about = [
            "call_id",
            "room_id",
            "artifact_id",
            "state",
            "started_at",
            "duration_ms",
            "speakers",
            "posted_by",
            "posted_at",
            "updated_at",
        ];
        let mut said = of_it(&read, &about);
        if in_pieces {
            // Who does not know who said what adds it as one text, and then there are no pieces.
            said["text"] = read["text"].clone();
            said["segments"] = read["segments"].clone();
            said["gaps"] = read["gaps"].clone();
            return Ok(said);
        }
        let unreadable = || OrgRefusal::unreadable(server.base());
        let id = read["artifact_id"].as_str().filter(|id| valid_room_id(id));
        let artifact = server.get(&format!("/v1/artifacts/{}", id.ok_or_else(unreadable)?))?;
        let content = artifact["content"].as_str().ok_or_else(unreadable)?;
        said["content"] = json!(content);
        Ok(said)
    });
    let mut said = said.await?;
    said["org_id"] = json!(org_id);
    Ok(Json(by_others(&asker, said)))
}
