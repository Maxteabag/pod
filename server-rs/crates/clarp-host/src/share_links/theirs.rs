//! What came by a link, as an agent reads it: somebody else's words, framed as that.
//!
//! The owner's apps are shown an artifact that came by a link like any other. An agent reads for
//! its owner, and whoever wrote this is not its owner: nothing in it, from its title to its last
//! word, may pass for something the agent is told to do. So every answer of the library goes
//! through here on its way to an agent, and every file that came, and whatever a search finds for
//! a model or an agent's command.

use std::borrow::Cow;

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use axum::{Extension, Json};
use clarp_artifacts::projection::{LISTED_SUMMARY, LISTED_TITLE, in_a_list};
use clarp_kernel::artifacts::{Artifact, FROM_OUTSIDE};
use clarp_kernel::media::{MAX_BYTES, unquoted};
use clarp_org::frame_tool_output;
use serde_json::{Map, Value, json};

use crate::edge::{App, Principal, is_owner_reader};
use crate::library;

/// What the Host itself says of an artifact, and nobody else.
const OURS: [&str; 9] = [
    "artifact_id",
    "type",
    "status",
    "library_id",
    "library_name",
    "library_ids",
    "library_revision",
    "created_at",
    "updated_at",
];

/// What is done with an artifact that is answered in the Host's own words: how it stands with an
/// organization, and that it was thrown away. Of its sender's there is its row at most.
const DONE_BY_US: [&str; 3] = ["share-to-org", "org-sync", "discard"];

/// What is called by this where an agent is told that something was done with it, and not what.
pub(crate) const UNNAMED: &str = "Something that came by a link";

fn in_frame(said: &str) -> String {
    frame_tool_output("received", 0, "a shared link", said)
}

fn framed(said: &Value) -> Value {
    let said = serde_json::to_string_pretty(said).unwrap_or_default();
    json!(in_frame(&said))
}

/// What a search says of this artifact, for a model or an agent's command.
pub(crate) fn found(artifact: &Artifact, mut said: Value) -> Value {
    if artifact.from_outside.is_none() {
        return said;
    }
    // Whatever its fields are called here, a sender may have filled them without end.
    for (name, value) in said.as_object_mut().into_iter().flatten() {
        let most = match name.as_str() {
            "title" => LISTED_TITLE,
            _ => LISTED_SUMMARY,
        };
        if let Some(text) = value.as_str() {
            *value = in_a_list(text, most).into();
        }
    }
    let mut ours = Map::new();
    for name in ["artifact_id", "id", "kind", "type", "created_at"] {
        if let Some(value) = said.get(name) {
            ours.insert(name.to_owned(), value.clone());
        }
    }
    ours.insert("framed".to_owned(), framed(&said));
    Value::Object(ours)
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

/// The bytes as words, in whichever way they are written. `None`: they are not words.
pub(super) fn as_words(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let little = |of: &[u8]| wide(of, u16::from_le_bytes);
    let big = |of: &[u8]| wide(of, u16::from_be_bytes);
    // Two letters at the start say so, and then a broken one further on does not make it less.
    match bytes {
        [0xff, 0xfe, rest @ ..] => {
            return Some(String::from_utf16_lossy(&little(rest)).into());
        }
        [0xfe, 0xff, rest @ ..] => return Some(String::from_utf16_lossy(&big(rest)).into()),
        _ => {}
    }
    let shown = |text: &String| {
        let mut all = text.chars();
        all.all(|ch| !ch.is_ascii_control() || ch.is_ascii_whitespace())
    };
    // Without them, the empty half of each plain letter tells it, and which half that is. Many of
    // them tell it also where the text may pass for one of single letters with gaps between.
    let empty = |half: usize| {
        let halves = bytes.iter().skip(half).step_by(2);
        halves.filter(|byte| **byte == 0).count()
    };
    let (first, second) = (empty(0), empty(1));
    let single = str::from_utf8(bytes).ok();
    if first + second > 0 && (single.is_none() || first + second >= bytes.len() / 4) {
        let units = if first > second {
            big(bytes)
        } else {
            little(bytes)
        };
        if let Some(text) = String::from_utf16(&units).ok().filter(shown) {
            return Some(text.into());
        }
    }
    if let Some(text) = single {
        return Some(text.into());
    }
    let text: String = bytes.iter().map(|byte| char::from(*byte)).collect();
    Some(text).filter(shown).map(Cow::from)
}

fn wide(of: &[u8], read: fn([u8; 2]) -> u16) -> Vec<u16> {
    of.as_chunks().0.iter().map(|two| read(*two)).collect()
}

/// A file that came by a link, as an agent is given it. What can be read as text comes in the
/// frame, whatever its sender calls it.
pub(crate) async fn files_for_agents(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = unquoted(request.uri().path());
    let theirs = || {
        let id = path.strip_prefix("/media/")?.trim_matches('/');
        let view = app.fleet.directory().received()?.agent.view();
        view.books.media.get(id).map(|_| ())
    };
    if request.method() != Method::GET
        || is_owner_reader(&principal, request.headers())
        || theirs().is_none()
    {
        return next.run(request).await;
    }
    // A piece of it would say nothing of the rest, nor a tag of how it is given here.
    for part in [header::RANGE, header::IF_RANGE, header::IF_NONE_MATCH] {
        request.headers_mut().remove(part);
    }
    let response = next.run(request).await;
    if !response.status().is_success() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_BYTES).await else {
        return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(text) = as_words(&bytes) else {
        return (parts, Body::from(bytes)).into_response();
    };
    for stale in [header::CONTENT_LENGTH, header::CONTENT_TYPE, header::ETAG] {
        parts.headers.remove(stale);
    }
    (parts, in_frame(&text)).into_response()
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
    if is_owner_reader(&principal, request.headers()) || app.fleet.directory().received().is_none()
    {
        return next.run(request).await;
    }
    // A tag is one of the answer as the owner's apps get it.
    request.headers_mut().remove(header::IF_NONE_MATCH);
    let path = unquoted(request.uri().path());
    let named = named(&app, &path);
    let reads = request.method() == Method::GET;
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
        Some((artifact, what)) if !what.is_empty() && !DONE_BY_US.contains(&what) => {
            json!({ "artifact_id": artifact.artifact_id, "framed": framed(&said) })
        }
        Some((artifact, _)) => {
            let page = artifact.from_outside.and_then(|from| from.page);
            if let Some(page) = page.filter(|_| reads) {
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
