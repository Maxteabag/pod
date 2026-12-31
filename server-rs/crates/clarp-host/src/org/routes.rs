//! What the Host answers about its organizations: which this computer belongs to, joining and
//! leaving them, inviting somebody, and which of them an agent works for.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{Map, Value, json};

use super::join::{Way, invite, join, leave};
use super::members::Membership;
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use super::{artifacts, binding, follow, rooms, settings, shield};
use crate::bound_privacy::Reader;
use crate::edge::{ApiError, App};

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs", get(list).post(join_one))
        .route("/orgs/{org_id}", delete(leave_one))
        .route("/orgs/{org_id}/invites", post(invite_one))
        .route("/agent-org", post(bind))
        .merge(rooms::routes())
        .merge(artifacts::routes())
        .merge(follow::routes())
        .merge(settings::routes())
        .merge(shield::routes())
}

/// Runs what blocks (it asks an organization's server, or a disk) beside the Host's runtime.
pub(super) async fn beside<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OrgRefusal> + Send + 'static,
) -> Result<T, OrgRefusal> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| {
        Err(OrgRefusal::new(
            500,
            "interrupted",
            "The request ended early.",
        ))
    })
}

/// A body that has to be a JSON object; an empty one is an empty object.
pub(super) fn fields(body: &[u8]) -> Result<Map<String, Value>, OrgRefusal> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    match serde_json::from_slice(body) {
        Ok(Value::Object(fields)) => Ok(fields),
        _ => {
            let why = "The request has to be a JSON object.";
            Err(OrgRefusal::new(400, "invalid_request", why))
        }
    }
}

/// A field's text, without the space around it.
pub(super) fn text(fields: &Map<String, Value>, key: &str) -> String {
    let text = fields.get(key).and_then(Value::as_str).unwrap_or_default();
    text.trim().to_string()
}

/// `GET /orgs`: the organizations this computer belongs to. An agent of one sees that one.
async fn list(State(app): State<App>, Asker(reader): Asker) -> Result<Response, ApiError> {
    let of = match &reader {
        Reader::Owner => None,
        Reader::Agent { org_id, .. } => org_id.clone(),
        Reader::Unknown | Reader::Elsewhere => {
            return Ok(Json(json!({ "orgs": [] })).into_response());
        }
    };
    let mut rows = Vec::new();
    for member in app.org.all() {
        if of.as_deref().is_none_or(|of| of == member.org_id()) {
            rows.push(row(&app, &member));
        }
    }
    Ok(Json(json!({ "orgs": rows })).into_response())
}

/// An organization as it is shown: never with a sign-in in it.
fn row(app: &App, member: &Membership) -> Value {
    let joined = member.joined();
    let directory = app.fleet.directory();
    let agents: Vec<&str> = directory
        .members
        .iter()
        .filter(|agent| agent.record.org_id.as_deref() == Some(joined.org_id.as_str()))
        .map(|agent| agent.record.session.as_str())
        .collect();
    let verified = !member.state.still_verified(None);
    json!({
        "org_id": joined.org_id,
        "name": joined.org_name,
        "url": joined.url,
        "user_id": joined.user_id,
        "display_name": joined.display_name,
        "role": joined.role,
        "joined_at_ms": (joined.joined_at_ms > 0).then_some(joined.joined_at_ms),
        "started_for": app.org.member(&joined.org_id).is_none(),
        "can_invite": joined.device.is_some(),
        "policy": {
            "verified": verified,
            "revision": verified.then(|| member.state.revision()),
            "trouble": member.trouble(),
        },
        "agents": agents,
    })
}

/// `POST /orgs`: joins one, by an invitation's link or an address with a code or a token.
async fn join_one(
    State(app): State<App>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Belong)?;
    if crate::features::package_control::managed(&app) {
        let why = "This Host is managed by an organization: which ones it belongs to is decided \
                   there.";
        return Err(OrgRefusal::new(409, "host_is_managed", why).into());
    }
    let way = Way::read(&fields(&body)?)?;
    let orgs = app.org.clone();
    let member = beside(move || join(&orgs, &way)).await?;
    // What was shared with it before is brought up to date again.
    let org_id = member.org_id();
    artifacts::look(&app, |of| of == org_id);
    let answer = json!({ "ok": true, "org": row(&app, &member) });
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

/// `DELETE /orgs/{org_id}`: leaves one. Who is bound to it stays bound, and runs no turn until
/// it is joined again or the agent is unbound.
async fn leave_one(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Belong)?;
    let (orgs, id) = (app.org.clone(), org_id.clone());
    let signed_out = beside(move || leave(&orgs, &id)).await?;
    rooms::left(&app, &org_id).await?;
    let directory = app.fleet.directory();
    let bound: Vec<&str> = directory
        .members
        .iter()
        .filter(|agent| agent.record.org_id.as_deref() == Some(org_id.as_str()))
        .map(|agent| agent.record.session.as_str())
        .collect();
    let mut answer = json!({
        "ok": true,
        "org_id": org_id,
        "signed_out_there": signed_out,
        "agents_still_bound": bound,
    });
    if !signed_out {
        answer["note"] = json!(format!(
            "This computer forgot its sign-in, and {org_id}'s server was not told: only a \
             computer that joined with an invitation can sign itself out there, while the server \
             answers. An administrator of {org_id} can end the sign-in there."
        ));
    }
    Ok(Json(answer))
}

/// `POST /orgs/{org_id}/invites`: invites somebody to it.
async fn invite_one(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let asked = fields(&body)?;
    let orgs = app.org.clone();
    let made = beside(move || invite(&orgs, &org_id, &asked)).await?;
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

/// `POST /agent-org` `{session, org_id}`: which organization an agent works for; `null` for the
/// owner alone. What `reader` may not decide by itself is asked of the owner on a card.
async fn bind(
    State(app): State<App>,
    Asker(reader): Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let asked = fields(&body)?;
    let to = match asked.get("org_id") {
        Some(Value::Null) => None,
        Some(Value::String(org_id)) if !org_id.trim().is_empty() => Some(org_id.trim().to_string()),
        _ => {
            let why = "Say which organization (org_id), or null for none.";
            return Err(OrgRefusal::new(400, "org_id_required", why).into());
        }
    };
    let session = text(&asked, "session");
    binding::bind(&app, &reader, &session, to)
        .await
        .map(Json)
        .map_err(|(status, body)| {
            let message = body["message"].as_str().unwrap_or_default().to_string();
            ApiError::custom(status, message, body)
        })
}
