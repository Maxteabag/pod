//! Vocabulary administration publishes the complete kernel book through the fleet.
//! Compiled clip and stream runs are separate records in the kept store.
use crate::bound_privacy::LeftOut;
use crate::edge::{ApiError, App};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri},
    response::Response,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::collections::HashMap;
pub(crate) mod audio;
mod compile;
mod curator;
mod port;
pub(crate) mod store;
pub(crate) mod workspace;
pub(crate) use compile::{compile, stream_run};
pub use port::VocabularyPort;
pub(crate) use store::Desk;

/// What an agent is told of a read: without the runs and assignments of an agent it may not
/// read, and nothing of a run that is such an agent's. The words the user wrote down are of the
/// whole Host.
fn without_private(action: &str, mut told: Value, out: &LeftOut) -> Result<Value, ApiError> {
    if !out.anything() {
        return Ok(told);
    }
    let said = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    match action {
        "run" | "preview" => {
            let session = said(&told, "session");
            // A preview for no agent is made of the Host's own words.
            let of_nobody = action == "preview" && session.is_empty();
            if !of_nobody && !out.reads(&session) {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    crate::bound_privacy::REFUSED,
                ));
            }
        }
        "runs" => {
            if let Some(rows) = told["runs"].as_array_mut() {
                rows.retain(|row| out.reads(&said(row, "session")));
            }
        }
        "assignments" | "profile" => {
            if let Some(rows) = told["assignments"].as_array_mut() {
                rows.retain(|row| {
                    let agent = said(row, "agent_id");
                    agent.is_empty() || out.reads(&agent)
                });
            }
        }
        _ => {}
    }
    Ok(told)
}

async fn view<P: VocabularyPort>(
    State(port): State<P>,
    Extension(out): Extension<LeftOut>,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    if uri.path() == "/vocab/preview" {
        let word = |k: &str| query.get(k).map_or("", String::as_str);
        let told = port
            .preview(word("session").into(), word("model").into())
            .await?;
        return without_private("preview", told, &out).map(Json);
    }
    let action = uri.path().trim_start_matches("/vocab/");
    let told = port.perform(action.into(), json!(query), false).await?;
    without_private(action, told, &out).map(Json)
}

async fn edit<P: VocabularyPort>(
    State(port): State<P>,
    uri: Uri,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let data: Value = serde_json::from_slice(&body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "bad json"))?;
    port.perform(uri.path().trim_start_matches("/vocab/").into(), data, true)
        .await
        .map(Json)
}

/// Compatibility only. Never read credentials or persist these settings.
async fn retired_judgments() -> Json<Value> {
    Json(json!({
        "ok":true, "retired":true, "sites":[],
        "settings":{"enabled":false,"sites":{},"credential":"","credential_present":false,
            "timeout_ms":900,"breaker_open_seconds":0.0,"provider":"auto","model":"",
            "effective_provider":null,"effective_model":null},
        "defaults":{"enabled":false,"timeout_ms":900,"provider":"auto","model":""},
        "limits":{"timeout_ms":[100,30000]},"available_providers":[],"recommended_models":{}
    }))
}

async fn ignore_judgment_settings(body: Bytes) -> Result<Json<Value>, ApiError> {
    if !serde_json::from_slice::<Value>(&body).is_ok_and(|v| v.is_object()) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad json"));
    }
    Ok(retired_judgments().await)
}

async fn get_transcription_audio<P: VocabularyPort>(
    State(port): State<P>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let trace = query.get("trace_id").cloned().unwrap_or_default();
    let (meta, bytes) = port
        .load_retained_audio(trace)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no retained audio for that trace"))?;
    let range = crate::media::header_text(&headers, "range");
    port::audio_response(&meta, bytes, &range)
}

/// Generic SOLID router for vocabulary administration, judgment settings, and retained audio.
pub fn routes_for<P: VocabularyPort>() -> Router<P> {
    let mut routes = Router::new()
        .route(
            "/judgments/settings",
            get(retired_judgments).post(ignore_judgment_settings),
        )
        .route("/transcription-audio", get(get_transcription_audio::<P>));
    for path in ["/vocab/packs", "/vocab/terms", "/vocab/profiles"] {
        routes = routes.route(path, get(view::<P>).post(edit::<P>));
    }
    for path in [
        "/vocab/profile",
        "/vocab/assignments",
        "/vocab/runs",
        "/vocab/run",
        "/vocab/preview",
    ] {
        routes = routes.route(path, get(view::<P>));
    }
    for path in [
        "/vocab/packs/update",
        "/vocab/packs/delete",
        "/vocab/terms/update",
        "/vocab/terms/delete",
        "/vocab/profiles/delete",
        "/vocab/profiles/workspace",
        "/vocab/profiles/packs",
        "/vocab/profiles/packs/remove",
        "/vocab/assign",
        "/vocab/unassign",
    ] {
        routes = routes.route(path, post(edit::<P>));
    }
    routes
}

pub fn routes() -> Router<App> {
    routes_for::<App>()
}
