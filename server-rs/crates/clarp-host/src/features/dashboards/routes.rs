//! The `/dashboards*` routes, and the running of a dashboard's commands.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Extension, Path as AxumPath, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_dashboards::payload::{self, Ran};
use clarp_dashboards::{
    ActionRequest, Dashboard, INVALID_ID, UpsertRequest, discover, requested_id, store,
};
use clarp_kernel::media::{self, Part};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::bound_privacy::{LeftOut, others_thing};
use crate::edge::{ApiError, App, Presented};
use crate::features::plugins::dashboard as installed;

/// The refusal of a bad id on the routes that change or read beside a dashboard.
const INVALID_ID_SHORT: &str = "invalid dashboard id";

/// Narrow SOLID port inverting the `/dashboards*` HTTP router from concrete Host storage
/// and shell execution so routes can be tested in-memory with zero disk I/O.
pub(crate) trait DashboardsPort: Clone + Send + Sync + 'static {
    fn list_dashboards(&self, out: LeftOut) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn get_dashboard(&self, id: String, out: LeftOut) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn put_dashboard(
        &self,
        id: String,
        req: UpsertRequest,
        out: LeftOut,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn delete_dashboard(&self, id: String, out: LeftOut) -> BoxFuture<'_, Result<(), ApiError>>;
    fn run_action(
        &self,
        id: String,
        req: ActionRequest,
        out: LeftOut,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn read_asset(
        &self,
        id: String,
        rel_path: String,
        out: LeftOut,
    ) -> BoxFuture<'_, Result<(Vec<u8>, &'static str), ApiError>>;
}

pub(crate) fn routes_for<P: DashboardsPort>() -> Router<P> {
    Router::new()
        .route("/dashboards", get(list_dashboards::<P>))
        .route(
            "/dashboards/{id}",
            get(get_dashboard::<P>)
                .put(put_dashboard::<P>)
                .delete(delete_dashboard::<P>),
        )
        .route("/dashboards/{id}/action", post(run_action::<P>))
        .route("/dashboards/{id}/assets/{*path}", get(get_asset::<P>))
}

pub(super) fn routes() -> Router<App> {
    routes_for::<App>()
}

/// Whether the answer has what this dashboard says: its maker is one this reader reads.
fn reads(out: &LeftOut, found: &Dashboard) -> bool {
    out.reads_made_by(found.manifest.maker.as_deref())
}

/// Refuses a change of a dashboard made across the line between organizations, and a run of its
/// command.
fn may_change(root: &Path, id: &str, out: &LeftOut) -> Result<(), ApiError> {
    match clarp_dashboards::find_one(root, id) {
        Some(found) if !out.changes_made_by(found.manifest.maker.as_deref()) => {
            Err(others_thing("dashboard"))
        }
        _ => Ok(()),
    }
}

/// The refusal of a dashboard whose maker this reader may not read, or cannot be told.
fn withheld() -> ApiError {
    let message = "This dashboard was made by a private agent, or before the Host kept who made \
                   it. Its owner can open it; saving it again keeps who made it.";
    let body = json!({ "error": crate::bound_privacy::REFUSED, "message": message });
    ApiError::custom(StatusCode::FORBIDDEN, message, body)
}

fn dashboards_root(app: &App) -> PathBuf {
    app.config.data_dir.join("dashboards")
}

/// What becomes of a command that takes longer than it may.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Late {
    /// It is ended with all it started: it only draws, and is run again at the next look.
    Ended,
    /// It goes on by itself: it does what the user asked for, and may be half-way.
    LeftRunning,
}

/// How long a dashboard's command may take.
const WITHIN: Duration = Duration::from_secs(clarp_dashboards::COMMAND_TIMEOUT_SECS);

/// Runs a dashboard's command under `sh -lc` and waits for it, `within` at most.
async fn run_shell(
    command: &str,
    cwd: &Path,
    envs: &[(&str, String)],
    (within, late): (Duration, Late),
) -> Result<Ran, String> {
    let mut cmd = crate::child::asynchronous("sh");
    cmd.arg("-lc")
        .arg(command)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if late == Late::Ended {
        cmd.process_group(0);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let not_run = |e: std::io::Error| format!("failed to run dashboard command: {e}");
    let child = cmd.spawn().map_err(not_run)?;
    let group = child.id().and_then(|id| i32::try_from(id).ok());
    let Ok(output) = tokio::time::timeout(within, child.wait_with_output()).await else {
        if late == Late::Ended
            && let Some(group) = group
        {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(group),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        return Err(format!(
            "dashboard command timed out after {}s",
            within.as_secs()
        ));
    };
    let output = output.map_err(not_run)?;
    let mut stdout = output.stdout;
    stdout.truncate(clarp_dashboards::MAX_OUTPUT_BYTES);
    let mut stderr = output.stderr;
    stderr.truncate(clarp_dashboards::MAX_STDERR_BYTES);
    Ok(Ran {
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        ok: output.status.success(),
    })
}

pub(in crate::features) async fn render_own(
    app: &App,
    id: &str,
    dir: &Path,
) -> Result<String, ApiError> {
    let envs = [
        ("CLARP_DASHBOARD_ID", id.to_string()),
        (
            "CLARP_DATA_DIR",
            app.config.data_dir.to_string_lossy().to_string(),
        ),
    ];
    let result = run_shell("sh ./page.sh", dir, &envs, (WITHIN, Late::Ended))
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Could not run dashboard generator"))?;
    if !result.ok {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The dashboard generator failed",
        ));
    }
    Ok(result.stdout)
}

fn found(root: &Path, id: &str) -> Result<Dashboard, ApiError> {
    clarp_dashboards::find_one(root, id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "dashboard not found"))
}

async fn load_dashboard_host(app: &App, id: String, out: &LeftOut) -> Result<Value, ApiError> {
    let root = dashboards_root(app);
    let found = match installed::visible(app)
        .await?
        .into_iter()
        .find(|p| p.id == id)
    {
        Some(page) => page,
        None => found(&root, &id)?,
    };
    if crate::agent_folders::removal::stopped(app, &found) || !reads(out, &found) {
        return Err(withheld());
    }
    let ran = match found.manifest.command() {
        Some(cmd) => {
            let envs = [
                ("CLARP_DASHBOARD_ID", id),
                (
                    "CLARP_DATA_DIR",
                    app.config.data_dir.to_string_lossy().to_string(),
                ),
            ];
            Some(run_shell(cmd, &found.working_dir(&root), &envs, (WITHIN, Late::Ended)).await)
        }
        None => None,
    };
    Ok(payload::dashboard(&root, found, ran))
}

impl DashboardsPort for App {
    fn list_dashboards(&self, out: LeftOut) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let root = dashboards_root(self);
            let mut all = clarp_dashboards::discover_all(&root);
            for page in installed::visible(self).await? {
                all.retain(|p| p.id != page.id);
                all.push(page);
            }
            // Removed pages are gone even if disk cleanup is still pending.
            all.retain(|found| !crate::agent_folders::removal::stopped(self, found));
            Ok(payload::list(&root, &all, |found| reads(&out, found)))
        })
    }

    fn get_dashboard(&self, id: String, out: LeftOut) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move { load_dashboard_host(self, id, &out).await })
    }

    fn put_dashboard(
        &self,
        id: String,
        req: UpsertRequest,
        out: LeftOut,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let root = dashboards_root(self);
            if installed::claimed(self, &id) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "Remove the installed dashboard plugin first",
                ));
            }
            may_change(&root, &id, &out)?;
            store::upsert(&root, &id, req, out.writer())?;
            // Written, and something of a maker the writer may not read is still in it.
            if !reads(&out, &found(&root, &id)?) {
                return Ok(payload::withheld(&id));
            }
            load_dashboard_host(self, id, &out).await
        })
    }

    fn delete_dashboard(&self, id: String, out: LeftOut) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            let root = dashboards_root(self);
            if installed::claimed(self, &id) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "Remove the installed dashboard plugin first",
                ));
            }
            may_change(&root, &id, &out)?;
            store::delete(&root, &id)?;
            Ok(())
        })
    }

    fn run_action(
        &self,
        id: String,
        req: ActionRequest,
        out: LeftOut,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let root = dashboards_root(self);
            if let Some(reply) = installed::action(self, &id, &out, &req).await? {
                return Ok(reply);
            }
            may_change(&root, &id, &out)?;
            let found = found(&root, &id)?;
            if crate::agent_folders::removal::stopped(self, &found) {
                return Err(withheld());
            }
            let Some(cmd) = found.manifest.action_command() else {
                return Ok(payload::acknowledged(&req));
            };
            let payload_str =
                serde_json::to_string(&req.payload).unwrap_or_else(|_| "{}".to_string());
            let envs = [
                ("CLARP_DASHBOARD_ID", id),
                ("CLARP_ACTION", req.action.clone()),
                ("CLARP_PAYLOAD", payload_str),
                (
                    "CLARP_DATA_DIR",
                    self.config.data_dir.to_string_lossy().to_string(),
                ),
            ];
            match run_shell(
                cmd,
                &found.working_dir(&root),
                &envs,
                (WITHIN, Late::LeftRunning),
            )
            .await
            {
                Ok(ran) if !reads(&out, &found) => Ok(json!({
                    "ok": ran.ok, "action": req.action, "words_withheld": true,
                })),
                Ok(ran) => Ok(payload::action(&req, ran)),
                Err(why) => Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why)),
            }
        })
    }

    fn read_asset(
        &self,
        id: String,
        rel_path: String,
        out: LeftOut,
    ) -> BoxFuture<'_, Result<(Vec<u8>, &'static str), ApiError>> {
        Box::pin(async move {
            if installed::claimed(self, &id) {
                return Err(withheld());
            }
            if out.anything() && !reads(&out, &found(&dashboards_root(self), &id)?) {
                return Err(withheld());
            }
            let file = store::asset(&dashboards_root(self), &id, &rel_path)?;
            let bytes = std::fs::read(&file).map_err(|_| {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "failed reading asset")
            })?;
            Ok((bytes, discover::content_type_for(&file)))
        })
    }
}

/// `GET /dashboards` — list all custom dashboards served by this Host; of one made by an agent
/// the reader may not read, its id alone.
async fn list_dashboards<P: DashboardsPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
) -> Result<Json<Value>, ApiError> {
    port.list_dashboards(out).await.map(Json)
}

/// `GET /dashboards/{id}` — load a custom dashboard's live payload (`spec` or `html`).
async fn get_dashboard<P: DashboardsPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = requested_id(&id, INVALID_ID)?;
    port.get_dashboard(id, out).await.map(Json)
}

/// `PUT /dashboards/{id}` — create or update a dashboard under `<data_dir>/dashboards/<id>/`;
/// with `?validate_only=1` only check a native one's `spec`, and write and run nothing.
async fn put_dashboard<P: DashboardsPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
    AxumPath(id): AxumPath<String>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let id = requested_id(&id, INVALID_ID)?;
    let req = store::parse_upsert(&body)?;
    if crate::render_spec::validate_only(query.as_deref()) {
        return Ok(Json(payload::validation(&req)?));
    }
    port.put_dashboard(id, req, out).await.map(Json)
}

/// `DELETE /dashboards/{id}` — delete a custom dashboard.
async fn delete_dashboard<P: DashboardsPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let id = requested_id(&id, INVALID_ID_SHORT)?;
    port.delete_dashboard(id.clone(), out).await?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

/// `POST /dashboards/{id}/action` — invoke a dashboard's `action_command`.
async fn run_action<P: DashboardsPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let id = requested_id(&id, INVALID_ID_SHORT)?;
    let req: ActionRequest = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")))?;
    port.run_action(id, req, out).await.map(Json)
}

/// `GET /dashboards/{id}/assets/{*path}` — serve static files inside a directory dashboard
/// with strict sandboxing headers so uploaded HTML/SVG/JS never executes with Host origin
/// privileges.
async fn get_asset<P: DashboardsPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
    AxumPath((id, rel_path)): AxumPath<(String, String)>,
    presented: Option<Extension<Presented>>,
    req_headers: HeaderMap,
) -> Result<Response, ApiError> {
    if matches!(presented, Some(Extension(Presented::Address))) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "send the credential in a header or cookie, not the URL",
        ));
    }
    let id = requested_id(&id, INVALID_ID_SHORT)?;
    let (bytes, content_type) = port.read_asset(id, rel_path, out).await?;
    let total = bytes.len() as u64;
    let range = req_headers
        .get(header::RANGE)
        .and_then(|h| h.to_str().ok())
        .map_or(Part::Whole, |s| media::byte_range(s, total));

    let mut response = match range {
        Part::Missing => {
            let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, val);
            }
            resp
        }
        Part::Whole => (StatusCode::OK, bytes).into_response(),
        Part::Bytes { first, last } => {
            let slice = bytes[first as usize..=last as usize].to_vec();
            let mut resp = (StatusCode::PARTIAL_CONTENT, slice).into_response();
            if let Ok(val) = HeaderValue::from_str(&format!("bytes {first}-{last}/{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, val);
            }
            resp
        }
    };
    let headers = response.headers_mut();
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    Ok(response)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_that_draws_is_ended_when_it_is_late_and_one_that_acts_goes_on() {
        let dir = std::env::temp_dir().join(format!("clarp-late-command-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let within = Duration::from_millis(300);
        for (late, name) in [(Late::Ended, "drawn"), (Late::LeftRunning, "acted")] {
            // The work is a child of the shell's, as a script's is.
            let command = format!("(sleep 1; echo x > {name}) & wait");
            let ran = run_shell(&command, &dir, &[], (within, late)).await;
            assert!(ran.unwrap_err().contains("timed out"));
        }
        let acted = dir.join("acted");
        for _ in 0..100 {
            if acted.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(acted.exists());
        assert!(!dir.join("drawn").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
