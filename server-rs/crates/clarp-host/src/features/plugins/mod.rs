//! One owner catalogue for compiled functions and data-only local installations.
pub(crate) mod bridge;
pub(crate) mod contacts;
pub(super) mod options;
pub(crate) mod package;
mod store;
mod transfer;
mod web;
pub(crate) mod worker;

use super::package_control;
use crate::edge::{ApiError, App, Principal};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query},
    routing::{delete, get, patch, post},
};
use clarp_feature_sdk::nutrition::{FunctionManifest, FunctionOrigin};
use http::{StatusCode, request::Parts};
use package::Bundle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use store::{Installed, access, bundle, check_revision, load, save};
type Result<T> = std::result::Result<T, ApiError>;
type Reply = Result<Json<Value>>;
fn bad(code: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, code)
}
fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "plugin_revision_or_version_changed")
}
fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "plugin_not_found")
}

pub(crate) fn owner(app: &App, who: &Principal, headers: &http::HeaderMap) -> bool {
    who.connector_owner(app)
        && !who.is_agent_request(headers)
        && !crate::coordination::from_a_peer(headers)
        && (*who != Principal::Administrator || !app.config.auth_token.is_empty())
}

// Release notices in Updates still belong to the person alone. The controls
// also serve their local tools, with the same organization boundary as Janitors.
pub(crate) async fn personal(
    app: &App,
    who: &Principal,
    headers: &http::HeaderMap,
) -> Result<crate::bound_privacy::Reader> {
    if owner(app, who, headers)
        || (matches!(
            who,
            Principal::Device {
                scope: crate::pairing::Scope::Full,
                ..
            }
        ) && !who.is_agent_request(headers))
    {
        return Ok(crate::bound_privacy::Reader::Owner);
    }
    if who.device_id().is_some() || crate::coordination::from_a_peer(headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Use your personal Host from a full device or your own agent.",
        ));
    }
    match crate::controls::personal_turn(app, who, headers).await {
        Ok(Some(reader)) => Ok(reader),
        Ok(None) => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "A signed personal agent turn is required. Run pod-admin in a new turn of your own agent.",
        )),
        Err(e) if e.message() == crate::turn_identity::UNVERIFIED => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "This turn has expired or could not be verified. Run pod-admin in a new turn of your own agent.",
        )),
        Err(e) => Err(e),
    }
}
struct Operator(App, crate::bound_privacy::Reader);
impl FromRequestParts<App> for Operator {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let who = parts.extensions.get::<Principal>().ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "Sign in on your personal Host or use your own agent.",
            )
        })?;
        Ok(Self(app.clone(), personal(app, who, &parts.headers).await?))
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/functions", get(list))
        .route("/functions/{id}", get(one))
        .route(
            "/plugins/preview",
            post(preview).layer(DefaultBodyLimit::max(2 * package::LIMIT)),
        )
        .route("/plugins/source/{digest}", get(source))
        .route("/plugins/install", post(install))
        .route("/plugins/{id}", delete(remove))
        .route("/plugins/{id}/settings", patch(settings))
        .route("/plugins/{id}/janitors/{key}", patch(edit))
        .route("/plugins/{id}/import", post(import))
        .route("/plugins/{id}/export", get(transfer::export))
        .route("/plugins/{id}/release-notes", post(transfer::release))
        .route("/plugins/{id}/scheduled", get(scheduled))
        .route("/plugins/{id}/scheduled/{key}", delete(cancel))
        .route("/plugins/{id}/{action}", post(change))
}
fn function(mut data: Value, origin: FunctionOrigin) -> Value {
    let id = data["id"].take().as_str().unwrap_or_default().to_owned();
    let janitors = data["janitors"]
        .take()
        .as_array()
        .cloned()
        .unwrap_or_default();
    let enabled = data["enabled"].take() == true;
    let fields = data
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !matches!(k.as_str(), "id" | "enabled" | "janitors" | "origin"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    json!(FunctionManifest {
        id,
        origin,
        enabled,
        janitors,
        fields
    })
}
async fn list(
    Operator(app, ..): Operator,
    Extension(out): Extension<crate::bound_privacy::LeftOut>,
) -> Reply {
    let Json(modules) = package_control::visible_modules(app.clone(), out).await?;
    let mut rows = Vec::new();
    for module in modules["modules"].as_array().into_iter().flatten() {
        let mut row = function(module.clone(), FunctionOrigin::Builtin);
        if let Some(rows) = row["janitors"].as_array_mut() {
            options::builtins(&app, &module["id"], rows)?;
        }
        rows.push(row);
    }
    rows.extend(
        access(&app, |app, db| {
            Ok(store::all(db)?
                .into_iter()
                .filter(|(_, s)| !s.digest.is_empty())
                .map(|(id,mut s)| match bundle(db,&s.digest) {
                    Ok(b)=>{s.memory.narrow(app,&s.options); s.describe(&b)},
                    Err(_)=>json!({"origin":"plugin","id":id,"unavailable":true,"enabled":false,
                        "reason":"This package is damaged or needs a newer Pod.","revision":s.revision,
                        "can_remove":true,"pending_count":s.memory.wakes.len()})
                }).collect::<Vec<_>>())
        })
        .await?,
    );
    Ok(Json(json!({"functions":rows})))
}
async fn one(
    owner: Operator,
    Path(id): Path<String>,
    out: Extension<crate::bound_privacy::LeftOut>,
) -> Reply {
    let Json(rows) = list(owner, out).await?;
    rows["functions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == id)
        .cloned()
        .map(Json)
        .ok_or_else(missing)
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Upload {
    Folder { files: package::Files },
    Archive { archive: String },
}
async fn preview(Operator(app, ..): Operator, Json(input): Json<Upload>) -> Reply {
    let b = tokio::task::spawn_blocking(move || {
        let files = match input {
            Upload::Folder { files } => files,
            Upload::Archive { archive } => package::unzip(&archive)?,
        };
        Bundle::parse(files)
    })
    .await
    .map_err(store::disk)??;
    let result = access(&app, move |app, db| {
        store::preview(db, b, app.clock.now_ms())
    })
    .await?;
    app.schedules.plugin_wake.notify_one();
    Ok(Json(result))
}
async fn source(Operator(app, ..): Operator, Path(digest): Path<String>) -> Reply {
    access(&app, move |_, db| {
        let b = bundle(db, &digest)?;
        Ok(b.source())
    })
    .await
    .map(Json)
}
async fn install(Operator(app, ..): Operator, Json(body): Json<Value>) -> Reply {
    change_inner(&app, None, "install".to_owned(), body).await
}
async fn change(
    Operator(app, ..): Operator,
    Path((id, action)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Reply {
    if !matches!(
        action.as_str(),
        "enable" | "disable" | "update" | "rollback"
    ) {
        return Err(missing());
    }
    change_inner(&app, Some(id), action, body).await
}
async fn change_inner(app: &App, id: Option<String>, action: String, body: Value) -> Reply {
    if matches!(action.as_str(), "install" | "update" | "rollback") {
        let digest = body["digest"]
            .as_str()
            .ok_or_else(|| bad("digest_required"))?
            .to_owned();
        let files = access(app, move |app, db| {
            store::prune(db, app.clock.now_ms())?;
            Ok(bundle(db, &digest)?.files)
        })
        .await?;
        tokio::task::spawn_blocking(move || Bundle::parse(files))
            .await
            .map_err(store::disk)??;
    }
    let _guard = app.schedules.plugin_gate.lock().await;
    let mut result = access(app, move |app, db| {
        if matches!(action.as_str(), "install" | "update" | "rollback") {
            return store::switch(app, db, id.as_deref(), &action, &body);
        }
        let key = id.ok_or_else(missing)?;
        let mut s = load(db, &key)?;
        check_revision(&s, &body)?;
        let b = bundle(db, &s.digest)?;
        let enabled = action == "enable";
        if enabled && !s.enabled {
            options::check_runtime(app, &s, &b)?;
            let now = app.clock.now_ms();
            if s.memory.imported {
                s.memory.finish_import(now);
            } else {
                s.since = now;
                s.memory.baseline(app, &s.options, now);
            }
            s.next_ms = app.clock.now_ms().saturating_add(if s.memory.imported {
                0
            } else {
                s.interval(&b) as i64 * 1000
            });
        }
        if !enabled && s.enabled {
            // Stopping during the first imported review must not leave a
            // permanent exemption from the next activation boundary.
            s.memory.imported = false;
        }
        s.enabled = enabled;
        s.memory.narrow(app, &s.options);
        save(db, &key, &mut s)?;
        Ok(s.describe(&b))
    })
    .await?;
    if let Some(name) = result["janitors"][0]["contact_session"].as_str()
        && contacts::ensure(app, name, result["name"].as_str().unwrap_or_default())
            .await
            .is_err()
    {
        result["warning"] = json!("Package saved. Janitor setup and notification are pending.");
    }
    contacts::publish(app).await;
    notify(app);
    Ok(Json(result))
}
fn notify(app: &App) {
    crate::janitors::changed(app);
    app.schedules.plugin_wake.notify_one();
    app.schedules.prompt_wake.notify_one();
}
async fn edit(
    Operator(app, ..): Operator,
    Path((id, key)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Reply {
    modify(&app, id, Some(key), body).await
}
async fn settings(
    Operator(app, ..): Operator,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Reply {
    modify(&app, id, None, body).await
}
async fn modify(app: &App, id: String, key: Option<String>, body: Value) -> Reply {
    let _guard = app.schedules.plugin_gate.lock().await;
    let result = access(app, move |app, db| {
        let mut s = load(db, &id)?;
        check_revision(&s, &body)?;
        let b = bundle(db, &s.digest)?;
        if key.is_some_and(|k| k != b.package.janitors[0].id) {
            return Err(missing());
        }
        let previous = s.options.clone();
        options::patch(&mut s, &b, &body)?;
        if s.enabled || body.get("backend").is_some() {
            options::check_runtime(app, &s, &b)?;
        }
        if previous.get("excluded_chats") != s.options.get("excluded_chats") {
            s.memory.readmitted(app, &previous, &s.options);
        }
        if body.get("interval_seconds").is_some() {
            s.next_ms = app
                .clock
                .now_ms()
                .saturating_add(s.interval(&b) as i64 * 1000)
        }
        s.memory.narrow(app, &s.options);
        save(db, &id, &mut s)?;
        Ok(s.describe(&b))
    })
    .await?;
    notify(app);
    Ok(Json(result))
}
#[derive(Deserialize)]
struct Removal {
    keep_data: bool,
    revision: u64,
}
async fn remove(
    Operator(app, ..): Operator,
    Path(id): Path<String>,
    Query(q): Query<Removal>,
) -> Reply {
    let _guard = app.schedules.plugin_gate.lock().await;
    let (result, session) = access(&app, move |_, db| {
        let session = load(db, &id)?.contact;
        Ok((store::remove(db, &id, q.keep_data, q.revision)?, session))
    })
    .await?;
    if let Some(m) = app.anyone(&session)
        && m.record.is_janitor
        && m.record.agent_id == session.trim_start_matches("plugin-")
    {
        app.fleet
            .amend_any(
                m.record.agent_id.clone(),
                crate::fleet::Amend::Archive(true),
            )
            .await
            .map_err(store::disk)?
            .map_err(|_| conflict())?;
    }
    notify(&app);
    Ok(Json(result))
}
async fn import(
    Operator(app, ..): Operator,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Reply {
    access(&app, move |app, db| {
        let mut s = load(db, &id)?;
        check_revision(&s, &body)?;
        let b = bundle(db, &s.digest)?;
        if s.enabled || s.since != 0 || s.memory.imported || b.package.access.read.is_empty() {
            return Err(conflict());
        }
        s.memory.import(app, &s.options, &body)?;
        s.since = body["state"]["since_ms"]
            .as_i64()
            .ok_or_else(|| bad("Missing since_ms"))?;
        s.memory.narrow(app, &s.options);
        save(db, &id, &mut s)?;
        Ok(s.describe(&b))
    })
    .await
    .map(Json)
}
async fn scheduled(Operator(app, ..): Operator, Path(id): Path<String>) -> Reply {
    access(&app, move |app, db| {
        let mut s = load(db, &id)?;
        if s.digest.is_empty() {
            return Err(missing());
        }
        s.memory.narrow(app, &s.options);
        Ok(json!({"revision":s.revision,"scheduled_messages":s.memory.list(),"withheld":s.memory.has_withheld()}))
    })
    .await
    .map(Json)
}
#[derive(Deserialize)]
struct Revision {
    revision: u64,
}
async fn cancel(
    Operator(app, ..): Operator,
    Path((id, key)): Path<(String, String)>,
    Query(q): Query<Revision>,
) -> Reply {
    let _guard = app.schedules.plugin_gate.lock().await;
    let result = access(&app, move |_, db| {
        let mut s = load(db, &id)?;
        if s.revision != q.revision {
            return Err(conflict());
        }
        s.memory.cancel(&key)?;
        save(db, &id, &mut s)?;
        Ok(json!({"revision":s.revision,"cancelled":key}))
    })
    .await?;
    notify(&app);
    Ok(Json(result))
}
