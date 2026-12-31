//! `/browser-handoffs`: what an agent and its owner ask of a handed-over browser.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use clarp_kernel::artifacts::browser_handoffs::End;
use clarp_kernel::control::USER;
use serde_json::{Value, json};

use super::{Record, Status, create, end, gone, record, stream, unknown};
use crate::controls::{MutationCaller, owner_or_agent};
use crate::edge::{ApiError, App, Principal};
use crate::line::Socket;

/// Refuses anybody at all on a Host without a token, where nobody has said who they are.
fn known(app: &App) -> Result<(), ApiError> {
    if app.config.auth_token.is_empty() {
        let why = "a live browser requires authenticated full-device access";
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, why));
    }
    Ok(())
}

fn owner_only() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "owner_only")
}

/// Refuses whoever is not the owner: an agent, an agent of another Host, a device an agent made,
/// and whoever [`known`] refuses.
fn owner(app: &App, principal: &Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    known(app)?;
    if principal.is_agent_request(headers) || !principal.connector_owner(app) {
        return Err(owner_only());
    }
    Ok(())
}

/// Who cancels a handoff: the owner (`None`), or an agent in its own name (`agent:<session>`,
/// [`crate::controls::acting`]) where it may read the agent that opened it. One whose agent is
/// gone is no agent's to cancel: nobody can say any more who may read it.
async fn canceller(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    handoff_id: &str,
) -> Result<Option<String>, ApiError> {
    known(app)?;
    let (what, owner) = ("cancel a browser handoff", principal.connector_owner(app));
    let by = owner_or_agent(app, principal, headers, what, owner, owner_only).await?;
    if by == USER {
        return Ok(None);
    }
    let caller = MutationCaller::from_request(app, principal, headers).await?;
    let record = record(app, handoff_id).await?;
    let directory = app.fleet.directory();
    let opener = directory.anyone(&record.agent_id).ok_or_else(unknown)?;
    caller.require_readable(&opener.record)?;
    Ok(Some(by))
}

/// What the owner is told where the browser itself is gone. `code` is for the app, which says it
/// in the owner's language.
fn browser_gone() -> ApiError {
    let why = "the agent's browser has closed; its agent has been told";
    ApiError::custom(
        StatusCode::BAD_GATEWAY,
        why.to_owned(),
        json!({ "error": why, "code": "browser_closed", "status": "active" }),
    )
}

/// The handoff, where it is still open.
async fn open(app: &App, handoff_id: &str) -> Result<Record, ApiError> {
    let record = record(app, handoff_id).await?;
    match record.stands(app.clock.now_ms()) {
        Status::Active => Ok(record),
        over => Err(gone(over)),
    }
}

async fn make(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let bad = |why: String| ApiError::new(StatusCode::BAD_REQUEST, why);
    let body = body
        .as_object()
        .ok_or_else(|| bad("json object required".to_owned()))?;
    let session = body.get("session").and_then(Value::as_str).unwrap_or("");
    if session.trim().is_empty() {
        return Err(bad("session required".to_owned()));
    }
    let asked = super::asked(body).map_err(bad)?;
    let turn = headers
        .get(crate::turn_identity::HEADER)
        .and_then(|turn| turn.to_str().ok());
    let made = create(&app, session.trim(), asked, turn).await?;
    let shown = made.shown(app.clock.now_ms());
    Ok((StatusCode::CREATED, Json(shown)).into_response())
}

async fn read(
    State(app): State<App>,
    Path(handoff_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let record = record(&app, &handoff_id).await?;
    Ok(Json(record.shown(app.clock.now_ms())))
}

async fn ticket(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    owner(&app, &principal, &headers)?;
    let record = open(&app, &handoff_id).await?;
    // A web view cannot read why a socket was refused: it learns here that there is no browser.
    if super::dialled(&app, &record).await.is_none() {
        return Err(browser_gone());
    }
    let now = app.clock.now_ms();
    let (ticket, expires_at_ms) = app.handoffs.ticket(&handoff_id, principal, now);
    Ok(Json(json!({
        "ticket": ticket,
        "expires_at_ms": expires_at_ms,
        "ws_path": record.ws_path(),
    })))
}

async fn watch(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
    socket: Socket,
) -> Result<Response, ApiError> {
    owner(&app, &principal, &headers)?;
    // The end is listened for before the record is read: one written in between is heard.
    let over = app.handoffs.over(&handoff_id);
    let record = open(&app, &handoff_id).await?;
    let Some(over) = over else {
        return Err(gone(record.status));
    };
    if !socket.asked() {
        let why = "upgrade required (websocket)";
        return Err(ApiError::new(StatusCode::UPGRADE_REQUIRED, why));
    }
    let screen = super::dialled(&app, &record).await;
    Ok(socket
        .speaking(stream::PROTOCOL)
        .with_heartbeat(stream::HEARTBEAT)
        .open(move |line| async move {
            match screen {
                Some(screen) => {
                    let gone = async move { super::dialled(&app, &record).await.is_none() };
                    stream::carried(line, screen, over, gone).await;
                }
                // Said on the socket and not by refusing it: a close code is what a web view and a
                // client of the relay can read too.
                None => stream::closed(line, stream::BROWSER_GONE).await,
            }
        }))
}

/// Ends a handoff for whoever may: `agent` is the agent that cancels it, where the owner does not.
async fn ended(
    app: App,
    handoff_id: String,
    how: End,
    agent: Option<String>,
) -> Result<Json<Value>, ApiError> {
    // It is ended whole, also where whoever asked is gone before it is answered.
    let doing = tokio::spawn(async move {
        let record = end(&app, &handoff_id, how, agent.as_deref()).await?;
        Ok(Json(record.shown(app.clock.now_ms())))
    });
    doing.await.map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the handoff's end was interrupted",
        )
    })?
}

async fn done(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    owner(&app, &principal, &headers)?;
    ended(app, handoff_id, End::Done, None).await
}

async fn cancel(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let agent = canceller(&app, &principal, &headers, &handoff_id).await?;
    ended(app, handoff_id, End::Cancelled, agent).await
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/browser-handoffs", post(make))
        .route("/browser-handoffs/{id}", get(read))
        .route("/browser-handoffs/{id}/ticket", post(ticket))
        .route("/browser-handoffs/{id}/ws", get(watch))
        .route("/browser-handoffs/{id}/done", post(done))
        .route("/browser-handoffs/{id}/cancel", post(cancel))
}
