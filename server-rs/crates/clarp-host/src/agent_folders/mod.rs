//! An agent's portable definition. Preview never creates a session or runs a file.
mod definition;
mod local;
pub(crate) mod removal;
pub(crate) use definition::{Reviewed, decode, folder, initial, unzip};
pub(crate) use local::{ensure, materialize, standing, start, warning};

use crate::bound_privacy::{self, Reader};
use crate::edge::{ApiError, App, Principal};
use crate::features::plugins::{package, personal};
use crate::fleet::AgentRecord;
use axum::{
    Json, Router,
    extract::{FromRequestParts, Path},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::{StatusCode, request::Parts};
use package::Files;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

type Result<T> = std::result::Result<T, ApiError>;
type Reply = Result<Json<Value>>;
fn bad(s: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, s)
}
fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "agent_definition_changed")
}
fn disk(_: impl std::fmt::Display) -> ApiError {
    ApiError::retryable(StatusCode::SERVICE_UNAVAILABLE, "agent_folder_unavailable")
}

struct Caller(App, Reader);
impl FromRequestParts<App> for Caller {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let who = parts
            .extensions
            .get::<Principal>()
            .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "personal_access_required"))?;
        Ok(Self(app.clone(), personal(app, who, &parts.headers).await?))
    }
}
pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/agent-folders/preview", post(preview))
        .route("/agent-folders/{session}/removal", post(removal::preview))
        .route("/agent-folders/add", post(add))
        .route("/agent-folders/{session}", get(show))
        .route("/agent-folders/{session}/make", post(make))
        .route("/agent-folders/{session}/export", post(export))
}
fn record(c: &Caller, session: &str) -> Result<AgentRecord> {
    c.0.fleet
        .directory()
        .by_session(session)
        .filter(|m| {
            m.record.org_id.is_none()
                && !m.record.is_janitor
                && bound_privacy::may_read(&c.1, &m.record)
        })
        .map(|m| m.record.clone())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "agent_not_found"))
}
async fn make(c: Caller, Path(session): Path<String>) -> Reply {
    let r = record(&c, &session)?;
    tokio::task::spawn_blocking(move || {
        let path = ensure(&c.0.config.data_dir, &r)?;
        Ok(Json(json!({"path":path,"session":session})))
    })
    .await
    .map_err(disk)?
}
async fn show(c: Caller, Path(session): Path<String>) -> Reply {
    let r = record(&c, &session)?;
    tokio::task::spawn_blocking(move || Ok(Json(local::read(&c.0, &r)?.view())))
        .await
        .map_err(disk)?
}
#[derive(Deserialize)]
struct Approval {
    digest: String,
}
async fn export(c: Caller, Path(session): Path<String>, Json(seen): Json<Approval>) -> Reply {
    let r = record(&c, &session)?;
    tokio::task::spawn_blocking(move || {
        let current = local::read(&c.0, &r)?;
        if current.digest != seen.digest {
            return Err(conflict());
        }
        let archive = package::archive(current.files).map_err(bad)?;
        Ok(Json(
            json!({"archive":STANDARD.encode(archive),"digest":current.digest}),
        ))
    })
    .await
    .map_err(disk)?
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Input {
    Folder { files: Files },
    File { archive: String },
}
impl Input {
    async fn read(self) -> Result<Reviewed> {
        tokio::task::spawn_blocking(move || {
            Reviewed::parse(match self {
                Input::Folder { files } => files,
                Input::File { archive } => unzip(&archive)?,
            })
        })
        .await
        .map_err(disk)?
    }
}
async fn preview(_: Caller, Json(input): Json<Input>) -> Reply {
    let reviewed = input.read().await?;
    tokio::task::spawn_blocking(move || Ok(Json(reviewed.view())))
        .await
        .map_err(disk)?
}

#[derive(Deserialize)]
struct Add {
    digest: String,
    request_id: String,
    backend: String,
    name: Option<String>,
    #[serde(flatten)]
    input: Input,
}

fn install_dashboard(root: PathBuf, id: &str, source: &Reviewed) -> Result<()> {
    let Some(spec) = source.text.get("dashboard/dashboard.json") else {
        return Ok(());
    };
    let page = format!("agent-{id}");
    let dest = root.join(&page);
    let req = clarp_dashboards::store::parse_upsert(spec.as_bytes())?;
    let files = source
        .files
        .iter()
        .filter_map(|(path, value)| {
            let rel = path.strip_prefix("dashboard/")?;
            (rel != "dashboard.json").then(|| (rel.to_owned(), value.clone()))
        })
        .collect::<Files>();
    std::fs::create_dir_all(&root).map_err(disk)?;
    if !dest.exists() {
        materialize(&dest, &files)?;
    }
    if dest.is_symlink() {
        return Err(conflict());
    }
    clarp_dashboards::store::upsert(&root, &page, req, Some(id.to_string()))?;
    Ok(())
}

// One receipt per add action, independent of the source digest. A second
// preview can create a second copy. A retry continues with the original IDs.
static ADD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
async fn add(Caller(app, reader): Caller, Json(input): Json<Add>) -> Reply {
    let source = input.input.read().await?;
    if source.digest != input.digest {
        return Err(conflict());
    }
    if input.request_id.len() != 32
        || !input.request_id.bytes().all(|c| c.is_ascii_hexdigit())
        || input.backend.trim().is_empty()
    {
        return Err(bad("request_id and backend required"));
    }
    let name = input.name.unwrap_or_else(|| source.manifest.name.clone());
    let _guard = ADD.lock().await;
    let dir = app.config.data_dir.clone();
    let hash = format!(
        "{:x}",
        Sha256::digest(format!("pod-agent/{}", input.request_id))
    );
    let id = hash[..16].to_owned();
    // A delayed retry can outlive a partially completed import and its removal.
    // Only a fresh preview may give the user another copy.
    if app.fleet.directory().gone.contains_key(&id) {
        return Err(conflict());
    }
    let stamp = json!([hash, source.digest, name, input.backend]).to_string();
    let path = local::location(&dir, &id)?;
    let receipt = dir.join("agent-folder-receipts").join(&id);
    let done = receipt.join("complete");
    let before = app.anyone(&id);
    if receipt.exists() {
        if std::fs::read_to_string(receipt.join("approval")).map_err(disk)? != stamp {
            return Err(conflict());
        }
        if done.exists() {
            let member = before.ok_or_else(conflict)?;
            if !bound_privacy::may_read(&reader, &member.record) {
                return Err(conflict());
            }
            return Ok(Json(
                json!({"session":member.record.session,"name":member.record.persona,"agent_id":id,"skill_warning":warning(&dir,&id,&member.record.backend)}),
            ));
        }
    } else {
        if before.is_some() || path.exists() {
            return Err(conflict());
        }
        std::fs::create_dir_all(&receipt).map_err(disk)?;
        std::fs::write(receipt.join("approval"), stamp).map_err(disk)?;
    }
    if !path.exists() {
        let dest = path.clone();
        let files = source.files.clone();
        tokio::task::spawn_blocking(move || materialize(&dest, &files))
            .await
            .map_err(disk)??;
    } else if folder(&path).map_err(bad)? != source.files {
        return Err(conflict());
    }
    let mut fields = serde_json::Map::new();
    fields.insert("name".into(), json!(name));
    fields.insert("backend".into(), json!(input.backend));
    fields.insert("personality".into(), json!(source.manifest.personality));
    if !source.manifest.voice_id.is_empty() {
        fields.insert("voice_id".into(), json!(source.manifest.voice_id));
    }
    if let Some(avatar) = source.files.get("picture.png") {
        fields.insert("avatar_base64".into(), json!(avatar));
    }
    let making = crate::edge::Making {
        agent_id: Some(id.clone()),
        reader,
        ..Default::default()
    };
    if let Err((status, value)) = crate::edge::make_with_origin(&app, &fields, &making, true).await
    {
        // A rejected setup has not launched anything. Keep a partial creation
        // only if the fleet already accepted it and a retry must finish it.
        if app.anyone(&id).is_none() && status.is_client_error() {
            std::fs::remove_dir_all(&path).map_err(disk)?;
            std::fs::remove_dir_all(&receipt).map_err(disk)?;
        }
        return Err(ApiError::custom(status, "agent_not_created", value));
    }
    let member = app.anyone(&id).ok_or_else(conflict)?;
    let r = &member.record;
    if source.files.contains_key("dashboard/dashboard.json") {
        std::fs::write(receipt.join("dashboard"), []).map_err(disk)?;
    }
    install_dashboard(dir.join("dashboards"), &id, &source)?;
    if let Some(task) = &source.manifest.schedule {
        let made = clarp_schedules::Made {
            agent: Some((&id, &r.session)),
            named: &id,
            name: &task.name,
            cron: &task.cron,
            prompt: &task.prompt,
            enabled: true,
        };
        app.schedules
            .ask(&app, |book, now| {
                book.create_on_clock(&made, &id, now, task.clock == definition::Clock::Local)
                    .map(|_| ())
            })
            .await?
            .map_err(bad)?;
    }
    if let Some(text) = source.text.get("first.md").filter(|s| !s.trim().is_empty())
        && !crate::admin_tool::delayed::send_local(
            &app,
            &format!("agent-folder-{hash}"),
            r,
            text.clone(),
        )
        .await
    {
        return Err(ApiError::retryable(
            StatusCode::SERVICE_UNAVAILABLE,
            "first_prompt_pending",
        ));
    }
    std::fs::write(done, []).map_err(disk)?;
    Ok(Json(
        json!({"session":r.session,"name":r.persona,"agent_id":id,"skill_warning":warning(&dir,&id,&r.backend)}),
    ))
}
