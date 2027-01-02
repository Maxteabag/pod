//! A new revision of an artifact: what somebody wrote, what two wrote at once put together, or
//! what it was before.
use super::fields::{self, present, Body};
use super::{answer, files, history, missing_content, told, Artifact, MAX_REQUEST_BYTES, TEXT};
use crate::media::{self, Media};
use axum::extract::{Path, State};
use axum::http::header::{ETAG, IF_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use org_core::artifacts;
use org_core::aside::Aside;
use org_core::auth::Session;
use org_core::events::ARTIFACT_UPDATED;
use org_core::turns::Turns;
use org_core::{now_ms, ApiError, AppState, Principal};
use org_merge::{Merged, Version};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Two texts of many lines take many times their length while they are put together.
static MERGES: Aside = Aside::new("merges");

/// Who may change which artifact now. Whoever puts something together with what is there has the turn
/// until that is stored. So nobody else is first again and again while it goes on.
static CHANGES: Turns = Turns::new();

#[derive(Debug, Clone, Deserialize)]
pub(super) struct UpdateRequest {
    title: Option<String>,
    summary: Option<String>,
    content_type: Option<String>,
    content: Option<String>,
    /// `null` takes the file away. Left out, the file stays, and so it is with the next three.
    #[serde(default, deserialize_with = "present")]
    media_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    payload: Option<Option<Value>>,
    #[serde(default, deserialize_with = "present")]
    artifact_kind: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    version_label: Option<Option<String>>,
    /// Cannot be changed here. It is read to say so.
    scope: Option<String>,
    updated_by_agent: Option<String>,
    expected_revision: Option<u64>,
    /// `merge`: where somebody else was first, both are put together.
    on_conflict: Option<String>,
}

/// What somebody wants an artifact to say from now on, once it is known that they may.
struct Change {
    title: Option<String>,
    summary: Option<String>,
    content_type: Option<String>,
    content: Option<String>,
    file: Option<Option<Media>>,
    payload: Option<Value>,
    kind: Option<Option<String>>,
    label: Option<Option<String>>,
}

impl UpdateRequest {
    fn changes_nothing(&self) -> bool {
        self.title.is_none()
            && self.summary.is_none()
            && self.content_type.is_none()
            && self.content.is_none()
            && self.media_id.is_none()
            && self.payload.is_none()
            && self.artifact_kind.is_none()
            && self.version_label.is_none()
    }

    /// The files that it names itself. Its writer answers for these, and for no others.
    fn names(&self) -> BTreeSet<String> {
        let file = self.media_id.as_ref().and_then(Option::as_deref);
        let payload = self.payload.as_ref().and_then(Option::as_ref);
        files::named_by(file, self.content.as_deref(), payload)
    }

    fn checked(
        self,
        conn: &Connection,
        writer: &Principal,
        room: Option<&str>,
    ) -> Result<Change, ApiError> {
        let payload = self.payload.map(fields::payload).transpose()?;
        if let Some(payload) = &payload {
            files::check_payload(conn, writer, payload, room)?;
        }
        let file = match self.media_id {
            Some(Some(id)) => Some(Some(files::chosen(conn, writer, &id, room)?)),
            Some(None) => Some(None),
            None => None,
        };
        Ok(Change {
            title: self.title.map(|title| title.trim().to_string()),
            summary: self.summary,
            content_type: self.content_type,
            content: self.content,
            file,
            payload,
            kind: self.artifact_kind.map(fields::kind).transpose()?,
            label: self.version_label.map(fields::label).transpose()?,
        })
    }
}

/// Whether a file stands for it, for it has no text of its own.
fn is_file(version: &Version) -> bool {
    version.content.is_empty() && version.file.is_some()
}

impl Change {
    /// The version that follows `before`.
    fn applied_to(&self, before: &Version) -> Result<Version, ApiError> {
        let mut next = before.clone();
        if let Some(kind) = self.kind.as_ref().filter(|kind| **kind != before.kind) {
            if self.content.is_none() && self.file.is_none() && self.payload.is_none() {
                return Err(fields::invalid_kind(
                    "artifact_kind only changes together with the content",
                ));
            }
            next.kind.clone_from(kind);
        }
        if let Some(title) = &self.title {
            next.title.clone_from(title);
        }
        if let Some(summary) = &self.summary {
            next.summary.clone_from(summary);
        }
        if let Some(label) = &self.label {
            next.version_label.clone_from(label);
        }
        if let Some(content) = &self.content {
            next.content.clone_from(content);
        }
        if let Some(payload) = &self.payload {
            next.payload.clone_from(payload);
        }
        if let Some(file) = &self.file {
            next.file = file.as_ref().map(|file| file.id.clone());
        }
        let is_empty = |version: &Version| {
            version.content.is_empty() && version.file.is_none() && version.payload.is_null()
        };
        if self.content.is_none() && is_empty(&next) && !is_empty(before) {
            return Err(missing_content());
        }
        // A text in place of a file is not of the type of the file, nor the other way round.
        let new_file = self.file.as_ref().and_then(Option::as_ref);
        if let Some(content_type) = &self.content_type {
            next.content_type.clone_from(content_type);
        } else if is_file(before) && !is_file(&next) {
            next.content_type = TEXT.to_string();
        } else if let Some(file) = new_file.filter(|_| is_file(&next)) {
            next.content_type.clone_from(&file.content_type);
        }
        Ok(next)
    }
}

/// The revision a change was made from: the ETag in `If-Match`, or `expected_revision`.
fn seen_revision(headers: &HeaderMap, in_body: Option<u64>) -> Result<u64, ApiError> {
    let invalid = |message| ApiError::bad_request("invalid_revision", message);
    let in_header = match headers.get(IF_MATCH) {
        Some(value) => {
            let tag = value.to_str().unwrap_or_default().trim();
            let tag = tag.strip_prefix("W/").unwrap_or(tag);
            let quoted = tag.strip_prefix('"').and_then(|tag| tag.strip_suffix('"'));
            let revision = quoted.unwrap_or(tag).parse::<u64>();
            Some(revision.map_err(|_| invalid("If-Match takes the ETag of one revision"))?)
        }
        None => None,
    };
    match (in_header, in_body) {
        (Some(header), Some(body)) if header != body => {
            Err(invalid("If-Match and expected_revision differ"))
        }
        (Some(seen), _) | (None, Some(seen)) => Ok(seen),
        (None, None) => Err(ApiError::new(
            StatusCode::PRECONDITION_REQUIRED,
            "revision_required",
            "send If-Match with the ETag of the artifact, or expected_revision",
        )),
    }
}

/// Somebody else was first, and nothing was stored. The writer reads what they wrote, and tries
/// again from there.
pub(super) struct Stale {
    revision: u64,
    etag: String,
    /// What both changed, each in their own way, where the two were to be put together.
    conflicts: Vec<&'static str>,
}

impl Stale {
    pub fn at(current: &Artifact, conflicts: Vec<&'static str>) -> Self {
        Self {
            revision: current.revision,
            etag: current.etag(),
            conflicts,
        }
    }
}

impl IntoResponse for Stale {
    fn into_response(self) -> Response {
        let Self {
            revision,
            etag,
            conflicts,
        } = self;
        let mut refusal = json!({
            "error": "revision_conflict",
            "message": format!("the artifact is at revision {revision} now"),
            "current_revision": revision,
        });
        if !conflicts.is_empty() {
            refusal["message"] = json!(format!(
                "the artifact is at revision {revision} now, and both of you changed the same place"
            ));
            refusal["conflicts"] = json!(conflicts);
        }
        (StatusCode::CONFLICT, [(ETAG, etag)], Json(refusal)).into_response()
    }
}

/// What the writer is told of the artifact as it is now, and the room where they are told too who
/// saw it made there. Without the room there is nothing new to tell.
type Stored = (String, Value, Option<String>);

/// The artifact, if the caller may change it.
fn to_change(conn: &Connection, who: &Principal, id: &str) -> Result<Artifact, ApiError> {
    let (now, access) = Artifact::readable(conn, who, id)?;
    if now.is_transcript() {
        return Err(ApiError::forbidden(
            "transcript_fixed",
            "whoever added a transcript corrects it with PUT /v1/calls/{call_id}/transcript",
        ));
    }
    artifacts::authorize_change(conn, who, &now.placed(), access)?;
    Ok(now)
}

/// Makes this the revision after `now`. What it says is read again for the answer, so that it is
/// what everybody else reads.
fn store(
    conn: &Connection,
    who: &Principal,
    org_id: &str,
    now: Artifact,
    version: Version,
    agent: Option<String>,
    restored_from: Option<u64>,
) -> Result<Artifact, ApiError> {
    let file = match &version.file {
        Some(id) => media::load(conn, id)?,
        None => None,
    };
    let next = Artifact {
        revision: now.revision + 1,
        sha256: files::digest(&version.content, file.as_ref()),
        version,
        // The clock of the machine may have been set back in the meantime.
        updated_at: now_ms().max(now.updated_at),
        updated_by: who.user_id.clone(),
        updated_by_agent: agent,
        restored_from,
        ..now
    };
    next.check()?;
    let version = &next.version;
    conn.execute(
        "UPDATE artifacts SET revision = ?2, title = ?3, summary = ?4, content_type = ?5,
                content = ?6, media_id = ?7, sha256 = ?8, updated_at = ?9, updated_by = ?10,
                artifact_kind = ?11, payload_json = ?12, version_label = ?13,
                updated_by_agent = ?14, restored_from = ?15
         WHERE id = ?1",
        params![
            next.id,
            next.revision,
            version.title,
            version.summary,
            version.content_type,
            version.content,
            version.file,
            next.sha256,
            next.updated_at,
            next.updated_by,
            version.kind,
            fields::stored(&version.payload),
            version.version_label,
            next.updated_by_agent,
            next.restored_from
        ],
    )?;
    next.record(conn, org_id, ARTIFACT_UPDATED)?;
    let mut said = json!({"revision": next.revision});
    if let Some(from) = restored_from {
        said["restored_from"] = json!(from);
    }
    next.log(conn, who, "artifact.update", said)?;
    Ok(next)
}

/// Two versions that were made from the same one.
struct Both {
    base: Version,
    mine: Version,
    theirs: Version,
    /// The revision that `theirs` is.
    revision: u64,
}

/// What came of the two, or what stood in the way of it, and which revision the second one was.
type Together = (u64, Result<Merged, Vec<&'static str>>);

impl Both {
    fn put_together(self) -> Together {
        let made = match org_merge::versions(&self.base, &self.mine, &self.theirs) {
            Ok(made) if !fields::fits(&made.version.payload) => Err(vec!["payload"]),
            // Nobody could send all of it again to change something in it.
            Ok(made) if made.version.content.len() > MAX_REQUEST_BYTES => Err(vec!["content"]),
            made => made,
        };
        (self.revision, made)
    }
}

/// How far a change has come.
enum Step {
    Over(Result<Stored, Stale>),
    /// Nothing is stored before these are put together.
    Apart(Box<Both>),
}

/// Tells those who listen, once it is final.
fn publish(state: &AppState, stored: Result<Stored, Stale>) -> Response {
    match stored {
        Ok((etag, whole, room)) => {
            state.org_events.send_replace(());
            if let Some(room) = &room {
                org_rooms::artifact_changed(state, room);
            }
            answer(StatusCode::OK, (etag, whole))
        }
        Err(stale) => stale.into_response(),
    }
}

/// A change as it was asked for.
struct Update {
    state: AppState,
    session: Session,
    id: String,
    headers: HeaderMap,
    req: UpdateRequest,
}

impl Update {
    fn step(&self, together: Option<Together>) -> Result<Step, ApiError> {
        let (org_id, req) = (&self.state.org_id, self.req.clone());
        self.session.write(&self.state.db, |conn, who| {
            step(conn, &who, org_id, &self.id, &self.headers, req, together)
        })
    }

    /// Stores it, put together with what is there, and tells those who listen: whoever sent it may
    /// have gone by then. Others read and write while that is done.
    fn merge(&self) -> Result<Response, ApiError> {
        let mut together = None;
        loop {
            match self.step(together)? {
                Step::Over(stored) => return Ok(publish(&self.state, stored)),
                Step::Apart(both) => together = Some(both.put_together()),
            }
        }
    }
}

pub(super) async fn update(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(req): Body<UpdateRequest>,
) -> Result<Response, ApiError> {
    let turn = CHANGES.wait(&id).await;
    let update = Update {
        state,
        session,
        id,
        headers,
        req,
    };
    match update.step(None)? {
        Step::Over(stored) => Ok(publish(&update.state, stored)),
        Step::Apart(both) => {
            // They are read again then. Whoever waits keeps none of them in the memory, and nobody
            // from changing the artifact.
            drop((both, turn));
            let (session, db) = (&update.session, &update.state.db);
            let whose = session.read(db, |_, who| Ok(who.whose()))?;
            let mine = MERGES.turn(&whose).await;
            let turn = CHANGES.wait(&update.id).await;
            let merge = move || {
                let _turn = turn;
                update.merge()
            };
            mine.run(merge).await?
        }
    }
}

/// Stores the change, or says what has to be put together first. `together` is what came of that
/// the last time.
fn step(
    conn: &Connection,
    who: &Principal,
    org_id: &str,
    id: &str,
    headers: &HeaderMap,
    mut req: UpdateRequest,
    together: Option<Together>,
) -> Result<Step, ApiError> {
    let now = to_change(conn, who, id)?;
    let mut shown = req.names();
    files::shown_before(conn, id, who, shown.clone())?;
    let room = now.room(conn)?;
    if req.scope.as_ref().is_some_and(|scope| *scope != now.scope) {
        if room.is_some() {
            return Err(artifacts::dm_scope_fixed());
        }
        return Err(ApiError::bad_request(
            "scope_fixed",
            "who an artifact is for is changed with PUT /v1/artifacts/{id}/sharing",
        ));
    }
    if req.changes_nothing() {
        return Err(ApiError::bad_request(
            "empty_update",
            "name at least one of title, summary, content, content_type, media_id, payload, \
             artifact_kind and version_label",
        ));
    }
    let merges = match req.on_conflict.as_deref() {
        None => false,
        Some("merge") => true,
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_on_conflict",
                "on_conflict is merge, or left out",
            ))
        }
    };
    let seen = seen_revision(headers, req.expected_revision)?;
    if seen != now.revision && !merges {
        return Ok(Step::Over(Err(Stale::at(&now, Vec::new()))));
    }
    let agent = fields::agent(who, req.updated_by_agent.take(), None)?;
    let change = req.checked(conn, who, room)?;
    // Whoever changes another word of a text says the rest of it again, whoever wrote that.
    let in_vain = match seen == now.revision {
        true => files::named_in_vain(conn, id, &now.version)?,
        false => match now.at(conn, seen)? {
            Some(read) => files::named_in_vain(conn, id, &read.version)?,
            None => BTreeSet::new(),
        },
    };
    shown.retain(|file| !in_vain.contains(file));

    // What the answer says of how the two came together.
    let mut merged = None;
    let version = if seen == now.revision {
        change.applied_to(&now.version)?
    } else {
        match together.filter(|(revision, _)| *revision == now.revision) {
            Some((_, Ok(made))) => {
                merged = Some(match made.replaced {
                    true => ("replaced_revision", json!(now.revision)),
                    false => ("merged_from", json!([seen, now.revision])),
                });
                made.version
            }
            Some((_, Err(conflicts))) => {
                return Ok(Step::Over(Err(Stale::at(&now, conflicts))));
            }
            None => {
                let Some(base) = now.at(conn, seen)? else {
                    return Ok(Step::Over(Err(Stale::at(&now, Vec::new()))));
                };
                return Ok(Step::Apart(Box::new(Both {
                    mine: change.applied_to(&base.version)?,
                    base: base.version,
                    theirs: now.version,
                    revision: now.revision,
                })));
            }
        }
    };
    let mut room = None;
    // Whoever says again what somebody else has said already makes no version of their own.
    if merged.is_none() || version != now.version {
        let next = store(conn, who, org_id, now, version, agent, None)?;
        shown.retain(|file| files::named(&next.version).contains(file));
        files::show(conn, &next, who, shown)?;
        room = next.source_room_id;
    }
    let (etag, mut whole) = told(conn, who, org_id, id)?;
    if let Some((name, value)) = merged {
        whole[name] = value;
    }
    Ok(Step::Over(Ok((etag, whole, room))))
}

#[derive(Debug, Deserialize)]
pub(super) struct RestoreRequest {
    revision: u64,
    expected_revision: Option<u64>,
    updated_by_agent: Option<String>,
}

/// Makes a version from before the current one again. It is a new revision like any other, and
/// those in between stay.
pub(super) async fn restore(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(req): Body<RestoreRequest>,
) -> Result<Response, ApiError> {
    let org_id = &state.org_id;
    let _turn = CHANGES.wait(&id).await;
    let stored = session.write(&state.db, |conn, who| {
        let now = to_change(conn, &who, &id)?;
        let agent = fields::agent(&who, req.updated_by_agent, None)?;
        if seen_revision(&headers, req.expected_revision)? != now.revision {
            return Ok(Err(Stale::at(&now, Vec::new())));
        }
        let then = now.at(conn, req.revision)?.ok_or_else(history::not_found)?;
        let mut room = None;
        if then.version != now.version {
            let next = store(
                conn,
                &who,
                org_id,
                now,
                then.version,
                agent,
                Some(req.revision),
            )?;
            room = next.source_room_id;
        }
        let (etag, whole) = told(conn, &who, org_id, &id)?;
        Ok(Ok((etag, whole, room)))
    })?;
    Ok(publish(&state, stored))
}
