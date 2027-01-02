//! The routes for links, for the owner's apps.
//!
//! What is under an artifact's own address is called from its routes; the rest is mounted here.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::kept::Sent;
use super::making::{self, Wish};
use super::relay::Relay;
use super::sending::Sender;
use super::{Opening, code, link_row, not_kept, of_artifact, open, shown};
use crate::client_control::controlled;
use crate::edge::{ApiError, App, Principal};
use crate::library::{self, artifact_rest_param};
use crate::own_device;
use crate::pairing::Scope;

const DAY: i64 = 24 * 60 * 60 * 1000;
pub(super) const DEFAULT_LIFE: i64 = 7 * DAY;
/// So long the list waits for the server to say how the links stand; then it says what is known.
const ASKED_WITHIN: Duration = Duration::from_secs(5);

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/received", post(receive))
        .route("/received/{receipt_id}", get(receipt).delete(stop))
        .route("/received/{receipt_id}/go-on", post(go_on))
        .route("/artifacts/{*rest}", delete(end))
}

/// Links are the owner's: of an app with full access, or the administrator. An agent makes one
/// by its own command, where its user asked for it.
fn owners(principal: &Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    match principal {
        // An agent may hold its owner's token, and still asks as itself.
        _ if principal.is_agent_request(headers) => Err(full()),
        Principal::Administrator
        | Principal::Device {
            scope: Scope::Full, ..
        } => Ok(()),
        _ => Err(full()),
    }
}

/// The same for what an agent does not do by itself. An app that it uses does neither: it has a
/// command of its own for that. Nor does a device that it paired, before its user has said that it
/// is theirs.
async fn confirmed(app: &App, principal: &Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    owners(principal, headers)?;
    if controlled() {
        return Err(full());
    }
    let device = principal.device_id();
    match device.and_then(|id| own_device::unconfirmed(app, id)) {
        Some(device) => Err(own_device::refused(app, &device).await.into()),
        None => Ok(()),
    }
}

fn full() -> ApiError {
    code(
        StatusCode::FORBIDDEN,
        "full_access_required",
        "full device access required",
    )
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Asked {
    expires_at: Option<i64>,
    one_person: bool,
    from_name: String,
    /// What `unchecked.as` said where the user was told of it, and sends it all the same.
    share_unchecked: String,
}

/// `POST /artifacts/<id>/links` `{expires_at, one_person, from_name, share_unchecked}`.
pub(crate) async fn share_artifact(
    app: &App,
    artifact_id: &str,
    principal: &Principal,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Value, ApiError> {
    confirmed(app, principal, headers).await?;
    let asked: Asked = match body {
        [] => Asked::default(),
        body => serde_json::from_slice(body)
            .map_err(|why| code(StatusCode::BAD_REQUEST, "invalid", why.to_string()))?,
    };
    let now = app.clock.now_ms();
    let wish = Wish {
        expires_at: asked.expires_at.unwrap_or(now + DEFAULT_LIFE),
        one_person: asked.one_person,
        from_name: asked.from_name,
        says: None,
        asked: String::new(),
        unchecked: asked.share_unchecked,
    };
    let (row, told) = making::make(app, artifact_id, wish, "").await?;
    let place = app.share_links.place()?;
    let mut answer = told.row();
    answer["link"] = link_row(place, &row, now, true);
    Ok(answer)
}

/// Asks the server how these links stand, and writes down what it says.
pub(super) async fn looked_at(app: &App, rows: Vec<Sent>) -> bool {
    let waiting: Vec<_> = rows
        .into_iter()
        .filter(|row| !row.state.over())
        .map(|row| {
            let app = app.clone();
            tokio::task::spawn_blocking(move || {
                let Some(place) = app.share_links.place.get() else {
                    return false;
                };
                let origin = row.url.split_once("/s/").map_or("", |(origin, _)| origin);
                let relay = Relay::new(origin);
                let sender = Sender {
                    place,
                    relay: &relay,
                    blobs: &app.blobs,
                    free: &|| place.free(),
                };
                // One that is still being sent is its sender's to write down.
                row.state == super::SentState::Sending || sender.look(&row).is_ok()
            })
        })
        .collect();
    let all = futures_util::future::join_all(waiting);
    match tokio::time::timeout(ASKED_WITHIN, all).await {
        Ok(asked) => asked.into_iter().all(|one| one.unwrap_or(false)),
        Err(_) => false,
    }
}

/// `GET /artifacts/<id>/links`: whether it can be shared with a link, and the links it has.
/// `checked` is false where the server could not be asked how they stand now.
pub(crate) async fn artifact_links(
    app: &App,
    artifact_id: &str,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    owners(principal, headers)?;
    let place = app.share_links.place()?;
    let checked = looked_at(app, of_artifact(place, artifact_id)).await;
    super::mark(app, artifact_id).await;
    let now = app.clock.now_ms();
    let links: Vec<Value> = of_artifact(place, artifact_id)
        .iter()
        .map(|row| link_row(place, row, now, true))
        .collect();
    let can = match super::origin(app) {
        Ok(_) => making::outgoing(app, artifact_id, "", false).await,
        Err(why) => Err(why),
    };
    let (mut answer, why) = match &can {
        Ok(out) => (out.told.row(), Value::Null),
        Err(why) => (making::Told::default().row(), why.told()),
    };
    answer["artifact_id"] = json!(artifact_id);
    answer["can_link"] = json!(can.is_ok());
    answer["why_not"] = why;
    answer["checked"] = json!(checked);
    answer["links"] = json!(links);
    Ok(answer)
}

/// `DELETE /artifacts/<id>/links/<link_id>`: nobody new can open it. Where the server cannot be
/// told now, it is told as soon as it can be, and the link says `ending` until then.
async fn end(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(rest): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    confirmed(&app, &principal, &headers).await?;
    let named = artifact_rest_param(&rest).and_then(|rest| rest.split_once("/links/"));
    let (artifact_id, link_id) = named.ok_or_else(|| {
        code(
            StatusCode::NOT_FOUND,
            "not_found",
            "There is nothing here to end.",
        )
    })?;
    let row = end_link(&app, artifact_id, link_id).await?;
    let place = app.share_links.place()?;
    Ok(Json(
        json!({ "link": link_row(place, &row, app.clock.now_ms(), true) }),
    ))
}

pub(super) async fn end_link(
    app: &App,
    artifact_id: &str,
    link_id: &str,
) -> Result<Sent, ApiError> {
    let place = app.share_links.place()?;
    let mine = |row: &Sent| row.artifact_id == artifact_id;
    let Some(row) = place.sent(link_id).filter(mine) else {
        return Err(code(
            StatusCode::NOT_FOUND,
            "no_such_link",
            "This link is not one of this artifact's.",
        ));
    };
    if !row.state.over() {
        place.to_end(link_id).map_err(|why| not_kept(&why))?;
        super::send(app, link_id);
        // It is over in a moment where the server can be reached.
        let deadline = tokio::time::Instant::now() + ASKED_WITHIN;
        while place.is_ending(link_id) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(place.sent(link_id).unwrap_or(row))
}

/// `GET /artifacts/<id>/received-page`: the page somebody sent, for an app that opens it as
/// somebody else's. Its address is this one alone: wherever else an artifact's page is asked for,
/// this one answers a note. It comes as text in JSON, so that no browser runs it from here.
pub(crate) async fn received_page(
    app: &App,
    artifact_id: &str,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    owners(principal, headers)?;
    let gone = || {
        code(
            StatusCode::NOT_FOUND,
            "no_received_page",
            "This is not a page that came by a link.",
        )
    };
    let holder = app.fleet.directory().received().cloned().ok_or_else(gone)?;
    let view = holder.agent.view();
    let kept = view.books.artifacts.get(artifact_id).ok_or_else(gone)?;
    let from = kept.from_outside.as_ref().ok_or_else(gone)?;
    let page = from.page.clone().ok_or_else(gone)?;
    let content = library::page_of(app, &page).await.ok_or_else(|| {
        code(
            StatusCode::CONFLICT,
            "file_gone",
            "The page of this is no longer on this computer.",
        )
    })?;
    Ok(json!({ "artifact_id": artifact_id, "page": page, "content": content }))
}

#[derive(Deserialize)]
struct Handed {
    link: String,
}

/// `POST /received` `{link}`: takes what the link leads to. It is taken at once, and the answer
/// says how to follow it.
async fn receive(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(handed): Json<Handed>,
) -> Result<Json<Value>, ApiError> {
    owners(&principal, &headers)?;
    Ok(Json(match open(&app, &handed.link).await? {
        Opening::Own(artifact_id) => json!({ "own": true, "artifact_id": artifact_id }),
        Opening::Receipt(row) => json!({ "own": false, "received": shown(&row) }),
    }))
}

/// `GET /received/<receipt_id>`.
async fn receipt(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(receipt_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    owners(&principal, &headers)?;
    let row = app.share_links.place()?.received(&receipt_id);
    Ok(Json(
        json!({ "received": shown(&row.ok_or_else(unknown)?) }),
    ))
}

fn unknown() -> ApiError {
    code(
        StatusCode::NOT_FOUND,
        "no_such_receipt",
        "This is not known on this computer.",
    )
}

/// `POST /received/<receipt_id>/go-on`: the user was told that it is very large, and wants it.
/// Where nothing was asked, nothing changes.
async fn go_on(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(receipt_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    owners(&principal, &headers)?;
    let row = app.share_links.place()?.agree(&receipt_id);
    let row = row.map_err(|why| not_kept(&why))?.ok_or_else(unknown)?;
    super::receive(&app, &receipt_id);
    Ok(Json(json!({ "received": shown(&row) })))
}

/// `DELETE /received/<receipt_id>`: what is still on its way is not wanted any more, and nothing
/// of it stays. What is in the library already is left there, and the answer says so.
async fn stop(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(receipt_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    owners(&principal, &headers)?;
    let place = app.share_links.place()?;
    place.received(&receipt_id).ok_or_else(unknown)?;
    place.to_stop(&receipt_id).map_err(|why| not_kept(&why))?;
    super::receive(&app, &receipt_id);
    let deadline = tokio::time::Instant::now() + ASKED_WITHIN;
    while place.is_stopping(&receipt_id) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let row = place.received(&receipt_id).ok_or_else(unknown)?;
    let mut received = shown(&row);
    // The line it waits on has not answered yet. It is laid down as soon as it does.
    if place.is_stopping(&receipt_id) {
        received["state"] = json!("stopping");
    }
    Ok(Json(json!({ "received": received })))
}
