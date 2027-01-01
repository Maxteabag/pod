//! Host-wide recordings. The feature owns the HTTP routes, audio library and agent tool.
mod audio;
mod calls;
mod cli;
mod discard;
mod finalize;
mod live_agent;
mod review;
mod sessions;
mod store;
pub(crate) mod upload_options;

use super::{EventKinds, FeatureBuild, PodHostFeature};
use crate::{
    bound_privacy::{LeftOut, Reader},
    edge::App,
    modules::Module,
    tools::{ToolAnswer, ToolCall},
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use futures_util::future::BoxFuture;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

pub(crate) use live_agent::chosen_runtime as live_agent_runtime;
pub(super) use live_agent::{JANITOR as LIVE_AGENT, LISTENER as LIVE_LISTENER};
pub const TOOL: &str = "pod-recordings";
pub const CAPABILITIES: &[&str] = &[
    "recordings",
    "recordings_audio_only",
    "recording_janitor",
    "recording_upload_options",
    "recordings_chunked",
    "recording_session_discard",
    calls::CAPABILITY,
    live_agent::CAPABILITY,
    live_agent::SETTINGS_CAPABILITY,
    live_agent::INSPECTOR_CAPABILITY,
];
pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &[],
    prefixes: &["recording."],
    roster_prefixes: &[],
    artifact_types: &[],
};

struct Recordings(Arc<store::Library>);
pub fn build(ctx: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    Ok(Arc::new(Recordings(Arc::new(store::Library::new(
        &ctx.config.data_dir,
    )))))
}
impl PodHostFeature for Recordings {
    fn id(&self) -> &'static str {
        Module::Recordings.key()
    }
    fn capabilities(&self) -> &'static [&'static str] {
        CAPABILITIES
    }
    fn event_kinds(&self) -> &'static EventKinds {
        &EVENT_KINDS
    }
    fn agent_tool(&self) -> Option<&'static str> {
        Some(TOOL)
    }
    fn run_agent_tool<'a>(
        &'a self,
        app: &'a App,
        call: &'a ToolCall,
        reader: &'a Reader,
    ) -> BoxFuture<'a, ToolAnswer> {
        Box::pin(cli::run(app, &call.argv, LeftOut::of(app, reader.clone())))
    }
    fn routes(&self) -> Router<App> {
        Router::new()
            .route("/recordings", get(list).post(audio::create))
            .route(
                "/recordings/upload-options",
                get(upload_options::get_options),
            )
            .route(
                "/recordings/sessions",
                get(sessions::list).post(sessions::create),
            )
            .route(
                "/recordings/sessions/{id}",
                get(sessions::get).delete(discard::discard),
            )
            .route(
                "/recordings/sessions/{id}/chunks/{seq}",
                put(sessions::upload_chunk).layer(DefaultBodyLimit::disable()),
            )
            .route(
                "/recordings/sessions/{id}/finalize",
                post(finalize::finalize),
            )
            .route("/recordings/{id}", get(one).patch(edit).delete(remove))
            .route("/recordings/{id}/audio", get(audio::play))
            .route("/recordings/{id}/keep", post(calls::keep))
            .merge(live_agent::routes())
            .merge(review::routes())
    }
    fn at_start<'a>(&'a self, ctx: &'a super::FeatureContext<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !ctx.app.features.has(Module::Janitors.key()) {
                return;
            }
            let enabled = review::new_library(ctx.app).await;
            if let Err(why) =
                crate::janitors::install_enabled(ctx.app, &[review::NAME.into()], enabled).await
            {
                eprintln!("recording janitor unavailable: {}", why.0);
            }
        })
    }

    fn speech_changed(&self) {
        self.0.speech.notify_one();
    }

    fn janitor_changed(&self, agent_id: &str) {
        if agent_id == review::identity() {
            self.0.decisions.notify_one();
        }
    }

    fn start_workers(&self, ctx: &super::FeatureContext<'_>) {
        if ctx.app.features.has(Module::Janitors.key()) {
            tokio::spawn(review::worker::run(ctx.app.clone()));
        }
    }
    fn service(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        Some(self.0.clone())
    }
}

#[derive(Debug)]
struct Error(StatusCode, Value);
impl Error {
    fn message(&self) -> String {
        self.1
            .get("error")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| self.1.to_string())
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}
fn bad(reason: &str) -> Error {
    Error(StatusCode::BAD_REQUEST, json!({"error": reason}))
}
fn conflict(body: Value) -> Error {
    Error(StatusCode::CONFLICT, body)
}
fn missing() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        json!({"error": "recording not found"}),
    )
}
fn missing_session() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        json!({"error": "recording session not found"}),
    )
}
/// The user threw the take away: nothing more of it is taken, and there is nothing to retry.
fn discarded() -> Error {
    Error(
        StatusCode::GONE,
        json!({"error": "recording session was discarded"}),
    )
}
fn disk(e: impl std::fmt::Display) -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": e.to_string()}),
    )
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        disk(e)
    }
}
type Answer<T> = Result<T, Error>;

#[derive(Serialize, Deserialize)]
struct Recording {
    id: String,
    title: String,
    filename: String,
    original_filename: String,
    file_path: PathBuf,
    mime_type: String,
    size_bytes: u64,
    duration_ms: u64,
    recorded_at_ms: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
    source_device: String,
    notes: String,
    tags: Vec<String>,
    audio_url: String,
    // Read from the columns `kind` and `context_json`, never from the stored body.
    #[serde(skip_deserializing)]
    kind: calls::Kind,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    call: Option<calls::Context>,
}
#[derive(Default, Deserialize)]
struct Filter {
    q: Option<String>,
    tag: Option<String>,
    #[serde(default)]
    kind: calls::Which,
    limit: Option<u32>,
    offset: Option<u32>,
}
#[derive(Serialize)]
struct Page {
    recordings: Vec<Recording>,
    total: u64,
}
#[derive(Default, Deserialize)]
struct Edit {
    title: Option<String>,
    notes: Option<String>,
    tags: Option<Vec<String>>,
    turns_settled: Option<bool>,
}

async fn list(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Query(filter): Query<Filter>,
) -> Answer<Json<Page>> {
    store::list(&app, filter, out).await.map(Json)
}
async fn one(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
) -> Answer<Json<Recording>> {
    store::one(&app, id, out).await.map(Json)
}
async fn edit(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Answer<Json<Recording>> {
    store::edit(&app, id, edit, out).await.map(Json)
}
async fn remove(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    store::remove(&app, id, out).await.map(Json)
}
