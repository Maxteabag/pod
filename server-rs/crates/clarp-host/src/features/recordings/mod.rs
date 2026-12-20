//! Host-wide recordings. The feature owns the HTTP routes, tool and transcription queue.
mod audio;
mod cli;
mod store;
mod worker;

use super::{EventKinds, FeatureBuild, FeatureContext, PodHostFeature};
use crate::{
    edge::App,
    modules::Module,
    tools::{ToolAnswer, ToolCall},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::future::BoxFuture;
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Notify;

pub const TOOL: &str = "pod-recordings";
pub const CAPABILITIES: &[&str] = &["recordings"];
pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &[],
    prefixes: &["recording."],
    roster_prefixes: &[],
    artifact_types: &[],
};

struct Recordings(Arc<store::Library>);
pub fn build(_: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    Ok(Arc::new(Recordings(Arc::default())))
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
    fn run_agent_tool<'a>(&'a self, app: &'a App, call: &'a ToolCall) -> BoxFuture<'a, ToolAnswer> {
        Box::pin(cli::run(app, &call.argv))
    }
    fn routes(&self) -> Router<App> {
        Router::new()
            .route("/recordings", get(list).post(audio::create))
            .route("/recordings/{id}", get(one).patch(edit).delete(remove))
            .route("/recordings/{id}/audio", get(audio::play))
            .route("/recordings/{id}/transcript", get(transcript))
            .route("/recordings/{id}/transcribe", post(transcribe))
    }
    fn start_workers(&self, ctx: &FeatureContext<'_>) {
        tokio::spawn(worker::run(ctx.app.clone(), self.0.clone()));
    }
    fn service(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        Some(self.0.clone())
    }
}

#[derive(Debug)]
struct Error(StatusCode, String);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
fn bad(reason: &str) -> Error {
    Error(StatusCode::BAD_REQUEST, reason.into())
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "recording not found".into())
}
fn disk(e: impl std::fmt::Display) -> Error {
    Error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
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
    transcript_status: String,
    transcript_text: String,
    transcript_language: String,
    transcript_error: String,
    audio_url: String,
}
#[derive(Default, Deserialize)]
struct Filter {
    q: Option<String>,
    tag: Option<String>,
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
}

async fn list(State(app): State<App>, Query(filter): Query<Filter>) -> Answer<Json<Page>> {
    store::list(&app, filter).await.map(Json)
}
async fn one(State(app): State<App>, Path(id): Path<String>) -> Answer<Json<Recording>> {
    store::one(&app, id).await.map(Json)
}
async fn edit(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Answer<Json<Recording>> {
    store::edit(&app, id, edit).await.map(Json)
}
async fn remove(State(app): State<App>, Path(id): Path<String>) -> Answer<Json<Value>> {
    store::remove(&app, id).await.map(Json)
}
async fn transcript(State(app): State<App>, Path(id): Path<String>) -> Answer<Json<Value>> {
    let r = store::one(&app, id).await?;
    Ok(Json(
        json!({"id":r.id,"status":r.transcript_status,"text":r.transcript_text,"language":r.transcript_language,"error":r.transcript_error,"updated_at_ms":r.updated_at_ms}),
    ))
}
fn full_bearer(parts: &http::request::Parts) -> bool {
    use crate::edge::{Presented, Principal};
    let presented = parts
        .extensions
        .get::<Presented>()
        .copied()
        .unwrap_or(Presented::Nowhere);
    parts
        .extensions
        .get::<Principal>()
        .is_some_and(|p| crate::voice::central::allowed(p, presented, &parts.headers))
}
async fn transcribe(
    State(app): State<App>,
    Path(id): Path<String>,
    request: axum::extract::Request,
) -> Answer<Json<Recording>> {
    store::enqueue(&app, id, full_bearer(&request.into_parts().0))
        .await
        .map(Json)
}
