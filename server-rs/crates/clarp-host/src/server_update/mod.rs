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
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash";
const PATH: &str = "/server-update";
pub(crate) const AUTH_REQUIRED: &str = "Authenticated Host bearer token required.";
const OFFLINE: &str = "Could not check for Host updates. Check your connection and try again.";

#[derive(Default)]
pub struct Updates {
    releases: release::Releases,
    starting: AtomicBool,
}

pub(super) fn routes() -> Router<App> {
    Router::new().route(PATH, get(status).post(start))
}

pub(crate) fn is_start(method: &Method, path: &str) -> bool {
    method == Method::POST && path == PATH
}

pub(crate) fn authenticated(app: &App, presented: Presented) -> bool {
    presented == Presented::Header && !app.config.auth_token.is_empty()
}

fn prefix(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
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
    let attempt = install.as_ref().and_then(runner::Installation::message);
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
    if !authenticated(&app, presented) {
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
    launch(&app).await
}

pub(crate) async fn launch(app: &App) -> Reply {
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
    let launched = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        install.launch(&target)
    })
    .await;
    match launched {
        Ok(Ok(true)) => accepted(
            &sha,
            "Host update started. Pod will reconnect automatically in a moment.",
        ),
        Ok(Ok(false)) => accepted(&sha, BUSY),
        error => {
            eprintln!("clarp-host: update launch failed: {error:?}");
            Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not start the Host update. Check logs/self-update.log.",
            ))
        }
    }
}
