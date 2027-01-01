//! What came by a link, as an agent reads it: somebody else's words, framed as that.
//!
//! The owner's apps are shown an artifact that came by a link like any other. An agent reads for
//! its owner, and whoever wrote this is not its owner: nothing in it, from its title to its last
//! word, may pass for something the agent is told to do. So every answer of the library goes
//! through here on its way to an agent.

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use axum::{Extension, Json};
use clarp_kernel::artifacts::{Artifact, FROM_OUTSIDE};
use clarp_org::frame_tool_output;
use serde_json::{Map, Value, json};

use crate::edge::{App, Principal, is_owner_reader};
use crate::library;

/// What the Host itself says of an artifact, and nobody else.
const OURS: [&str; 7] = [
    "artifact_id",
    "type",
    "status",
    "library_id",
    "library_name",
    "created_at",
    "updated_at",
];

fn framed(said: &Value) -> Value {
    let said = serde_json::to_string_pretty(said).unwrap_or_default();
    json!(frame_tool_output("received", 0, "a shared link", &said))
}

/// The row with everything its sender wrote inside the frame.
fn row(mut theirs: Map<String, Value>) -> Value {
    let mut ours: Map<String, Value> = Map::new();
    for name in OURS {
        if let Some(value) = theirs.remove(name) {
            ours.insert(name.to_owned(), value);
        }
    }
    let from = &theirs[FROM_OUTSIDE];
    ours.insert(
        FROM_OUTSIDE.to_owned(),
        json!({ "sent_at": from["sent_at"], "received_at": from["received_at"] }),
    );
    ours.insert("framed".to_owned(), framed(&Value::Object(theirs)));
    Value::Object(ours)
}

fn rows(said: Value) -> Value {
    match said {
        Value::Object(fields) if fields.get(FROM_OUTSIDE).is_some_and(Value::is_object) => {
            row(fields)
        }
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (name, rows(value)))
            .collect::<Map<_, _>>()
            .into(),
        Value::Array(items) => items.into_iter().map(rows).collect(),
        other => other,
    }
}

/// The artifact that came by a link whose address this is, and what of it is asked for.
fn named<'a>(app: &App, path: &'a str) -> Option<(Artifact, &'a str)> {
    let rest = path.strip_prefix("/artifacts/")?;
    let (id, what) = rest.split_once('/').unwrap_or((rest, ""));
    let view = app.fleet.directory().received()?.agent.view();
    let artifact = Artifact::clone(view.books.artifacts.get(id)?);
    Some((artifact, what))
}

/// What a tool of an agent's prints, where it was asked with these words.
pub(crate) fn as_an_agent_reads(app: &App, words: &[String], said: Value) -> Value {
    let about = words.iter().find_map(|id| {
        let view = app.fleet.directory().received()?.agent.view();
        view.books.artifacts.get(id).map(|_| id)
    });
    match about {
        Some(id) => json!({ "artifact_id": id, "framed": framed(&said) }),
        None => rows(said),
    }
}

pub(crate) async fn for_agents(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    mut request: Request,
    next: Next,
) -> Response {
    if request.method() != Method::GET
        || is_owner_reader(&principal, request.headers())
        || app.fleet.directory().received().is_none()
    {
        return next.run(request).await;
    }
    // A tag is one of the answer as the owner's apps get it.
    request.headers_mut().remove(header::IF_NONE_MATCH);
    let path = request.uri().path().to_owned();
    let named = named(&app, &path);
    let response = next.run(request).await;
    let kind = response.headers().get(header::CONTENT_TYPE);
    let json = kind.is_some_and(|kind| kind.as_bytes().starts_with(b"application/json"));
    if !json || !response.status().is_success() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let said = to_bytes(body, usize::MAX).await.ok();
    let Some(mut said) = said.and_then(|said| serde_json::from_slice::<Value>(&said).ok()) else {
        return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let said = match named {
        // What it was, or anything else beneath it, does not say whose it is.
        Some((artifact, what)) if !what.is_empty() => {
            json!({ "artifact_id": artifact.artifact_id, "framed": framed(&said) })
        }
        Some((artifact, _)) => {
            let page = artifact.from_outside.and_then(|from| from.page);
            if let Some(page) = page {
                let text = library::page_of(&app, &page).await;
                said["artifact"]["content"] = json!(text);
                if let Some(row) = said["artifact"].as_object_mut() {
                    row.remove("payload");
                }
            }
            rows(said)
        }
        None => rows(said),
    };
    for stale in [header::CONTENT_LENGTH, header::CONTENT_TYPE, header::ETAG] {
        parts.headers.remove(stale);
    }
    (parts, Json(said)).into_response()
}
