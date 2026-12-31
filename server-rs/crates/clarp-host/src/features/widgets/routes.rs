use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use clarp_widgets::{
    ActionRequest, Error, PublishRequest, StateAction, Stored, UpsertOptions, WidgetDetail,
    WidgetManifest,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{PromptKey, WidgetService};
use crate::bound_privacy::{self, Reader};
use crate::edge::{ApiError, App, Presented, Principal};
use crate::fleet::Member;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/widgets", get(list))
        .route("/widgets/{id}", get(detail).put(put).delete(delete))
        .route("/widgets/{id}/action", post(action))
        .route("/widgets/{id}/publish", post(publish))
}

fn widgets(app: &App) -> Result<Arc<WidgetService>, ApiError> {
    app.features.service().ok_or_else(|| Error::Missing.into())
}

fn now(app: &App) -> u64 {
    app.clock.now_ms().max(0) as u64 / 1000
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|why| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid widget request: {why}"),
        )
    })
}

fn forbidden() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "widget access requires the owner or an authorized agent",
    )
}

async fn owner(app: &App, by: &Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    if by.is_agent_request(headers)
        || !by.connector_owner(app)
        || bound_privacy::reader_of(app, Some(by), headers).await? != Reader::Owner
    {
        return Err(forbidden());
    }
    Ok(())
}

async fn writer(app: &App, by: &Principal, headers: &HeaderMap) -> Result<Reader, ApiError> {
    let reader = bound_privacy::reader_of(app, Some(by), headers).await?;
    let of_an_agent = matches!(reader, Reader::Agent { .. } | Reader::Unknown);
    if !of_an_agent || matches!(by, Principal::Device { .. }) {
        owner(app, by, headers).await?;
    } else if reader == Reader::Unknown && bound_privacy::withheld_of(app, &reader).is_some() {
        // An unattributed token cannot prove whether its writer belongs to a bound conversation.
        return Err(forbidden());
    }
    Ok(reader)
}

/// Who reads: the owner, or an agent by its turn. What an agent reads is the caller's to leave
/// out ([`may_read`]).
async fn reader(app: &App, by: &Principal, headers: &HeaderMap) -> Result<Reader, ApiError> {
    let reader = bound_privacy::reader_of(app, Some(by), headers).await?;
    let of_an_agent = matches!(reader, Reader::Agent { .. } | Reader::Unknown);
    if !of_an_agent || matches!(by, Principal::Device { .. }) {
        owner(app, by, headers).await?;
    }
    Ok(reader)
}

fn member(app: &App, session: &str) -> Result<Arc<Member>, ApiError> {
    app.member(session)
        .filter(|member| member.record.archived_at_ms.is_none())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "widget target session not found"))
}

fn member_by_id(app: &App, id: &str) -> Option<Arc<Member>> {
    app.fleet
        .directory()
        .all()
        .find(|member| member.record.agent_id == id)
        .cloned()
}

fn author(app: &App, reader: &Reader) -> Option<Arc<Member>> {
    member_by_id(app, reader.agent_id()?)
}

fn maker(app: &App, record: &Stored) -> Option<Arc<Member>> {
    let id = record.maker.as_deref()?;
    member_by_id(app, id)
}

fn may_use(app: &App, reader: &Reader, record: &Stored) -> Result<(), ApiError> {
    may_read(app, reader, record.maker.as_deref())
}

fn may_read(app: &App, reader: &Reader, maker: Option<&str>) -> Result<(), ApiError> {
    let Some(maker) = maker.filter(|_| *reader != Reader::Owner) else {
        // What no agent made is the owner's: not for an organization's agents.
        return match reader.org_id() {
            Some(_) => Err(bound_privacy::others_thing("widget")),
            None => Ok(()),
        };
    };
    let from = member_by_id(app, maker).ok_or_else(forbidden)?;
    if bound_privacy::may_read(reader, &from.record) {
        Ok(())
    } else {
        Err(bound_privacy::words_refused(&from.record.persona))
    }
}

/// State and command results can include data supplied by the acting agent.
fn mutation_maker(app: &App, reader: &Reader, record: &Stored) -> Result<Option<String>, ApiError> {
    let Some(author) = author(app, reader).filter(|agent| agent.record.bound()) else {
        return Ok(None);
    };
    if let Some(existing) = maker(app, record).filter(|agent| agent.record.bound()) {
        if !bound_privacy::read_with(&author.record, &existing.record) {
            return Err(bound_privacy::words_refused(&author.record.persona));
        }
        return Ok(None);
    }
    Ok(Some(author.record.agent_id.clone()))
}

fn may_publish(reader: &Reader, from: Option<&Member>, to: &Member) -> Result<(), ApiError> {
    if !bound_privacy::may_read(reader, &to.record) {
        return Err(bound_privacy::words_refused(&to.record.persona));
    }
    if let Some(from) = from
        && !bound_privacy::read_with(&from.record, &to.record)
    {
        return Err(bound_privacy::words_refused(&from.record.persona));
    }
    Ok(())
}

fn turn_header(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(crate::turn_identity::HEADER)
        .and_then(|value| value.to_str().ok())
}

fn caller_identity(app: &App, by: &Principal, reader: &Reader) -> String {
    match by {
        Principal::Device { device_id, .. } => device_id.clone(),
        Principal::Administrator => "owner".to_owned(),
        Principal::Tools => author(app, reader).map_or_else(
            || "agent:unattributed".to_owned(),
            |member| format!("agent:{}", member.record.session),
        ),
    }
}

async fn list(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let reader = reader(&app, &by, &headers).await?;
    let widgets = widgets(&app)?;
    let mut listed = widgets.store.list().await?;
    listed.retain(|widget| may_read(&app, &reader, widget.maker.as_deref()).is_ok());
    Ok(Json(
        json!({"widgets": listed, "dir": widgets.store.root()}),
    ))
}

async fn detail(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<WidgetDetail>, ApiError> {
    let reader = reader(&app, &by, &headers).await?;
    let slot = widgets(&app)?.store.slot(id).await?;
    let mut record = slot.read().await?.ok_or(Error::Missing)?;
    may_use(&app, &reader, &record)?;
    Ok(Json(slot.detail(&mut record, now(&app)).await?))
}

async fn put(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<WidgetDetail>, ApiError> {
    let reader = writer(&app, &by, &headers).await?;
    let manifest: WidgetManifest = parse(&body)?;
    let options: UpsertOptions = parse(&body)?;
    let slot = widgets(&app)?.store.slot(id).await?;
    let existing = slot.read().await?;
    let author = author(&app, &reader);
    let previous = existing.as_ref().and_then(|record| maker(&app, record));
    if let Some(existing) = &existing {
        may_use(&app, &reader, existing)?;
    }

    // When state is carried forward from a bound publisher, it retains that privacy boundary.
    let inherited = previous
        .as_deref()
        .filter(|member| member.record.bound() && options.state.is_none());
    if let (Some(author), Some(inherited)) = (&author, inherited)
        && !bound_privacy::read_with(&author.record, &inherited.record)
    {
        return Err(bound_privacy::words_refused(&author.record.persona));
    }
    let source = inherited.or(author.as_deref());
    let target = options
        .publish_to_session
        .as_deref()
        .map(|session| member(&app, session))
        .transpose()?;
    if let Some(target) = &target {
        may_publish(&reader, source, target)?;
    }
    let maker_id = source.map(|member| member.record.agent_id.clone());
    let mut record = slot
        .put(manifest, options.state, maker_id, now(&app))
        .await?;
    let detail = slot.detail(&mut record, now(&app)).await?;
    if let Some(target) = &target {
        crate::library::publish_widget(&app, target, &detail, None, turn_header(&headers)).await?;
    }
    Ok(Json(detail))
}

async fn delete(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let reader = writer(&app, &by, &headers).await?;
    let slot = widgets(&app)?.store.slot(id.clone()).await?;
    let record = slot.read().await?.ok_or(Error::Missing)?;
    may_use(&app, &reader, &record)?;
    slot.delete().await?;
    Ok(Json(json!({"ok": true, "id": id})))
}

async fn publish(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<PublishRequest>,
) -> Result<Json<Value>, ApiError> {
    let reader = writer(&app, &by, &headers).await?;
    let slot = widgets(&app)?.store.slot(id).await?;
    let mut record = slot.read().await?.ok_or(Error::Missing)?;
    may_use(&app, &reader, &record)?;
    let target = member(&app, &request.session)?;
    let source = maker(&app, &record);
    if source.is_none() && record.maker.is_some() {
        return Err(forbidden());
    }
    may_publish(&reader, source.as_deref(), &target)?;
    may_publish(&reader, author(&app, &reader).as_deref(), &target)?;
    let detail = slot.detail(&mut record, now(&app)).await?;
    Ok(Json(
        crate::library::publish_widget(
            &app,
            &target,
            &detail,
            request.caption.as_deref(),
            turn_header(&headers),
        )
        .await?,
    ))
}

async fn action(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Extension(presented): Extension<Presented>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<ActionRequest>,
) -> Result<Response, ApiError> {
    let reader = writer(&app, &by, &headers).await?;
    if !request.payload.is_object() || request.action.trim().is_empty() {
        return Err(
            Error::Invalid("widget action requires an action name and object payload").into(),
        );
    }
    let service = widgets(&app)?;
    let slot = service.store.slot(id.clone()).await?;
    let mut record = slot.read().await?.ok_or(Error::Missing)?;
    may_use(&app, &reader, &record)?;
    let caller = caller_identity(&app, &by, &reader);
    let time = now(&app);
    if request.action == "prompt_agent" {
        let prompt = prompt_request(&app, &request.payload)?;
        let detail = slot.detail(&mut record, time).await?;
        let target_key = prompt.if_agent_id.as_deref().unwrap_or(&prompt.session);
        let key = PromptKey::new(&id, target_key, &prompt.text);
        let now_ms = app.clock.now_ms();
        let reserved = service.prompt_cooldown.try_acquire(key.clone(), now_ms);
        drop(slot);
        if !reserved {
            eprintln!(
                "clarp-host: widget action suppressed (duplicate within cooldown): id={id} action=prompt_agent session={} caller={caller}",
                prompt.session
            );
            return Ok(Json(json!({
                "ok": true,
                "dispatched": false,
                "deduplicated": true,
                "widget": detail
            }))
            .into_response());
        }
        eprintln!(
            "clarp-host: widget action: id={id} action=prompt_agent session={} caller={caller}",
            prompt.session
        );
        let response = crate::edge::send_from_widget(
            State(app),
            Extension(by),
            Extension(presented),
            headers,
            Json(prompt),
        )
        .await;
        return if response.status().is_success() {
            Ok(Json(json!({"ok": true, "dispatched": true, "widget": detail})).into_response())
        } else {
            service.prompt_cooldown.release(&key, now_ms);
            Ok(response)
        };
    }
    eprintln!(
        "clarp-host: widget action: id={id} action={} caller={caller}",
        request.action
    );
    if let Some(change) = StateAction::parse(&request.action, &request.payload)? {
        let maker = mutation_maker(&app, &reader, &record)?;
        slot.apply(&mut record, change, maker).await?;
        let detail = slot.detail(&mut record, time).await?;
        return Ok(Json(json!({"ok": true, "widget": detail})).into_response());
    }
    let detail = if request.action == "refresh" {
        slot.detail(&mut record, time).await?
    } else {
        let maker = mutation_maker(&app, &reader, &record)?;
        slot.action(&mut record, &request, maker, time).await?
    };
    Ok(Json(json!({"ok": true, "message": "Updated", "widget": detail})).into_response())
}

fn prompt_request(
    app: &App,
    payload: &Value,
) -> Result<clarp_protocol::requests::SendRequest, ApiError> {
    let session = payload["session"]
        .as_str()
        .filter(|text| !text.trim().is_empty());
    let text = payload["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty());
    let (Some(session), Some(text)) = (session, text) else {
        return Err(Error::Invalid("prompt_agent requires session and text").into());
    };
    let target = member(app, session)?;
    Ok(clarp_protocol::requests::SendRequest {
        session: target.record.session.clone(),
        if_agent_id: Some(target.record.agent_id.clone()),
        text: text.to_owned(),
        queue_if_busy: Some(true),
        ..Default::default()
    })
}
