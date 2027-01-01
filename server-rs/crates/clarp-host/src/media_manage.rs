//! Gallery routes and recovery for the media writer.
//!
//! A picture that is deleted leaves the gallery at once. Its bytes go with it unless an artifact
//! shows it, now or in a revision it can go back to: then they stay until the last such artifact
//! is discarded, and the answer names one of them.

use std::collections::{BTreeSet, HashMap};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::gallery::{self, Image, Refusal};
use clarp_kernel::media::Asset;
use serde_json::{Value, json};

use crate::bound_privacy::Reader;
use crate::edge::{ApiError, App, Principal, principal_name};
use crate::fleet::Directory;
use crate::gallery::Failure;
use crate::library::kept_page;

pub enum Denied {
    Error(ApiError),
    Gone { id: String, at: i64 },
}

impl From<ApiError> for Denied {
    fn from(error: ApiError) -> Self {
        Self::Error(error)
    }
}

impl IntoResponse for Denied {
    fn into_response(self) -> Response {
        match self {
            Self::Error(error) => error.into_response(),
            Self::Gone { id, at } => (
                StatusCode::GONE,
                Json(json!({"error": "removed", "asset_id": id, "deleted_at": at})),
            )
                .into_response(),
        }
    }
}

pub(crate) fn error(id: &str, failure: Failure) -> Denied {
    let status = match failure {
        Failure::Refused(Refusal::Removed(at)) => {
            return Denied::Gone {
                id: id.to_owned(),
                at,
            };
        }
        Failure::Refused(Refusal::Unknown) => StatusCode::NOT_FOUND,
        Failure::Refused(Refusal::NotImage) => StatusCode::UNPROCESSABLE_ENTITY,
        Failure::Refused(_) => StatusCode::BAD_REQUEST,
        Failure::Taken => StatusCode::CONFLICT,
        Failure::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
        Failure::Busy | Failure::Stopped | Failure::TimedOut => StatusCode::SERVICE_UNAVAILABLE,
    };
    ApiError::new(status, failure.words()).into()
}

/// Whether whoever asks may change these: the owner, and an agent any that no agent of another
/// organization published.
async fn allow(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    ids: &[String],
) -> Result<Reader, Denied> {
    if principal.is_agent_request(headers) {
        let caller = crate::coordination::token_of(app, crate::edge::turn_of(headers))
            .await
            .ok()
            .flatten()
            .map(|(agent_id, turn)| crate::edge::ToolCaller { agent_id, turn });
        let who = crate::edge::format_agent_caller(caller.as_ref());
        eprintln!("clarp-host: agent request: media mutation ({who})");
    }
    let reader = crate::bound_privacy::reader_of(app, Some(principal), headers).await?;
    crate::bound_privacy::may_change_media(app, &reader, ids).await?;
    Ok(reader)
}

/// The pictures an artifact shows, now or in any revision, with that artifact as this reader may
/// know of it. What an agent that was put away made is known once somebody opens it. The agent
/// that published a picture is opened for this; where it cannot be, its pictures count as shown.
async fn still_shown(
    app: &App,
    reader: &Reader,
    ids: &[String],
) -> Result<HashMap<String, Value>, Failure> {
    let wanted: BTreeSet<String> = ids.iter().cloned().collect();
    let asked = wanted.clone();
    let published: Vec<(String, String)> = app
        .gallery
        .ask(move |store| {
            let images = asked.iter().filter_map(|id| store.index.get(id));
            Ok(images
                .map(|image| (image.asset.asset_id.clone(), image.agent_id.clone()))
                .collect())
        })
        .await?;
    let mut shown = HashMap::new();
    let mut opened = Vec::new();
    let directory = app.fleet.directory();
    for member in directory.members.iter().chain(&directory.janitors) {
        let theirs: Vec<&String> = published
            .iter()
            .filter(|(_, by)| *by == member.record.agent_id)
            .map(|(id, _)| id)
            .collect();
        let mut books = member.agent.books_if_loaded();
        if books.is_none() && !theirs.is_empty() {
            if let Err(why) = member.agent.queue().await {
                eprintln!("clarp-host: what shows a picture is not known: {}", why.0);
            }
            books = member.agent.books_if_loaded();
            if books.is_none() {
                let unknown = || json!({ "kind": "artifact" });
                shown.extend(theirs.into_iter().map(|id| (id.clone(), unknown())));
            }
        }
        if let Some(books) = books {
            let readable = crate::bound_privacy::may_read(reader, &member.record);
            opened.push((books, readable));
        }
    }
    let blobs = app.blobs.clone();
    let found = tokio::task::spawn_blocking(move || {
        let page = |page: &Page| kept_page(blobs.as_ref(), page);
        for (books, readable) in &opened {
            for (id, artifact) in books.artifacts.naming(&wanted, &page) {
                let mut by = json!({ "kind": "artifact" });
                if *readable {
                    by["artifact_id"] = json!(artifact.artifact_id);
                    by["title"] = json!(artifact.title);
                }
                shown.entry(id).or_insert(by);
            }
        }
        shown
    });
    found.await.map_err(|why| Failure::Store(why.to_string()))
}

/// Gives up the pictures that left the gallery before and that no artifact shows any more: an
/// artifact was discarded, or the Host stopped before it could.
pub(crate) async fn let_go_unshown(app: &App) {
    if let Err(why) = give_up_unshown(app).await {
        eprintln!(
            "clarp-host: deleted pictures are kept for now: {}",
            why.words()
        );
    }
}

async fn give_up_unshown(app: &App) -> Result<(), Failure> {
    let waiting = app.gallery.ask(|store| Ok(store.index.still_shown()));
    let waiting = waiting.await?;
    if waiting.is_empty() {
        return Ok(());
    }
    let shown = still_shown(app, &Reader::Owner, &waiting).await?;
    app.gallery
        .ask(move |store| {
            for id in waiting.iter().filter(|id| !shown.contains_key(*id)) {
                if store.let_go(id)? {
                    crate::media::on_media_deleted(id);
                }
            }
            Ok(())
        })
        .await
}

fn json_body(bytes: &Bytes) -> Result<Value, Denied> {
    serde_json::from_slice::<Value>(bytes)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "bad json").into())
}

pub(crate) fn used_as(directory: &Directory, image: &Image) -> Vec<Value> {
    let Some(member) = directory.named(&image.agent_id) else {
        return Vec::new();
    };
    let record = &member.record;
    if record.portraits.iter().any(|portrait| {
        portrait.media_asset_id.as_deref() == Some(image.asset.asset_id.as_str())
            || portrait.sha256 == image.asset.sha256
    }) {
        vec![json!({"kind": "portrait", "agent_id": record.agent_id, "persona": record.persona})]
    } else {
        Vec::new()
    }
}

fn changed(app: &App, image: &Image, change: &str, at: i64, favorite: Option<bool>) {
    let mut event = json!({
        "type": "media-changed",
        "session": image.asset.session,
        "agent_id": image.agent_id,
        "asset_id": image.asset.asset_id,
        "change": change,
        "at": at,
    });
    if let Some(favorite) = favorite {
        event["favorite"] = json!(favorite);
    }
    app.hub.publish(event, at);
}

pub(crate) async fn favorite_checked(
    app: &App,
    principal: &Principal,
    id: String,
    headers: &HeaderMap,
    wanted: bool,
) -> Result<Value, Denied> {
    allow(app, principal, headers, std::slice::from_ref(&id)).await?;
    let operation = app.clone();
    let key = id.clone();
    let image = app
        .gallery
        .ask(move |store| {
            let now = operation.clock.now_ms();
            let (image, altered) = store.favorite(&key, wanted, now)?;
            if altered {
                changed(&operation, &image, "favorite", now, Some(wanted));
            }
            Ok(image)
        })
        .await
        .map_err(|why| error(&id, why))?;
    Ok(image.row(used_as(&app.fleet.directory(), &image)))
}

fn remember(store: &mut crate::gallery::Store, image: &Image, change: &str) -> bool {
    match store.remember_hint(&image.asset.asset_id, change) {
        Ok(()) => true,
        Err(why) => {
            eprintln!("clarp-host: gallery change not announced: {}", why.words());
            false
        }
    }
}

fn removed(
    app: &App,
    image: &Image,
    is_new: bool,
    still_shown: Option<&Value>,
) -> Result<Value, Failure> {
    let deletion = image.deletion.as_ref().ok_or(Refusal::Unknown)?;
    if is_new {
        changed(app, image, "deleted", deletion.at, None);
    }
    let mut used = used_as(&app.fleet.directory(), image);
    used.extend(still_shown.filter(|_| image.still_shown).cloned());
    Ok(json!({
        "asset_id": image.asset.asset_id,
        "deleted": true,
        "deleted_at": deletion.at,
        "still_used_as": used,
    }))
}

pub(crate) async fn delete(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, Denied> {
    if id.is_empty() || id.contains('/') {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not_found").into());
    }
    let reader = allow(&app, &principal, &headers, std::slice::from_ref(&id)).await?;
    let shown = still_shown(&app, &reader, std::slice::from_ref(&id)).await;
    let shown = shown.map_err(|why| error(&id, why))?;
    let by = principal_name(&app, &principal);
    let operation = app.clone();
    let key = id.clone();
    app.gallery
        .ask(move |store| {
            let (now, artifact) = (operation.clock.now_ms(), shown.get(&key));
            let (image, is_new) = store.delete(&key, &by, now, artifact.is_some())?;
            crate::media::on_media_deleted(&image.asset.asset_id);
            let tell = is_new && remember(store, &image, "deleted");
            removed(&operation, &image, tell, artifact)
        })
        .await
        .map(Json)
        .map_err(|why| error(&id, why))
}

pub(crate) async fn delete_batch(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, Denied> {
    let body = json_body(&body)?;
    let ids: Vec<String> = gallery::ids(&body)
        .map_err(|why| error("", why.into()))?
        .into_iter()
        .map(str::to_owned)
        .collect();
    let reader = allow(&app, &principal, &headers, &ids).await?;
    let shown = still_shown(&app, &reader, &ids).await;
    let shown = shown.map_err(|why| error("", why))?;
    let by = principal_name(&app, &principal);
    let operation = app.clone();
    app.gallery
        .ask(move |store| {
            let mut results = Vec::with_capacity(ids.len());
            for id in ids {
                let (now, artifact) = (operation.clock.now_ms(), shown.get(&id));
                let value = match store.delete(&id, &by, now, artifact.is_some()) {
                    Ok((row, is_new)) => {
                        crate::media::on_media_deleted(&row.asset.asset_id);
                        let tell = is_new && remember(store, &row, "deleted");
                        removed(&operation, &row, tell, artifact)?
                    }
                    Err(Failure::Refused(why)) => json!({
                        "asset_id": id, "deleted": false, "error": why.words(),
                    }),
                    Err(error) => return Err(error),
                };
                results.push(value);
            }
            Ok(json!({ "results": results }))
        })
        .await
        .map(Json)
        .map_err(|why| error("", why))
}

pub(crate) async fn deleted(
    State(app): State<App>,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, Denied> {
    let pairs: Vec<_> =
        url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()).collect();
    // The reference drops empty values before selecting the first one. Whitespace is
    // still a value here and is stripped only when it is parsed as a limit.
    let first = |name: &str| {
        pairs
            .iter()
            .find(|(key, value)| key == name && !value.is_empty())
            .map(|(_, value)| value.as_ref())
    };
    let (since, limit) = gallery::deletion_query(first("since").unwrap_or(""), first("limit"))
        .map_err(|why| error("", why.into()))?;
    let session = clarp_kernel::python::strip(first("session").unwrap_or("")).to_owned();
    let clock = app.clock.clone();
    app.gallery
        .ask(move |store| {
            Ok(json!(store.index.deleted(
                &session,
                since,
                limit,
                clock.now_ms()
            )))
        })
        .await
        .map(Json)
        .map_err(|why| error("", why))
}

pub(crate) async fn publish(app: &App, image: Image, bytes: Bytes) -> Result<Image, Failure> {
    let operation = app.clone();
    app.gallery
        .ask(move |store| {
            let (kept, is_new) = store.publish(image, &bytes)?;
            if is_new
                && !kept.asset.named_only
                && clarp_kernel::media::is_image(&kept.asset.mime_type)
                && remember(store, &kept, "created")
            {
                changed(&operation, &kept, "created", kept.asset.created_at, None);
            }
            Ok(kept)
        })
        .await
}

pub(crate) async fn journal(
    app: &App,
    member: &crate::fleet::Member,
    asset: Asset,
) -> Result<(), crate::agent::Unavailable> {
    let id = asset.asset_id.clone();
    if member.agent.view().books.media.get(&id) != Some(&asset) {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            member.agent.publish(asset),
        )
        .await
        .map_err(|_| {
            crate::agent::Unavailable::new(
                "the media publication journal did not answer in time".into(),
            )
        })??;
    }
    let agent_id = member.record.agent_id.clone();
    app.gallery
        .ask(move |store| store.delivered(&agent_id, &id))
        .await
        .map_err(|why| crate::agent::Unavailable::new(why.words().to_owned()))
}

pub async fn import_history(app: &App) -> Result<(), Failure> {
    let directory = app.fleet.directory();
    let mut images = Vec::new();
    for member in directory.members.iter().chain(&directory.janitors) {
        let view = member.agent.view();
        images.extend(
            view.books
                .media
                .assets()
                .map(|asset| Image::new(asset.clone(), member.record.agent_id.clone())),
        );
    }
    images.sort_by_key(|image| image.asset.named_only);
    app.gallery.ask(move |store| store.import(images)).await
}

pub async fn recover(app: &App) {
    let directory = app.fleet.directory();
    match app.gallery.ask(|store| store.undelivered()).await {
        Ok(pending) => {
            for image in pending {
                if let Some(member) = directory.named(&image.agent_id)
                    && let Err(why) = journal(app, member, image.asset).await
                {
                    eprintln!(
                        "clarp-host: a gallery publication awaits its journal: {}",
                        why.0
                    );
                }
            }
        }
        Err(why) => eprintln!("clarp-host: gallery recovery unavailable: {}", why.words()),
    }
    let left = app.fleet.left_out();
    let safe = left.not_run_counts().is_empty()
        && !left.counts().contains_key("agent")
        && directory
            .members
            .iter()
            .chain(&directory.janitors)
            .all(|member| member.agent.view().broken.is_none());
    if let Err(why) = app
        .gallery
        .ask(move |store| {
            store.recover(safe);
            Ok(())
        })
        .await
    {
        eprintln!(
            "clarp-host: gallery reclamation is pending: {}",
            why.words()
        );
    }
    // What an agent that did not start shows is not known.
    if safe {
        let_go_unshown(app).await;
    }
}
