//! Artifacts of the organization. Each change makes a new revision, from the one its writer saw,
//! and the earlier ones stay readable.
use crate::media::{self, Media};
use axum::extract::{Path, Query, State};
use axum::http::header::{ETAG, IF_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use org_core::artifacts::Placed;
use org_core::auth::Session;
use org_core::events::{record_artifact, ARTIFACT_CREATED, ARTIFACT_UPDATED};
use org_core::rooms::room_access;
use org_core::{artifacts, now_ms, record_audit, sha256_hex, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/artifacts", get(list_artifacts).post(create_artifact))
        .route("/v1/artifacts/{id}", get(get_artifact).put(update_artifact))
        .route("/v1/artifacts/{id}/revisions", get(list_revisions))
        .route("/v1/artifacts/{id}/revisions/{rev}", get(get_revision))
}

const TEXT: &str = "text/markdown";

/// An artifact as it is, or as it was at one of its revisions.
struct Artifact {
    id: String,
    scope: String,
    owner_user_id: String,
    source_room_id: Option<String>,
    source_agent: Option<String>,
    created_at: i64,
    revision: u64,
    title: String,
    summary: String,
    content_type: String,
    content: String,
    media_id: Option<String>,
    sha256: String,
    updated_at: i64,
    updated_by: String,
    /// What the server itself made it as. `None`: somebody wrote it.
    kind: Option<String>,
}

/// The columns of an [`Artifact`]: `a` is the artifact, and `r` is where to take a revision from.
fn columns(r: &str) -> String {
    format!(
        "a.id, a.scope, a.owner_user_id, a.source_room_id, a.source_agent, a.created_at,
         {r}.revision, {r}.title, {r}.summary, {r}.content_type, {r}.content, {r}.media_id,
         {r}.sha256, {r}.updated_at, {r}.updated_by, a.artifact_kind"
    )
}

impl Artifact {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            scope: row.get(1)?,
            owner_user_id: row.get(2)?,
            source_room_id: row.get(3)?,
            source_agent: row.get(4)?,
            created_at: row.get(5)?,
            revision: row.get(6)?,
            title: row.get(7)?,
            summary: row.get(8)?,
            content_type: row.get(9)?,
            content: row.get(10)?,
            media_id: row.get(11)?,
            sha256: row.get(12)?,
            updated_at: row.get(13)?,
            updated_by: row.get(14)?,
            kind: row.get(15)?,
        })
    }

    /// The artifact as it is, if the caller may read it.
    fn readable(conn: &Connection, principal: &Principal, id: &str) -> Result<Self, ApiError> {
        let sql = format!("SELECT {} FROM artifacts a WHERE a.id = ?1", columns("a"));
        let found = conn
            .query_row(&sql, [id], Self::from_row)
            .optional()?
            .ok_or_else(|| ApiError::not_found("artifact_not_found", "artifact not found"))?;
        artifacts::check_read(conn, principal, &found.placed())?;
        Ok(found)
    }

    fn placed(&self) -> Placed<'_> {
        Placed {
            id: &self.id,
            scope: &self.scope,
            owner_user_id: &self.owner_user_id,
            source_room_id: self.source_room_id.as_deref(),
            created_at: self.created_at,
        }
    }

    /// The room that it is not seen outside of, if there is one.
    fn room(&self, conn: &Connection) -> Result<Option<&str>, ApiError> {
        artifacts::room_of(conn, &self.scope, self.source_room_id.as_deref())
    }

    /// Whether a file stands for it, for it has no text of its own.
    fn is_file(&self) -> bool {
        self.content.is_empty() && self.media_id.is_some()
    }

    fn etag(&self) -> String {
        format!("\"{}\"", self.revision)
    }

    /// Everything but the content.
    fn described(&self, org_id: &str) -> Value {
        json!({
            "artifact_id": self.id,
            "id": self.id,
            "org_id": org_id,
            "title": self.title,
            "summary": self.summary,
            "content_type": self.content_type,
            "media_id": self.media_id,
            "sha256": self.sha256,
            "scope": self.scope,
            "revision": self.revision,
            "source_room_id": self.source_room_id,
            "source_agent": self.source_agent,
            "owner_user_id": self.owner_user_id,
            "created_at": self.created_at,
            "created_by": self.owner_user_id,
            "updated_at": self.updated_at,
            "updated_by": self.updated_by,
            "artifact_kind": self.kind,
        })
    }

    fn whole(self, org_id: &str) -> Value {
        let mut whole = self.described(org_id);
        whole["content"] = Value::String(self.content);
        whole
    }

    fn answer(self, status: StatusCode, org_id: &str) -> Response {
        let etag = [(ETAG, self.etag())];
        (status, etag, Json(self.whole(org_id))).into_response()
    }

    /// Keeps this revision among the others, and puts it into the log for those who listen. Of
    /// what belongs to a room the log does not say what it is called or what is in it.
    fn record(&self, conn: &Connection, org_id: &str, event_type: &str) -> Result<(), ApiError> {
        conn.execute(
            "INSERT INTO artifact_revisions (artifact_id, revision, title, summary, content_type,
                                             content, media_id, sha256, updated_at, updated_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                self.id,
                self.revision,
                self.title,
                self.summary,
                self.content_type,
                self.content,
                self.media_id,
                self.sha256,
                self.updated_at,
                self.updated_by
            ],
        )?;
        let room = self.source_room_id.as_deref();
        let open = self.room(conn)?.is_none();
        let event = json!({
            "artifact_id": self.id,
            "org_id": org_id,
            "revision": self.revision,
            "updated_at": self.updated_at,
            "updated_by": self.updated_by,
            "title": open.then_some(&self.title),
            "content_type": open.then_some(&self.content_type),
            "media_id": self.media_id.as_ref().filter(|_| open),
            "sha256": open.then_some(&self.sha256),
            "source_room_id": room,
        });
        record_artifact(conn, event_type, &self.id, room, &event)
    }

    /// Writes down who made or changed it. The log of actions is read by administrators, who are
    /// not told what somebody says in a room, nor given a hash to know it by.
    fn log(
        &self,
        conn: &Connection,
        who: &Principal,
        action: &str,
        mut said: Value,
    ) -> Result<(), ApiError> {
        if self.room(conn)?.is_none() {
            said["sha256"] = json!(self.sha256);
        }
        record_audit(conn, Some(&who.user_id), action, &self.id, "success", &said)?;
        Ok(())
    }

    /// Opens the files it shows to its readers: the one beside the text, and those the text
    /// names. Whoever wrote the text can only show what they may read themselves, and what is a
    /// room's stays the room's.
    fn show_files(&self, conn: &Connection, writer: &Principal) -> Result<(), ApiError> {
        let mut files = media::named_in(&self.content);
        files.extend(self.media_id.as_deref());
        for id in files {
            let file = match media::readable(conn, writer, id) {
                Err(err) if err.status == StatusCode::FORBIDDEN => None,
                found => found?,
            };
            if let Some(file) = file.filter(|file| file.room_id.is_none()) {
                conn.execute(
                    "INSERT OR IGNORE INTO artifact_media (media_id, artifact_id) VALUES (?1, ?2)",
                    [&file.id, &self.id],
                )?;
            }
        }
        Ok(())
    }
}

/// An artifact is known by its text or, where it has none, by the file that stands for it.
fn digest(content: &str, file: Option<&Media>) -> String {
    match file {
        Some(file) if content.is_empty() => file.sha256.clone(),
        _ => sha256_hex(content.as_bytes()),
    }
}

fn missing_content() -> ApiError {
    ApiError::bad_request(
        "missing_content",
        "an artifact has content, or a file named by media_id",
    )
}

/// The file that somebody wants to show, if they may. One of a room is not shown outside of it.
/// `room` is where the artifact is seen.
fn chosen_file(
    conn: &Connection,
    principal: &Principal,
    media_id: &str,
    room: Option<&str>,
) -> Result<Media, ApiError> {
    let file = media::readable(conn, principal, media_id)?.ok_or_else(media::not_found)?;
    if file.room_id.is_some() && file.room_id.as_deref() != room {
        return Err(artifacts::dm_scope_required());
    }
    Ok(file)
}

#[derive(Debug, Deserialize)]
struct CreateArtifactRequest {
    title: String,
    #[serde(default)]
    summary: String,
    content_type: Option<String>,
    content: Option<String>,
    media_id: Option<String>,
    scope: String,
    source_room_id: Option<String>,
    source_agent: Option<String>,
}

async fn create_artifact(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<CreateArtifactRequest>,
) -> Result<Response, ApiError> {
    let artifact = session.write(&state.db, |conn, principal| {
        artifacts::authorize_publish(conn, &principal, &req.scope)?;
        if let Some(slug) = req.scope.strip_prefix("group:") {
            let exists = conn
                .prepare_cached("SELECT 1 FROM groups WHERE slug = ?1")?
                .exists([slug])?;
            if !exists {
                return Err(ApiError::not_found("group_not_found", "group not found"));
            }
        }
        // Its changes will be told in the room, so only somebody in the room can name it.
        let source = artifacts::source_of(conn, &principal, &req.scope, req.source_room_id)?;
        let room = artifacts::room_of(conn, &req.scope, source.as_deref())?;
        let file = match &req.media_id {
            Some(id) => Some(chosen_file(conn, &principal, id, room)?),
            None if req.content.is_none() => return Err(missing_content()),
            None => None,
        };
        let content = req.content.unwrap_or_default();
        let content_type = req.content_type.unwrap_or_else(|| match &file {
            Some(file) if content.is_empty() => file.content_type.clone(),
            _ => TEXT.to_string(),
        });
        let now = now_ms();
        let artifact = Artifact {
            id: format!("art_{}", uuid::Uuid::new_v4().simple()),
            scope: req.scope,
            owner_user_id: principal.user_id.clone(),
            source_room_id: source,
            source_agent: req.source_agent,
            created_at: now,
            revision: 1,
            title: req.title.trim().to_string(),
            summary: req.summary,
            content_type,
            sha256: digest(&content, file.as_ref()),
            content,
            media_id: req.media_id,
            updated_at: now,
            updated_by: principal.user_id.clone(),
            kind: None,
        };
        conn.execute(
            "INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                    owner_user_id, source_room_id, source_agent, created_at,
                                    revision, updated_at, updated_by, media_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                artifact.id,
                artifact.title,
                artifact.summary,
                artifact.content_type,
                artifact.content,
                artifact.sha256,
                artifact.scope,
                artifact.owner_user_id,
                artifact.source_room_id,
                artifact.source_agent,
                artifact.created_at,
                artifact.revision,
                artifact.updated_at,
                artifact.updated_by,
                artifact.media_id
            ],
        )?;
        artifact.show_files(conn, &principal)?;
        artifact.record(conn, &state.org_id, ARTIFACT_CREATED)?;
        let said = json!({"scope": artifact.scope});
        artifact.log(conn, &principal, "artifact.create", said)?;
        Ok(artifact)
    })?;
    state.org_events.send_replace(());
    Ok(artifact.answer(StatusCode::CREATED, &state.org_id))
}

#[derive(Debug, Deserialize)]
struct UpdateArtifactRequest {
    title: Option<String>,
    summary: Option<String>,
    content_type: Option<String>,
    content: Option<String>,
    /// `null` takes the file away. Left out, the file stays.
    #[serde(default, deserialize_with = "present")]
    media_id: Option<Option<String>>,
    /// Cannot be changed. It is read to say so.
    scope: Option<String>,
    expected_revision: Option<u64>,
}

/// Tells `null` from a field that is not there.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

impl UpdateArtifactRequest {
    fn changes_nothing(&self) -> bool {
        self.title.is_none()
            && self.summary.is_none()
            && self.content_type.is_none()
            && self.content.is_none()
            && self.media_id.is_none()
    }

    /// The revision that follows `before`.
    fn applied_to(
        self,
        before: Artifact,
        conn: &Connection,
        writer: &Principal,
    ) -> Result<Artifact, ApiError> {
        let new_file = self.media_id.is_some();
        let file = match self.media_id {
            Some(Some(id)) => Some(chosen_file(conn, writer, &id, before.room(conn)?)?),
            Some(None) => None,
            None => match &before.media_id {
                Some(id) => media::load(conn, id)?,
                None => None,
            },
        };
        if before.is_file() && file.is_none() && self.content.is_none() {
            return Err(missing_content());
        }
        let was_file = before.is_file();
        let content = self.content.unwrap_or(before.content);
        let is_file = content.is_empty() && file.is_some();
        // A text in place of a file is not of the type of the file, nor the other way round.
        let content_type = self.content_type.unwrap_or_else(|| match &file {
            Some(file) if is_file && (new_file || !was_file) => file.content_type.clone(),
            _ if was_file && !is_file => TEXT.to_string(),
            _ => before.content_type,
        });
        Ok(Artifact {
            revision: before.revision + 1,
            title: self
                .title
                .map_or(before.title, |title| title.trim().to_string()),
            summary: self.summary.unwrap_or(before.summary),
            content_type,
            sha256: digest(&content, file.as_ref()),
            content,
            media_id: file.map(|file| file.id),
            // The clock of the machine may have been set back in the meantime.
            updated_at: now_ms().max(before.updated_at),
            updated_by: writer.user_id.clone(),
            ..before
        })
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

/// Somebody else was first. The writer reads what they wrote, and tries again from there.
fn stale(current: &Artifact) -> Response {
    let refusal = json!({
        "error": "revision_conflict",
        "message": format!("the artifact is at revision {} now", current.revision),
        "current_revision": current.revision,
    });
    (
        StatusCode::CONFLICT,
        [(ETAG, current.etag())],
        Json(refusal),
    )
        .into_response()
}

async fn update_artifact(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateArtifactRequest>,
) -> Result<Response, ApiError> {
    let changed = session.write(&state.db, |conn, principal| {
        let before = Artifact::readable(conn, &principal, &id)?;
        if before.kind.is_some() {
            return Err(ApiError::forbidden(
                "transcript_fixed",
                "a transcript cannot be changed; write a new artifact instead",
            ));
        }
        artifacts::authorize_change(conn, &principal, &before.placed())?;
        if req
            .scope
            .as_ref()
            .is_some_and(|scope| *scope != before.scope)
        {
            if before.room(conn)?.is_some() {
                return Err(artifacts::dm_scope_fixed());
            }
            return Err(ApiError::bad_request(
                "scope_fixed",
                "an artifact stays in the scope it was made for; publish a new one instead",
            ));
        }
        if req.changes_nothing() {
            return Err(ApiError::bad_request(
                "empty_update",
                "name at least one of title, summary, content, content_type and media_id",
            ));
        }
        if seen_revision(&headers, req.expected_revision)? != before.revision {
            return Ok(Err(before));
        }

        let shows_anew = req.content.is_some() || req.media_id.is_some();
        let artifact = req.applied_to(before, conn, &principal)?;
        conn.execute(
            "UPDATE artifacts SET revision = ?2, title = ?3, summary = ?4, content_type = ?5,
                    content = ?6, media_id = ?7, sha256 = ?8, updated_at = ?9, updated_by = ?10
             WHERE id = ?1",
            params![
                artifact.id,
                artifact.revision,
                artifact.title,
                artifact.summary,
                artifact.content_type,
                artifact.content,
                artifact.media_id,
                artifact.sha256,
                artifact.updated_at,
                artifact.updated_by
            ],
        )?;
        if shows_anew {
            artifact.show_files(conn, &principal)?;
        }
        artifact.record(conn, &state.org_id, ARTIFACT_UPDATED)?;
        let said = json!({"revision": artifact.revision});
        artifact.log(conn, &principal, "artifact.update", said)?;
        Ok(Ok(artifact))
    })?;
    match changed {
        Ok(artifact) => {
            state.org_events.send_replace(());
            if let Some(room) = &artifact.source_room_id {
                org_rooms::artifact_changed(&state, room);
            }
            Ok(artifact.answer(StatusCode::OK, &state.org_id))
        }
        Err(current) => Ok(stale(&current)),
    }
}

#[derive(Debug, Deserialize)]
struct ListArtifactsQuery {
    scope: Option<String>,
    q: Option<String>,
    /// Only what the server itself made as this, as `call_transcript`.
    kind: Option<String>,
}

async fn list_artifacts(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<ListArtifactsQuery>,
) -> Result<Json<Value>, ApiError> {
    let wanted = |field: Option<String>| {
        let field = field.map(|text| text.trim().to_string());
        field.filter(|text| !text.is_empty())
    };
    let scope = wanted(query.scope);
    let q = wanted(query.q).map(|q| q.to_lowercase());
    let kind = wanted(query.kind);
    let room = scope
        .as_deref()
        .and_then(|scope| scope.strip_prefix("room:"));

    let artifacts = session.read(&state.db, |conn, principal| {
        if let Some(room) = room {
            room_access(conn, &principal, room)?;
        }
        let sql = format!(
            "SELECT {} FROM artifacts a ORDER BY a.created_at DESC",
            columns("a")
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let artifact = Artifact::from_row(row)?;
            // What belongs to a room is listed for whoever asks for that room, and never among
            // the rest: there it would be carried from one conversation into another.
            let wanted = match artifact.room(conn)? {
                Some(its) => room == Some(its),
                None => scope.as_ref().is_none_or(|scope| *scope == artifact.scope),
            };
            let of_kind = kind.is_none() || kind == artifact.kind;
            if !wanted || !of_kind || !artifacts::may_read(conn, &principal, &artifact.placed())? {
                continue;
            }
            if let Some(q) = &q {
                let Artifact {
                    title,
                    summary,
                    content,
                    ..
                } = &artifact;
                let text = format!("{title}\n{summary}\n{content}").to_lowercase();
                if !text.contains(q) {
                    continue;
                }
            }
            out.push(artifact.described(&state.org_id));
        }
        Ok(out)
    })?;

    Ok(Json(json!({"artifacts": artifacts})))
}

async fn get_artifact(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let artifact = session.read(&state.db, |conn, principal| {
        Artifact::readable(conn, &principal, &id)
    })?;
    Ok(artifact.answer(StatusCode::OK, &state.org_id))
}

/// The latest first.
async fn list_revisions(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let revisions = session.read(&state.db, |conn, principal| {
        Artifact::readable(conn, &principal, &id)?;
        let mut stmt = conn.prepare_cached(
            "SELECT revision, sha256, updated_at, updated_by, summary FROM artifact_revisions
             WHERE artifact_id = ?1 ORDER BY revision DESC",
        )?;
        let revisions = stmt.query_map([&id], |row| {
            Ok(json!({
                "revision": row.get::<_, u64>(0)?,
                "sha256": row.get::<_, String>(1)?,
                "updated_at": row.get::<_, i64>(2)?,
                "updated_by": row.get::<_, String>(3)?,
                "summary": row.get::<_, String>(4)?,
            }))
        })?;
        Ok(revisions.collect::<Result<Vec<_>, _>>()?)
    })?;
    Ok(Json(json!({"artifact_id": id, "revisions": revisions})))
}

async fn get_revision(
    State(state): State<AppState>,
    session: Session,
    Path((id, revision)): Path<(String, i64)>,
) -> Result<Json<Value>, ApiError> {
    let artifact = session.read(&state.db, |conn, principal| {
        Artifact::readable(conn, &principal, &id)?;
        let sql = format!(
            "SELECT {} FROM artifacts a JOIN artifact_revisions r ON r.artifact_id = a.id
             WHERE a.id = ?1 AND r.revision = ?2",
            columns("r")
        );
        conn.query_row(&sql, params![id, revision], Artifact::from_row)
            .optional()?
            .ok_or_else(|| {
                ApiError::not_found("revision_not_found", "the artifact has no such revision")
            })
    })?;
    Ok(Json(artifact.whole(&state.org_id)))
}
