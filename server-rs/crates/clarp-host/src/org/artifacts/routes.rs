//! What an organization has published, for the owner and for the agents that work for it.
//!
//! Everything that goes out is scrubbed. What comes back was written by others there: an agent is
//! told so beside it, and one that works for the owner alone gets it as quoted data.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_org::{Scrub, TakenOut, frame_tool_output};
use serde_json::{Map, Value, json};

use super::access::Reads;
use super::meant::Meant;
use super::media::{Files, valid};
use super::names::{sent_back, shown_here};
use super::outgoing::over_what_was_read;
use super::signed::{by_agent, name_there};
use super::theirs::{self, Written};
use super::{links, pull, removal, serve, sharing};
use crate::bound_privacy::may_read;
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::org::members::Membership;
use crate::org::rooms;
use crate::org::routes::{beside, by_others, fields, only, org_of, queried, text};
use crate::org::server::{OrgRefusal, Server, too_long};
use crate::org::who::{Asker, Wants};

/// The fields of an artifact that are text for people to read.
const WORDS: [&str; 4] = ["title", "summary", "content", "version_label"];

pub(in crate::org) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/artifacts", get(list).post(create))
        .route(
            "/orgs/{org_id}/artifacts/{id}",
            get(read).put(change).delete(remove),
        )
        .route("/orgs/{org_id}/artifacts/{id}/revisions", get(revisions))
        .route("/orgs/{org_id}/artifacts/{id}/restore", post(restore))
        .route(
            "/orgs/{org_id}/artifacts/{id}/sharing",
            get(readers).put(share_with),
        )
        .route("/orgs/{org_id}/artifacts/{id}/media", get(own_file))
        .route("/orgs/{org_id}/artifacts/{id}/media/{media_id}", get(file))
        .route("/orgs/{org_id}/pull", post(bring))
}

/// An answer with what others wrote in it, for whoever may read that.
fn told(asker: &Asker, reads: &Reads, org_id: &str, what: &str, said: Value) -> Json<Value> {
    if *reads == Reads::Published {
        let said = serde_json::to_string_pretty(&said).unwrap_or_default();
        let framed = frame_tool_output(org_id, 0, what, &said);
        return Json(json!({ "org_id": org_id, "framed": framed }));
    }
    Json(by_others(asker, said))
}

/// `GET /orgs/{org_id}/artifacts?q=&scope=&kind=`: what there is for whoever asks, without what
/// stands in it. Of its files only the one that it is is told of.
async fn list(
    State(app): State<App>,
    Path(org_id): Path<String>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    let reads = Reads::of(&app, &asker, &org_id)?;
    let org = org_of(&app, &org_id)?;
    let scope = queried(query.as_deref(), "scope");
    let asked = only(query.as_deref(), &["q", "scope", "kind"]);
    let mut listed = reads.list(&app, &org, scope.as_deref(), &asked).await?;
    let here = names_here(&app, &asker, &org_id);
    let kept = theirs::Theirs::of(&app.org, &org_id)?.ids();
    for row in listed["artifacts"].as_array_mut().into_iter().flatten() {
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        let Some(fields) = row.as_object_mut() else {
            continue;
        };
        for long in ["payload", "payload_left_out", "content"] {
            fields.remove(long);
        }
        if let Some((_, local)) = here.iter().find(|(there, _)| *there == id) {
            fields.insert("local_id".to_owned(), json!(local));
        } else if kept.contains(&id) {
            fields.extend(
                theirs::beside_it(&app, &asker, &org_id, &id)
                    .into_iter()
                    .flatten(),
            );
        }
    }
    Ok(told(
        &asker,
        &reads,
        &org_id,
        "artifacts of the organization",
        listed,
    ))
}

/// What the artifacts of this computer that are shared there are called here, by the ids they have
/// there: those whoever asks may read.
pub(super) fn names_here(app: &App, asker: &Asker, org_id: &str) -> Vec<(String, String)> {
    let is_theirs = |id: &str| {
        let holder = crate::library::holder_of(app, id);
        holder.is_some_and(|holder| may_read(&asker.0, &holder.record))
    };
    let of_it = links(app)
        .into_iter()
        .filter(|(_, link)| link.org_id == org_id);
    of_it
        .filter(|(id, link)| !link.org_artifact_id.is_empty() && is_theirs(id))
        .map(|(id, link)| (link.org_artifact_id, id))
        .collect()
}

/// `GET /orgs/{org_id}/artifacts/{id}?revision=`: one of them whole, as it is or as it was.
async fn read(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Published(&org_id))?;
    let meant = Meant::of(&app, &org_id, &id)?;
    let reads = meant.opens(&app, &asker).await?;
    let which = match queried(query.as_deref(), "revision") {
        None => String::new(),
        Some(given) => {
            let revision: u64 = given.trim().parse().map_err(|_| {
                let why = "A revision is a whole number.";
                OrgRefusal::new(400, "invalid_revision", why)
            })?;
            format!("/revisions/{revision}")
        }
    };
    let mut artifact = meant.read(&app, &which).await?;
    let (server, files) = (meant.org.server(), Files::of(&app.org, &org_id)?);
    let rooms = reads.rooms(&app, &org_id).await?;
    rooms.keep_to(&mut artifact);
    let asked = artifact.clone();
    let of_it = beside(move || Ok(serve::rows(&files, Some(&server), &asked, &rooms))).await?;
    shown_here(&mut artifact, &org_id, &meant.id);
    if let Some(fields) = artifact.as_object_mut() {
        if !of_it.is_empty() {
            fields.insert("files".to_owned(), json!(of_it));
        }
        let here = meant.here.as_ref();
        if let Some(here) = here.filter(|here| may_read(&asker.0, &here.member.record)) {
            fields.insert("local_id".to_owned(), json!(here.artifact.artifact_id));
        } else if meant.here.is_none() {
            fields.extend(
                theirs::beside_it(&app, &asker, &org_id, &meant.id)
                    .into_iter()
                    .flatten(),
            );
        }
    }
    let what = "an artifact of the organization";
    // What its files are called there is no word of anybody's: they are asked for by that.
    let own = artifact["media_id"].as_str().filter(|id| valid(id));
    let plain = json!({ "media_id": own, "files": ids_and_sizes(&artifact) });
    let Json(mut said) = told(&asker, &reads, &org_id, what, artifact);
    if let (Reads::Published, Some(fields), Value::Object(plain)) =
        (reads, said.as_object_mut(), plain)
    {
        fields.extend(plain);
    }
    Ok(Json(said))
}

fn ids_and_sizes(artifact: &Value) -> Vec<Value> {
    let rows = artifact["files"].as_array().into_iter().flatten();
    rows.map(|row| json!({ "media_id": row["media_id"], "size_bytes": row["size_bytes"] }))
        .collect()
}

/// `GET /orgs/{org_id}/artifacts/{id}/revisions?before=&limit=`: who changed it when, the newest
/// first.
async fn revisions(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Published(&org_id))?;
    let meant = Meant::of(&app, &org_id, &id)?;
    let reads = meant.opens(&app, &asker).await?;
    let asked = only(query.as_deref(), &["before", "limit"]);
    let rows = meant.read(&app, &format!("/revisions?{asked}")).await?;
    let what = "revisions of an artifact";
    Ok(told(&asker, &reads, &org_id, what, rows))
}

/// `GET /orgs/{org_id}/artifacts/{id}/media`: the file the artifact is, as bytes.
async fn own_file(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    given_out(&app, &asker, (&org_id, &id), None, &headers).await
}

/// `GET /orgs/{org_id}/artifacts/{id}/media/{media_id}`: a file it shows, as bytes.
async fn file(
    State(app): State<App>,
    Path((org_id, id, media_id)): Path<(String, String, String)>,
    asker: Asker,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    given_out(&app, &asker, (&org_id, &id), Some(media_id), &headers).await
}

async fn given_out(
    app: &App,
    asker: &Asker,
    (org_id, id): (&str, &str),
    media_id: Option<String>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    asker.may(app, Wants::Published(org_id))?;
    let meant = Meant::of(app, org_id, id)?;
    let reads = meant.opens(app, asker).await?;
    let rooms = reads.rooms(app, org_id).await?;
    Ok(serve::file(app, &meant, rooms, media_id, headers).await?)
}

/// The fields of a change, scrubbed like this, of those a caller may set.
fn outgoing(
    asked: &Map<String, Value>,
    keys: &[&str],
    scrub: Scrub,
) -> Result<(Map<String, Value>, TakenOut), OrgRefusal> {
    if asked
        .get("content")
        .and_then(Value::as_str)
        .is_some_and(too_long)
    {
        let why = "This is longer than an organization's server takes as text. Publish it as an \
                   artifact of yours first, and then share that: pod-admin org artifact share \
                   ARTIFACT_ID.";
        return Err(OrgRefusal::new(413, "content_too_long", why));
    }
    let mut taken_out = TakenOut::default();
    let mut fields = Map::new();
    for key in keys {
        match asked.get(*key) {
            None | Some(Value::Null) => {}
            // A version that is called nothing has no name there.
            Some(Value::String(words)) if words.is_empty() && *key == "version_label" => {
                fields.insert((*key).to_string(), Value::Null);
            }
            Some(Value::String(words)) if WORDS.contains(key) => {
                let words = taken_out.note(scrub.done(words));
                fields.insert((*key).to_string(), json!(words));
            }
            Some(value) => {
                fields.insert((*key).to_string(), value.clone());
            }
        }
    }
    Ok((fields, taken_out))
}

fn done(mut artifact: Value, taken_out: &TakenOut) -> Value {
    // Whoever sent it has its content.
    if let Some(fields) = artifact.as_object_mut() {
        fields.remove("content");
    }
    json!({ "ok": true, "artifact": artifact, "taken_out": taken_out.row() })
}

/// Whether an agent may publish under these fields: into a chat between two people it does once it
/// sits there. The owner publishes wherever their organization lets them.
pub(super) async fn may_put_there(
    app: &App,
    org: &Membership,
    agent: Option<&Member>,
    fields: &Map<String, Value>,
) -> Result<(), OrgRefusal> {
    let Some(agent) = agent else {
        return Ok(());
    };
    let scope = fields.get("scope").and_then(Value::as_str);
    let into = scope.and_then(|scope| scope.trim().strip_prefix("room:"));
    let from = fields.get("source_room_id").and_then(Value::as_str);
    let mut rooms: Vec<&str> = into.into_iter().chain(from).map(str::trim).collect();
    rooms.dedup();
    for room_id in rooms {
        rooms::may_put_into(app, org, room_id, &agent.record).await?;
    }
    Ok(())
}

/// Says for whom something new is, where nobody did: for the two of a chat between two people, where
/// it is made in one, since that is where its server keeps it and nowhere else; for those who are
/// named; and for everybody in the organization otherwise. Blocks.
pub(super) fn for_whom(server: &Server, fields: &mut Map<String, Value>) -> Result<(), OrgRefusal> {
    if fields.contains_key("scope") {
        return Ok(());
    }
    let room = fields
        .get("source_room_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let scope = if fields.contains_key("members") {
        "private".to_owned()
    } else if !room.is_empty() && rooms::is_between_two(server, room)? {
        format!("room:{room}")
    } else {
        "org".to_owned()
    };
    fields.insert("scope".to_owned(), json!(scope));
    Ok(())
}

/// `POST /orgs/{org_id}/artifacts` `{title, content, summary, version_label, content_type, scope,
/// scope_role, members, source_room_id}`: publishes something there, for the whole organization
/// unless a scope is named ([`for_whom`]).
async fn create(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let given = fields(&body)?;
    let org = org_of(&app, &org_id)?;
    let agent = asker.agent(&app);
    let (made, taken_out) = published(&app, &org, agent.as_deref(), &given).await?;
    Ok((StatusCode::CREATED, Json(done(made, &taken_out))).into_response())
}

/// Publishes something new: as this agent, or as the owner themselves where none is named. Answers
/// it as it is there, and what was taken out of it.
pub(in crate::org) async fn published(
    app: &App,
    org: &Arc<Membership>,
    agent: Option<&Member>,
    given: &Map<String, Value>,
) -> Result<(Value, TakenOut), OrgRefusal> {
    if text(given, "title").is_empty() || text(given, "content").is_empty() {
        let why = "An artifact has a title and content.";
        return Err(OrgRefusal::new(400, "missing_content", why));
    }
    let keys = [
        "title",
        "summary",
        "content",
        "content_type",
        "version_label",
        "scope",
        "scope_role",
        "members",
        "source_room_id",
    ];
    let (mut fields, taken_out) = outgoing(given, &keys, org.scrub())?;
    // Known by its name to those it works with; the owner's own agent is theirs to tell of.
    let name = agent.and_then(|agent| name_there(&app.org, &org.org_id(), &agent.record));
    if let Some(name) = &name {
        fields.insert("source_agent".into(), json!(name));
    }
    may_put_there(app, org, agent, &fields).await?;
    let (org, by) = (org.clone(), by_agent(name));
    let made = beside(move || {
        let refs = org.card()?.refs;
        let only_later = ["version_label", "scope_role", "members"];
        if !refs && only_later.iter().any(|name| fields.contains_key(*name)) {
            return Err(OrgRefusal::outdated());
        }
        let server = org.server();
        for_whom(&server, &mut fields)?;
        fields.extend(by.filter(|_| refs));
        server.post("/v1/artifacts", &Value::Object(fields))
    });
    Ok((made.await?, taken_out))
}

/// `PUT /orgs/{org_id}/artifacts/{id}` `{title, summary, content, content_type, version_label,
/// expected_revision}`: changes one, on top of the revision the caller has read. What somebody
/// else changed since stays, where the two go together. What an agent writes into one of somebody
/// else's while the server does not answer is sent once it does.
///
/// Where contact details are taken out of what goes there, those stay that stand there already: a
/// line that was changed by one takes nothing away that another chose to share.
async fn change(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let given = fields(&body)?;
    let Some(expected) = given.get("expected_revision").and_then(Value::as_u64) else {
        let why = "Say which revision you have read (expected_revision): a change is written on \
                   top of that one alone.";
        return Err(OrgRefusal::new(428, "revision_required", why).into());
    };
    let keys = [
        "title",
        "summary",
        "content",
        "content_type",
        "version_label",
    ];
    let first_scrub = match app.org.reach(&org_id) {
        Some(org) if !org.scrub_secrets() => Scrub::Nothing,
        _ => Scrub::AllButContactDetails,
    };
    let (mut fields, mut taken_out) = outgoing(&given, &keys, first_scrub)?;
    if fields.is_empty() {
        let why = "Say what to change: a title, a summary, content, a content type or the name of \
                   the version.";
        return Err(OrgRefusal::new(400, "empty_update", why).into());
    }
    let meant = Meant::of(&app, &org_id, &id)?;
    let rooms = meant
        .opens(&app, &asker)
        .await?
        .rooms(&app, &org_id)
        .await?;
    if let Some(Value::String(content)) = fields.get_mut("content") {
        *content = sent_back(content, &org_id, &meant.id);
    }
    let agent = asker.agent(&app);
    if let Some(agent) = agent.as_ref().filter(|_| meant.here.is_none()) {
        let written = theirs::write(&app, &meant, agent, fields, expected).await?;
        return Ok(Json(match written {
            Written::There(mut made, details) => {
                taken_out.and(&details);
                rooms.keep_to(&mut made);
                done(made, &taken_out)
            }
            Written::Waits(edit, why) => {
                // Which contact details stay is known once the server answers. Until then every
                // one of them is told of.
                let whole = outgoing(&given, &keys, meant.org.scrub())?.1;
                json!({
                    "ok": true, "sent": false, "taken_out": whole.row(),
                    "org_sync": theirs::told(&app, &org_id, &meant.id, Some(&edit)),
                    "note": theirs::not_sent_yet(&org_id, &why),
                })
            }
        }));
    }
    let (org, path) = (meant.org.clone(), format!("/v1/artifacts/{}", meant.id));
    let by = agent.and_then(|agent| name_there(&app.org, &org_id, &agent.record));
    let made = beside(move || {
        let (server, refs) = (org.server(), org.card()?.refs);
        if !refs && fields.contains_key("version_label") {
            return Err(OrgRefusal::outdated());
        }
        let read = || server.get(&format!("{path}/revisions/{expected}"));
        let (mut fields, details) = over_what_was_read(fields, org.scrub(), read)?;
        if refs {
            fields.insert("on_conflict".to_owned(), json!("merge"));
            fields.extend(by_agent(by));
        }
        Ok((
            server.put_over(&path, &Value::Object(fields), expected)?,
            details,
        ))
    });
    let made = made.await;
    meant.changed(&app);
    let (mut made, details) = made?;
    taken_out.and(&details);
    rooms.keep_to(&mut made);
    Ok(Json(done(made, &taken_out)))
}

/// `DELETE /orgs/{org_id}/artifacts/{id}`: has an artifact of the owner's be there no more.
async fn remove(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(removal::asked(&app, &asker, &org_id, &id).await?))
}

/// `POST /orgs/{org_id}/artifacts/{id}/restore` `{revision, expected_revision}`: brings one of its
/// revisions there back, as the next one.
async fn restore(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let given = fields(&body)?;
    let number = |name: &str| {
        given
            .get(name)
            .and_then(Value::as_u64)
            .filter(|number| *number > 0)
    };
    let Some(revision) = number("revision") else {
        let why = "Say which revision to bring back (revision).";
        return Err(OrgRefusal::new(400, "invalid_revision", why).into());
    };
    let meant = Meant::of(&app, &org_id, &id)?;
    let rooms = meant
        .opens(&app, &asker)
        .await?
        .rooms(&app, &org_id)
        .await?;
    let expected = match number("expected_revision") {
        Some(expected) => json!(expected),
        None => meant.read(&app, "").await?["revision"].clone(),
    };
    let mut asked = Map::new();
    asked.insert("revision".to_owned(), json!(revision));
    asked.insert("expected_revision".to_owned(), expected);
    let agent = asker.agent(&app);
    let by = agent.and_then(|agent| name_there(&app.org, &org_id, &agent.record));
    asked.extend(by_agent(by));
    let (org, path) = (meant.org.clone(), format!("/v1/artifacts/{}", meant.id));
    let made = beside(move || {
        if !org.card()?.refs {
            return Err(OrgRefusal::outdated());
        }
        org.server().restore(&path, &Value::Object(asked))
    });
    let made = made.await;
    meant.changed(&app);
    let mut made = made?;
    rooms.keep_to(&mut made);
    Ok(Json(done(made, &TakenOut::default())))
}

/// `POST /orgs/{org_id}/pull` `{artifact_id}`, `{room_id}`, `{all: true}` or nothing: what is new
/// there for whoever asks.
async fn bring(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        pull::pull(&app, &asker, &org_id, &fields(&body)?).await?,
    ))
}

/// `GET /orgs/{org_id}/artifacts/{id}/sharing`: who can read it.
async fn readers(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(sharing::read(&app, &asker, &org_id, &id).await?))
}

/// `PUT /orgs/{org_id}/artifacts/{id}/sharing`: who can read it from now on.
async fn share_with(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let asked = fields(&body)?;
    Ok(Json(
        sharing::change(&app, &asker, &org_id, &id, &asked).await?,
    ))
}
