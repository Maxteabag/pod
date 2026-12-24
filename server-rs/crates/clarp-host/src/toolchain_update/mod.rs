//! Managed staged CLI toolchain updater (`claude` / `@anthropic-ai/claude-code` and
//! `codex` / `@openai/codex`).
//!
//! Exposes `GET /toolchain-update` (status and latest registry versions) and
//! `POST /toolchain-update` (stage newer immutable sibling toolchains, smoke-test `--version`,
//! and atomically update `<config_dir>/install.conf`). Gated off on managed Hosts and when
//! `CLARP_DISABLE_IN_APP_UPDATE=1`. Runs an optional daily background check when
//! `host.auto_update` is enabled.

mod registry;
pub mod semver;
pub mod stage;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{Method, StatusCode};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::edge::{ApiError, App, Presented, Principal};

const PATH: &str = "/toolchain-update";
const DAILY_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const INITIAL_DELAY: Duration = Duration::from_secs(5 * 60);

/// CLI toolchains managed by the staged updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedTool {
    Claude,
    Codex,
}

impl ManagedTool {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub const fn package(self) -> &'static str {
        match self {
            Self::Claude => "@anthropic-ai/claude-code",
            Self::Codex => "@openai/codex",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "claude" | "@anthropic-ai/claude-code" => Some(Self::Claude),
            "codex" | "@openai/codex" => Some(Self::Codex),
            _ => None,
        }
    }
}

/// Shared state for `/toolchain-update` checks and single-flight staging runs.
#[derive(Default)]
pub struct ToolchainUpdates {
    registry: registry::RegistryCache,
    updating: AtomicBool,
    last_result: Mutex<Option<Value>>,
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route(PATH, get(status).post(trigger))
}

pub(crate) fn is_write(method: &Method, path: &str) -> bool {
    method == Method::POST && path == PATH
}

fn located_program(tool: ManagedTool) -> Option<PathBuf> {
    let name = clarp_backend::program(tool.id())?;
    if name.contains('/') {
        let path = PathBuf::from(name);
        return path.is_file().then_some(path);
    }
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path_env)
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
}

async fn current_version_of(program: Option<&PathBuf>) -> Option<String> {
    let program = program?;
    let (exit, out) =
        crate::models::asked(program, &["--version".to_string()], Duration::from_secs(5)).await?;
    if exit != 0 {
        return None;
    }
    let first = out.lines().next().unwrap_or_default().trim();
    if first.is_empty() {
        return None;
    }
    Some(
        semver::SemVer::extract_from_output(first)
            .map(|v| v.canonical())
            .unwrap_or_else(|| first.to_string()),
    )
}

async fn inspect_tool(
    app: &App,
    tool: ManagedTool,
    config_dir: Option<&PathBuf>,
    force: bool,
) -> Value {
    let program = located_program(tool);
    let (current_version, latest_version) = tokio::join!(
        current_version_of(program.as_ref()),
        app.toolchain_updates.registry.latest(tool, force),
    );
    let staged_path = config_dir.and_then(|dir| stage::read_install_conf_tool(dir, tool.id()));
    let staged_version = match &staged_path {
        Some(path) if program.as_ref() != Some(path) => current_version_of(Some(path)).await,
        _ => None,
    };
    let effective_version = staged_version.as_deref().or(current_version.as_deref());
    let update_available = match (effective_version, latest_version.as_deref()) {
        (Some(cur), Some(lat)) => Some(semver::is_newer(cur, lat)),
        _ => None,
    };
    json!({
        "tool": tool.id(),
        "package": tool.package(),
        "program": program.as_ref().map(|p| p.display().to_string()),
        "current_version": current_version,
        "staged_path": staged_path.as_ref().map(|p| p.display().to_string()),
        "staged_version": staged_version,
        "latest_version": latest_version,
        "update_available": update_available,
    })
}

async fn status(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let force = matches!(query.get("force").map(String::as_str), Some("1" | "true"));
    let native = crate::server_update::native_installation(&app);
    let config_dir = native.as_ref().map(|(_, cfg)| cfg);
    let (claude, codex) = tokio::join!(
        inspect_tool(&app, ManagedTool::Claude, config_dir, force),
        inspect_tool(&app, ManagedTool::Codex, config_dir, force),
    );
    let checked = !claude["latest_version"].is_null() || !codex["latest_version"].is_null();
    let any_available = claude["update_available"] == true || codex["update_available"] == true;
    let updating = app.toolchain_updates.updating.load(Ordering::Acquire);
    let last_result = app
        .toolchain_updates
        .last_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let status_message = if updating {
        "Updating the command-line tools…".to_string()
    } else if native.is_none() {
        "Pod does not update the command-line tools on this computer.".to_string()
    } else if !checked {
        "Pod could not check for new versions of the command-line tools. Try again later."
            .to_string()
    } else if any_available {
        "There are new versions of the command-line tools.".to_string()
    } else {
        "The command-line tools are up to date.".to_string()
    };
    Json(json!({
        "can_update": native.is_some(),
        "updating": updating,
        "auto_update": crate::server_update::auto_update_enabled(&app),
        "checked": checked,
        "update_available": checked.then_some(any_available),
        "tools": {
            "claude": claude,
            "codex": codex,
        },
        "last_result": last_result,
        "status_message": status_message,
    }))
}

#[derive(Deserialize, Default)]
struct TriggerBody {
    #[serde(default)]
    tools: Option<Vec<String>>,
}

struct UpdatingGuard(Arc<ToolchainUpdates>);

impl Drop for UpdatingGuard {
    fn drop(&mut self) {
        self.0.updating.store(false, Ordering::Release);
    }
}

async fn trigger(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Extension(presented): Extension<Presented>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    crate::server_update::authorize(&app, principal, presented)?;
    let requested = if body.is_empty() {
        ManagedTool::ALL.to_vec()
    } else {
        let parsed: TriggerBody = serde_json::from_slice(&body).map_err(|_| {
            ApiError::new(StatusCode::BAD_REQUEST, "Invalid toolchain update body.")
        })?;
        match parsed.tools {
            None => ManagedTool::ALL.to_vec(),
            Some(names) => {
                let mut tools = Vec::new();
                for name in names {
                    let tool = ManagedTool::from_name(&name).ok_or_else(|| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("Unsupported managed toolchain: {name}"),
                        )
                    })?;
                    if !tools.contains(&tool) {
                        tools.push(tool);
                    }
                }
                if tools.is_empty() {
                    ManagedTool::ALL.to_vec()
                } else {
                    tools
                }
            }
        }
    };
    run_update(&app, &requested, false).await
}

async fn run_update(
    app: &App,
    tools: &[ManagedTool],
    automatic: bool,
) -> Result<Json<Value>, ApiError> {
    let Some((share_dir, config_dir)) = crate::server_update::native_installation(app) else {
        let message = "Pod cannot update the command-line tools on this computer.";
        return Err(ApiError::custom(
            StatusCode::CONFLICT,
            message,
            json!({
                "ok": false,
                "can_update": false,
                "message": message,
                "error": message,
            }),
        ));
    };
    if app.toolchain_updates.updating.swap(true, Ordering::Acquire) {
        return Ok(Json(json!({
            "ok": true,
            "updating": true,
            "message": "Toolchain update already in progress.",
        })));
    }
    let _guard = UpdatingGuard(Arc::clone(&app.toolchain_updates));

    let registry_override = registry::local_registry_override();
    let path_env = std::env::var("PATH").unwrap_or_default();
    let mut results = Map::new();
    let mut updated_tools: Vec<String> = Vec::new();
    let mut any_failed = false;

    for &tool in tools {
        let info = inspect_tool(app, tool, Some(&config_dir), !automatic).await;
        let Some(latest) = info["latest_version"].as_str().map(str::to_owned) else {
            results.insert(
                tool.id().into(),
                json!({
                    "status": "unavailable",
                    "current_version": info["current_version"],
                    "latest_version": Value::Null,
                    "message": "Could not determine latest version from npm registry.",
                }),
            );
            continue;
        };
        let needs_update = info["update_available"] == true
            || (info["current_version"].is_null() && info["staged_version"].is_null());
        if !needs_update {
            results.insert(
                tool.id().into(),
                json!({
                    "status": "up_to_date",
                    "current_version": info["current_version"],
                    "staged_version": info["staged_version"],
                    "latest_version": latest,
                    "staged_path": info["staged_path"],
                }),
            );
            continue;
        }
        let share = share_dir.clone();
        let cfg = config_dir.clone();
        let reg = registry_override.clone();
        let path = path_env.clone();
        let target_ver = latest.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let staged = stage::stage_tool(&share, tool, &target_ver, reg.as_deref(), &path)?;
            stage::update_install_conf(&cfg, tool.id(), &staged.bin_path)
                .map_err(|err| format!("could not update install.conf: {err}"))?;
            Ok::<_, String>(staged)
        })
        .await;
        match outcome {
            Ok(Ok(staged)) => {
                updated_tools.push(tool.id().to_string());
                results.insert(
                    tool.id().into(),
                    json!({
                        "status": "staged",
                        "current_version": info["current_version"],
                        "latest_version": latest,
                        "staged_version": staged.version,
                        "staged_path": staged.bin_path.display().to_string(),
                        "reused_existing": staged.reused_existing,
                    }),
                );
            }
            Ok(Err(err)) => {
                any_failed = true;
                results.insert(
                    tool.id().into(),
                    json!({
                        "status": "failed",
                        "current_version": info["current_version"],
                        "latest_version": latest,
                        "error": err,
                    }),
                );
            }
            Err(err) => {
                any_failed = true;
                results.insert(
                    tool.id().into(),
                    json!({
                        "status": "failed",
                        "current_version": info["current_version"],
                        "latest_version": latest,
                        "error": format!("staging task failed: {err}"),
                    }),
                );
            }
        }
    }

    let restart_required = !updated_tools.is_empty();
    let message = if restart_required {
        format!(
            "The new versions of {} are ready. Agents keep working, and Pod starts using them after its next update or restart.",
            updated_tools.join(", ")
        )
    } else if any_failed {
        "Some of the command-line tools could not be updated. Try again.".to_string()
    } else {
        "The command-line tools are up to date.".to_string()
    };
    let reply = json!({
        "ok": !any_failed,
        "updating": false,
        "updated_tools": updated_tools,
        "restart_required": restart_required,
        "tools": results,
        "message": message,
    });
    *app.toolchain_updates
        .last_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reply.clone());
    Ok(Json(reply))
}

/// Optional daily background CLI toolchain check when `host.auto_update` is enabled on a
/// native installation. Never interrupts running turns.
pub fn run(app: &App) {
    if crate::server_update::native_installation(app).is_none() {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(INITIAL_DELAY).await;
        loop {
            if crate::server_update::auto_update_enabled(&app) {
                eprintln!("clarp-host: checking for daily CLI toolchain updates");
                match run_update(&app, &ManagedTool::ALL, true).await {
                    Ok(Json(reply)) => {
                        eprintln!(
                            "clarp-host: daily CLI toolchain check: {}",
                            reply["message"]
                        );
                    }
                    Err(_) => {
                        eprintln!("clarp-host: daily CLI toolchain check skipped or failed");
                    }
                }
            }
            tokio::time::sleep(DAILY_INTERVAL).await;
        }
    });
}
