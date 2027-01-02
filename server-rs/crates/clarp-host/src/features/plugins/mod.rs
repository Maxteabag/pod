//! One owner catalogue for compiled functions and local installations.
pub(crate) mod bridge;
pub(crate) mod contacts;
pub(crate) mod dashboard;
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
    Own { own_folder: String },
    Archive { archive: String },
}
async fn preview(Operator(app, ..): Operator, Json(input): Json<Upload>) -> Reply {
    let own_root = app.config.data_dir.join("own-plugins");
    let b = tokio::task::spawn_blocking(move || {
        let files = match input {
            Upload::Folder { files } => files,
            Upload::Own { own_folder } => {
                if !clarp_dashboards::valid_id(&own_folder) || own_root.is_symlink() {
                    return Err(bad("Invalid local dashboard folder"));
                }
                let files = package::folder(&own_root.join(own_folder))
                    .map_err(|_| bad("Cannot read your local dashboard folder"))?;
                return Bundle::inspect(files, true);
            }
            Upload::Archive { archive } => package::unzip(&archive)?,
        };
        Bundle::parse(files)
    })
    .await
    .map_err(store::disk)??;
    let result = access(&app, move |app, db| {
        let replacements = b
            .package
            .dashboards
            .iter()
            .filter_map(|page| {
                clarp_dashboards::find_one(&app.config.data_dir.join("dashboards"), &page.id)
                    .map(|old| clarp_dashboards::payload::summary(&old))
            })
            .collect::<Vec<_>>();
        let mut selected = load(db, &b.package.id)?;
        let preview_choice = if let Some(page) = b.package.dashboards.first() {
            if selected.revision == 0 {
                dashboard::initial(app, &mut selected, page);
            }
            let current = crate::features::janitor_defaults::resolve(
                app,
                crate::features::janitor_defaults::Tier::Deep,
                &selected.backend,
                &selected.model,
                &selected.effort,
            );
            Some(current)
        } else {
            None
        };
        let mut out = store::preview(db, b, app.clock.now_ms())?;
        if let Some(choice) = preview_choice {
            if let Some(lines) = out["disclosures"].as_array_mut() {
                lines.push(json!(format!(
                    "Selected reader: {} · {} · {}",
                    choice.backend, choice.model, choice.effort
                )));
            }
            out["selected_reader"] = json!(choice);
        }
        for old in &replacements {
            if let Some(lines) = out["disclosures"].as_array_mut() {
                lines.push(json!(format!(
                    "Replaces {} ({}) after the first valid page.",
                    old["title"].as_str().unwrap_or_default(),
                    old["id"].as_str().unwrap_or_default()
                )));
            }
        }
        out["replaces"] = json!(replacements);
        Ok(out)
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
        "enable" | "disable" | "update" | "rollback" | "rebuild"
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
        tokio::task::spawn_blocking(move || Bundle::inspect(files, true))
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
        if action == "rebuild" {
            if !s.enabled || b.package.dashboards.is_empty() {
                return Err(bad("Enable this dashboard before rebuilding it"));
            }
            s.draft = None;
            s.memory.rebuild = true;
            s.next_ms = app.clock.now_ms();
            save(db, &key, &mut s)?;
            return Ok(s.describe(&b));
        }
        let enabled = action == "enable";
        if enabled && !s.enabled {
            options::check_runtime(app, &s, &b)?;
            let now = app.clock.now_ms();
            if s.memory.imported {
                s.memory.finish_import(now);
            } else if b.package.dashboards.is_empty() {
                s.since = now;
                s.memory.baseline(app, &s.options, now);
            }
            s.next_ms = app.clock.now_ms().saturating_add(
                if s.memory.imported || !b.package.dashboards.is_empty() {
                    0
                } else {
                    s.interval(&b) as i64 * 1000
                },
            );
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
            if !b.package.dashboards.is_empty() {
                s.draft = None;
                s.memory.rebuild = true;
            }
            if let Some(page) = &mut s.page {
                page.visible = false;
                // Keep local time selection and hidden references. The
                // previous briefing is no longer served after a scope change.
            }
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
    let (mut result, session, page, dashboard_id) = access(&app, move |_, db| {
        let state = load(db, &id)?;
        let dashboard = bundle(db, &state.digest)
            .ok()
            .and_then(|b| b.package.dashboards.first().map(|p| p.id.clone()))
            .or_else(|| state.page.as_ref().map(|p| p.id.clone()));
        let value = store::remove(db, &id, q.keep_data, q.revision)?;
        Ok((value, state.contact, state.page, dashboard))
    })
    .await?;
    if let Some(id) = dashboard_id {
        dashboard::release(&app, &id);
    }
    if let Some(page) = page
        && page.previous_timer
    {
        let restored =
            tokio::task::spawn_blocking(move || crate::pulse_lab::restore_timer(&page.id))
                .await
                .unwrap_or(false);
        result["timer_restored"] = json!(restored);
        if !restored {
            result["warning"] = json!(
                "The old dashboard is back, but its refresh timer did not start. Check Pulse settings."
            );
        }
    }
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
