//! Native Host software updates. The service manager owns the installer so it
//! survives replacement of the Host that accepted the request.
mod release;
mod runner;

use crate::edge::{ApiError, App, Presented, Principal};
use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    http::{Method, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash";
const AUTO_UPDATE: &str = "host.auto_update";
const PATH: &str = "/server-update";
pub(crate) const AUTH_REQUIRED: &str = "Authenticated Host bearer token required.";
const OFFLINE: &str = "Could not check for Host updates. Check your connection and try again.";

#[derive(Default)]
pub struct Updates {
    releases: release::Releases,
    starting: AtomicBool,
}

pub(super) fn routes() -> Router<App> {
    Router::new().route(PATH, get(status).post(start).patch(set_auto_update))
}

pub(crate) fn is_write(method: &Method, path: &str) -> bool {
    (method == Method::POST || method == Method::PATCH) && path == PATH
}

pub(crate) fn authenticated(app: &App, presented: Presented) -> bool {
    presented == Presented::Header && !app.config.auth_token.is_empty()
}

fn prefix(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

pub(crate) fn auto_update_enabled(app: &App) -> bool {
    app.fleet.directory().setting(AUTO_UPDATE) == Some("true")
}

pub(crate) fn native_installation(app: &App) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    runner::installation(app).map(|install| install.paths())
}

fn auto_update(app: &App) -> bool {
    auto_update_enabled(app)
}

async fn status(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let mut body = json!(crate::edge::identity(&app));
    let version = &app.config.deployed_version;
    let force = matches!(query.get("force").map(String::as_str), Some("1" | "true"));
    let latest = if version.is_empty() {
        None
    } else {
        app.server_updates.releases.latest(force).await
    };
    let sha = latest.as_deref().map(prefix).unwrap_or_default();
    let available = !sha.is_empty() && !prefix(version).eq_ignore_ascii_case(sha);
    let install = runner::installation(&app);
    let updating = app.server_updates.starting.load(Ordering::Acquire)
        || install
            .as_ref()
            .is_some_and(|install| install.running().is_some());
    let attempt = if updating {
        Some("Updating Host…".into())
    } else {
        install.as_ref().and_then(runner::Installation::message)
    };
    let message = attempt.unwrap_or_else(|| {
        if version.is_empty() {
            "Use the Pod Host installer to update this development build.".into()
        } else if latest.is_none() {
            OFFLINE.into()
        } else if install.is_none() {
            "In-app updates are disabled or managed externally. Use the Host installer.".into()
        } else if available {
            format!("Release {sha} is available.")
        } else {
            "Your Host is up to date.".into()
        }
    });
    body["auto_update"] = json!(auto_update(&app));
    body["updating"] = json!(updating);
    body["image_version"] = json!("");
    body["checked"] = json!(latest.is_some());
    body["latest_version"] = json!(sha);
    body["update_available"] = json!(latest.as_ref().map(|_| available));
    body["can_update_in_app"] = json!(install.is_some());
    body["in_app_update_supported"] = json!(install.is_some());
    body["update_method"] = json!(if install.is_some() {
        "release"
    } else {
        "installer"
    });
    body["update_command"] = json!(INSTALL);
    body["status_message"] = json!(message);
    Json(body)
}

type Reply = Result<Json<Value>, ApiError>;

fn accepted(sha: &str, message: &str) -> Reply {
    Ok(Json(json!({
        "ok":true, "updating":true, "latest_version":prefix(sha), "message":message
    })))
}

struct Starting(Arc<Updates>);
impl Drop for Starting {
    fn drop(&mut self) {
        self.0.starting.store(false, Ordering::Release);
    }
}

async fn start(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Extension(presented): Extension<Presented>,
) -> Reply {
    authorize(&app, principal, presented)?;
    launch(&app).await
}

pub(crate) fn authorize(
    app: &App,
    principal: Principal,
    presented: Presented,
) -> Result<(), ApiError> {
    if !authenticated(app, presented) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, AUTH_REQUIRED));
    }
    if matches!(
        principal,
        Principal::Device {
            scope: crate::pairing::Scope::Limited,
            ..
        }
    ) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            clarp_kernel::devices::LIMITED_REFUSAL,
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct AutoUpdatePatch {
    auto_update: bool,
}

async fn set_auto_update(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Extension(presented): Extension<Presented>,
    body: axum::body::Bytes,
) -> Reply {
    authorize(&app, principal, presented)?;
    let patch: AutoUpdatePatch = serde_json::from_slice(&body)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Expected a boolean auto_update."))?;
    app.fleet
        .set(vec![(AUTO_UPDATE.into(), patch.auto_update.to_string())])
        .await?;
    Ok(Json(json!({"auto_update": patch.auto_update})))
}

/// Start only for a native installation. Wait for a quiet period after boot.
pub fn run(app: &App) {
    if runner::installation(app).is_none() {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        loop {
            auto_update_check(&app).await;
            tokio::time::sleep(std::time::Duration::from_secs(15 * 60)).await;
        }
    });
}

async fn auto_update_check(app: &App) {
    if !auto_update(app) {
        return;
    }
    eprintln!("clarp-host: checking for automatic Host updates");
    match launch_inner(app, true).await {
        Ok(Json(reply)) => eprintln!("clarp-host: automatic Host update: {}", reply["message"]),
        Err(_) => eprintln!("clarp-host: automatic Host update check or launch failed"),
    }
}

pub(crate) async fn launch(app: &App) -> Reply {
    launch_inner(app, false).await
}

async fn launch_inner(app: &App, automatic: bool) -> Reply {
    let Some(install) = runner::installation(app) else {
        let message = "In-app Host updates are not supported. Run the Pod Host installer on the Host machine.";
        return Err(ApiError::custom(
            StatusCode::CONFLICT,
            message,
            json!({
                "ok":false, "can_update_in_app":false, "update_method":"installer",
                "update_command":INSTALL, "message":message, "error":message
            }),
        ));
    };
    let updates = &app.server_updates;
    const BUSY: &str = "Update already in progress.";
    if updates.starting.swap(true, Ordering::Acquire) {
        return accepted("", BUSY);
    }
    let guard = Starting(updates.clone());
    if let Some(target) = install.running() {
        return accepted(&target, BUSY);
    }
    let sha = updates
        .releases
        .latest(false)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, OFFLINE))?;
    if prefix(&sha).eq_ignore_ascii_case(prefix(&app.config.deployed_version)) {
        return Ok(Json(json!({
            "ok":true, "updating":false, "latest_version":prefix(&sha),
            "message":"Your Host is up to date."
        })));
    }
    let target = sha.clone();
    let app = app.clone();
    let launched = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        // The preference can change while the release lookup is in flight.
        if automatic && (!auto_update(&app) || install.already_attempted(&target)) {
            return Ok(None);
        }
        install.launch(&target).map(Some)
    })
    .await;
    match launched {
        Ok(Ok(Some(true))) => accepted(
            &sha,
            "Host update started. Pod will reconnect automatically in a moment.",
        ),
        Ok(Ok(Some(false))) => accepted(&sha, BUSY),
        Ok(Ok(None)) => Ok(Json(json!({
            "ok":true, "updating":false, "message":"Automatic update disabled or release already attempted."
        }))),
        error => {
            eprintln!("clarp-host: update launch failed: {error:?}");
            Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not start the Host update. Check logs/self-update.log.",
            ))
        }
    }
}
