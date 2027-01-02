//! Who one agent is, as its user reads and edits it: how it speaks and the picture it wears.
//!
//! An agent has its own copy of both (`AgentRecord`), so an edit changes that agent and neither
//! the contact it was made from nor another agent of that contact. Its name is changed by
//! `POST /agent-rename` and its voice by `POST /agent-voice`.

use axum::body::Bytes;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use clarp_kernel::kept_portraits::{self as kept, Portrait};
use clarp_kernel::{personas as rules, portraits, python};
use serde_json::{Value, json};

use crate::controls::MutationCaller;
use crate::edge::{self, ApiError, App, Principal};
use crate::fleet::{AgentRecord, Amend, picture_name};
use crate::personas::{OF_AGENTS, declined, there, worn};

type Answered = Result<Json<Value>, ApiError>;

const NOTHING_SAID: &str = "personality or avatar_base64 required";
const NO_KNOWN_PICTURE: &str = "The picture is not a JPEG, PNG, GIF or WebP. Nothing was saved.";

fn bad(why: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, why)
}

/// An agent as its user edits it. It speaks as its contact where it has no words of its own;
/// `avatar_url` is the picture of its own, empty where it has none.
fn told(record: &AgentRecord) -> Value {
    let personality = match python::strip(&record.personality) {
        "" => rules::personality(&record.persona),
        own => own,
    };
    let avatar_url = record.avatar.as_deref().map_or_else(String::new, |digest| {
        portraits::address(OF_AGENTS, &record.agent_id, rules::version(digest))
    });
    json!({
        "session": record.session,
        "agent_id": record.agent_id,
        "name": record.persona,
        "personality": personality,
        "voice_id": record.voice_id,
        "avatar_url": avatar_url,
    })
}

/// `GET /agent-profile?session=`.
async fn read(
    State(app): State<App>,
    Query(asked): Query<std::collections::HashMap<String, String>>,
) -> Answered {
    let session = asked.get("session").map_or("", |said| said.trim());
    let directory = app.fleet.directory();
    let member = directory.by_session(session);
    let member = member.ok_or_else(|| declined(kept::UNKNOWN_SESSION))?;
    Ok(Json(told(&member.record)))
}

/// A field that is text where it is said at all.
fn said<'a>(
    asked: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ApiError> {
    match asked.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(bad(&format!("{key} must be text"))),
    }
}

/// `POST /agent-profile` with `{session, personality?, avatar_base64?}`: what is left out stays,
/// and an empty picture is none. All of it is kept in one write, or nothing and it is said why.
async fn change(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Answered {
    let asked = crate::personas::object(&body)?;
    let session = edge::body_text(&asked, "session")?;
    if session.is_empty() {
        return Err(bad("session required"));
    }
    MutationCaller::changing(&app, &principal, &headers, session, "POST /agent-profile").await?;
    let personality = said(&asked, "personality")?.map(python::strip);
    let personality = personality.map(rules::whole_personality).transpose();
    let personality = personality.map_err(bad)?.map(str::to_owned);
    let picture = rules::picture(said(&asked, "avatar_base64")?.unwrap_or("")).map_err(bad)?;
    if personality.is_none() && picture.is_none() {
        return Err(bad(NOTHING_SAID));
    }

    let _gallery = crate::portrait_generation::GALLERY_WRITE.lock().await;
    let directory = app.fleet.directory();
    let member = directory.by_session(session);
    let record = &member
        .ok_or_else(|| declined(kept::UNKNOWN_SESSION))?
        .record;
    if record.org_id.is_none() && !record.is_janitor {
        crate::agent_folders::ensure(&app.config.data_dir, record)?;
    }
    let pictured = match picture {
        Some((bytes, digest)) => Some(pictured(&app, record, bytes, digest).await?),
        None => None,
    };
    let repictured = pictured.is_some();
    let change = Amend::Profile {
        personality,
        pictured,
    };
    let amended = app.fleet.amend(record.agent_id.clone(), change).await?;
    let record = amended.map_err(|_| declined(kept::UNKNOWN_SESSION))?;
    if repictured {
        let news = json!({ "type": "agent-roster", "kind": "portrait-selected", "session": record.session });
        app.hub.publish(news, app.clock.now_ms());
    }
    Ok(Json(told(&record)))
}

/// The agent's portraits with this picture among them, and its digest. The picture it wore is
/// kept beside it, so that the user can go back to it.
async fn pictured(
    app: &App,
    record: &AgentRecord,
    bytes: Vec<u8>,
    digest: String,
) -> Result<(Vec<Portrait>, String), ApiError> {
    let kind = kept::picture_kind(&bytes).ok_or_else(|| bad(NO_KNOWN_PICTURE))?;
    crate::personas::gallery_ready(&app.fleet, app.blobs.as_ref(), record).await?;
    let worn = worn(app, record);
    let wears = worn.as_ref().map(|(digest, kind)| (digest.as_str(), *kind));
    let made = (record.agent_id.as_str(), record.created_at_ms);
    let mut rows = record.portraits.clone();
    kept::before_a_change(&mut rows, made, wears, there(app)).map_err(declined)?;
    let (blobs, name) = (app.blobs.clone(), picture_name(&digest));
    let put = tokio::task::spawn_blocking(move || blobs.put(&name, &bytes)).await;
    if !matches!(put, Ok(Ok(()))) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The picture could not be kept. Nothing was saved.",
        ));
    }
    let given = Portrait {
        portrait_id: kept::worn_id(&record.agent_id, &digest),
        media_asset_id: None,
        sha256: digest.clone(),
        mime_type: kind.to_owned(),
        created_by: clarp_kernel::control::USER.to_owned(),
        created_at: app.clock.now_ms(),
    };
    kept::keep(&mut rows, given, record.avatar.as_deref()).map_err(declined)?;
    Ok((rows, digest))
}

pub fn routes() -> Router<App> {
    Router::new().route("/agent-profile", get(read).post(change))
}
