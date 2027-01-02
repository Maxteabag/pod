//! Artifacts of the organization. There is one of each, however many it is shared with. A change
//! makes a new revision, from the one its writer saw, and the earlier ones stay readable.
use crate::media::Media;
use crate::pieces;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::header::ETAG;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
pub(crate) use fields::{is_lean, Body};
use org_core::artifacts::{self, Access, Placed, TRANSCRIPT};
use org_core::aside::Turn;
use org_core::auth::Session;
use org_core::events::{record_artifact, ARTIFACT_CREATED};
use org_core::paging::{self, Page};
use org_core::rooms::room_access;
use org_core::search::{Sought, SEARCHES};
use org_core::settings::{DECIDE, SHARE};
use org_core::{acts, now_ms, record_audit, ApiError, AppState, Principal};
use org_merge::Version;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Deserialize;
use serde_json::{json, Value};
use sharing::{Given, Shared, Sharing};
use std::collections::BTreeSet;
use std::sync::Arc;

mod change;
mod copies;
mod delete;
mod fields;
mod files;
mod history;
mod once;
mod sharing;

/// The largest request, in bytes: a payload of the largest size, and a text of three times that.
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    let one = get(get_artifact).put(change::update).delete(delete::delete);
    Router::new()
        .route("/v1/artifacts", get(list_artifacts).post(create_artifact))
        .route("/v1/artifacts/{id}", one)
        .route("/v1/artifacts/{id}/copies", post(copies::copy))
        .route("/v1/artifacts/{id}/restore", post(change::restore))
        .route("/v1/artifacts/{id}/revisions", get(history::list))
        .route("/v1/artifacts/{id}/revisions/{rev}", get(history::one))
        .route(
            "/v1/artifacts/{id}/sharing",
            get(sharing::show).put(sharing::put),
        )
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}

const TEXT: &str = "text/markdown";
/// The most artifacts on one page of a list.
const PAGE: usize = 200;
const NEWEST_FIRST: &str = "ORDER BY a.created_at DESC, a.rowid DESC";

/// An artifact as it is, or as it was at one of its revisions.
struct Artifact {
    id: String,
    scope: String,
    scope_role: Access,
    sharing_revision: i64,
    owner_user_id: String,
    source_room_id: Option<String>,
    source_agent: Option<String>,
    created_at: i64,
    revision: u64,
    version: Version,
    sha256: String,
    size_bytes: Option<u64>,
    updated_at: i64,
    updated_by: String,
    updated_by_name: Option<String>,
    updated_by_agent: Option<String>,
    restored_from: Option<u64>,
    /// Of a copy: what it is a copy of, and by whom and when it was made.
    copied_from: Option<Value>,
}

/// The columns of an [`Artifact`]: `a` is the artifact, and `r` is where to take a revision from.
fn columns(r: &str) -> String {
    columns_with(r, &format!("{r}.content"), &format!("{r}.payload_json"))
}

/// The same, with this in place of what may be large.
fn columns_with(r: &str, content: &str, payload: &str) -> String {
    format!(
        "a.id, a.scope, a.scope_role, a.sharing_revision, a.owner_user_id, a.source_room_id,
         a.source_agent, a.created_at, {r}.revision, {r}.sha256, {r}.updated_at, {r}.updated_by,
         {r}.updated_by_agent, {r}.restored_from, {r}.artifact_kind, {r}.title, {r}.summary,
         {r}.version_label, {r}.content_type, {r}.media_id,
         (SELECT size_bytes FROM media_blobs WHERE id = {r}.media_id
          UNION ALL SELECT size_bytes FROM room_media WHERE id = {r}.media_id),
         {},
         {content}, {payload}, a.copied_from_json",
        author(r)
    )
}

/// The name of whoever wrote a revision, as they are called now. A runner is not among the users.
fn author(r: &str) -> String {
    format!(
        "(SELECT display_name FROM users WHERE id = {r}.updated_by
          UNION ALL SELECT name FROM runners WHERE 'runner:' || id = {r}.updated_by)"
    )
}

impl Artifact {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let stored = |place| -> rusqlite::Result<Option<Value>> {
            let json: Option<String> = row.get(place)?;
            Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
        };
        Ok(Self {
            id: row.get(0)?,
            scope: row.get(1)?,
            scope_role: Access::from_column(&row.get::<_, String>(2)?),
            sharing_revision: row.get(3)?,
            owner_user_id: row.get(4)?,
            source_room_id: row.get(5)?,
            source_agent: row.get(6)?,
            created_at: row.get(7)?,
            revision: row.get(8)?,
            sha256: row.get(9)?,
            updated_at: row.get(10)?,
            updated_by: row.get(11)?,
            updated_by_agent: row.get(12)?,
            restored_from: row.get(13)?,
            version: Version {
                kind: row.get(14)?,
                title: row.get(15)?,
                summary: row.get(16)?,
                version_label: row.get(17)?,
                content_type: row.get(18)?,
                file: row.get(19)?,
                content: row.get(22)?,
                payload: stored(23)?.unwrap_or_default(),
            },
            copied_from: stored(24)?,
            size_bytes: row.get(20)?,
            updated_by_name: row.get(21)?,
        })
    }

    /// The artifact as it is, and what the caller may do with it, if they may read it.
    fn readable(conn: &Connection, who: &Principal, id: &str) -> Result<(Self, Access), ApiError> {
        let found = Self::load(conn, id)?.ok_or_else(artifacts::not_found)?;
        let access = artifacts::access(conn, who, &found.placed())?;
        Ok((found, access))
    }

    fn load(conn: &Connection, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!("SELECT {} FROM artifacts a WHERE a.id = ?1", columns("a"));
        let mut stmt = conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([id], Self::from_row).optional()?)
    }

    /// As it was at this revision.
    fn at(&self, conn: &Connection, revision: u64) -> Result<Option<Self>, ApiError> {
        // The number is somebody's, and one that is too large for the database is not there either.
        let Ok(revision) = i64::try_from(revision) else {
            return Ok(None);
        };
        let sql = format!(
            "SELECT {} FROM artifacts a JOIN artifact_revisions r ON r.artifact_id = a.id
             WHERE a.id = ?1 AND r.revision = ?2",
            columns("r")
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let found = stmt.query_row(params![self.id, revision], Self::from_row);
        Ok(found.optional()?)
    }

    fn placed(&self) -> Placed<'_> {
        Placed {
            id: &self.id,
            scope: &self.scope,
            scope_role: self.scope_role,
            owner_user_id: &self.owner_user_id,
            source_room_id: self.source_room_id.as_deref(),
            created_at: self.created_at,
        }
    }

    /// The room that it is not seen outside of, if there is one.
    fn room(&self, conn: &Connection) -> Result<Option<&str>, ApiError> {
        artifacts::room_of(conn, &self.scope, self.source_room_id.as_deref())
    }

    /// Whether it is what was said in a call. It says who said what, so nobody writes in it.
    fn is_transcript(&self) -> bool {
        self.version.kind.as_deref() == Some(TRANSCRIPT)
    }

    fn etag(&self) -> String {
        format!("\"{}\"", self.revision)
    }

    /// Everything but the text, as one reader is told it.
    fn described(&self, org_id: &str, shared: &Sharing) -> Value {
        let version = &self.version;
        json!({
            "artifact_id": self.id,
            "id": self.id,
            "org_id": org_id,
            "title": version.title,
            "summary": version.summary,
            "artifact_kind": version.kind,
            "content_type": version.content_type,
            "media_id": version.file,
            "size_bytes": self.size_bytes,
            "sha256": self.sha256,
            "payload": version.payload,
            "version_label": version.version_label,
            "scope": self.scope,
            "members": shared.members(),
            "sharing": shared.summary(self),
            "revision": self.revision,
            "restored_from": self.restored_from,
            "source_room_id": self.source_room_id,
            "source_agent": self.source_agent,
            "owner_user_id": self.owner_user_id,
            "created_at": self.created_at,
            "created_by": self.owner_user_id,
            "updated_at": self.updated_at,
            "updated_by": self.updated_by,
            "updated_by_name": self.updated_by_name,
            "updated_by_agent": self.updated_by_agent,
            "copied_from": shared.copied_from,
        })
    }

    /// As it is in a list. A row without its payload says that it is not there.
    fn row(&self, org_id: &str, shared: &Sharing, is_lean: bool) -> Value {
        let mut row = self.described(org_id, shared);
        if let Some(row) = row.as_object_mut().filter(|_| is_lean) {
            row.remove("payload");
            row.insert("payload_left_out".to_string(), Value::Bool(true));
        }
        row
    }

    fn whole(self, org_id: &str, shared: &Sharing) -> Value {
        let mut whole = self.described(org_id, shared);
        whole["content"] = Value::String(self.version.content);
        whole
    }

    /// Keeps this revision among the others, and puts it into the log for those who listen. Of
    /// what belongs to a room the log does not say what it is called or what is in it.
    fn record(&self, conn: &Connection, org_id: &str, event_type: &str) -> Result<(), ApiError> {
        let version = &self.version;
        conn.execute(
            "INSERT INTO artifact_revisions (artifact_id, revision, title, summary, content_type,
                                             content, media_id, sha256, updated_at, updated_by,
                                             artifact_kind, payload_json, version_label,
                                             updated_by_agent, restored_from)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                self.id,
                self.revision,
                version.title,
                version.summary,
                version.content_type,
                version.content,
                version.file,
                self.sha256,
                self.updated_at,
                self.updated_by,
                version.kind,
                fields::stored(&version.payload),
                version.version_label,
                self.updated_by_agent,
                self.restored_from
            ],
        )?;
        let room = self.source_room_id.as_deref();
        let open = self.room(conn)?.is_none();
        let event = json!({
            "artifact_id": self.id,
            "org_id": org_id,
            "revision": self.revision,
            "restored_from": self.restored_from,
            "updated_at": self.updated_at,
            "updated_by": self.updated_by,
            "updated_by_agent": self.updated_by_agent,
            "title": open.then_some(&version.title),
            "artifact_kind": version.kind.as_ref().filter(|_| open),
            "version_label": version.version_label.as_ref().filter(|_| open),
            "content_type": open.then_some(&version.content_type),
            "media_id": version.file.as_ref().filter(|_| open),
            "sha256": open.then_some(&self.sha256),
            "source_room_id": room,
        });
        record_artifact(conn, event_type, &self.id, room, &event)
    }

    /// Writes down who made or changed it. The log of actions is read by administrators, who are
    /// not told what somebody says in a room, nor given a hash to know it by, also not of a copy.
    fn log(
        &self,
        conn: &Connection,
        who: &Principal,
        action: &str,
        mut said: Value,
    ) -> Result<(), ApiError> {
        if self.room(conn)?.is_none() && self.copied_from.is_none() {
            said["sha256"] = json!(self.sha256);
        }
        let (by, said) = (Some(who.user_id.as_str()), who.noting(said));
        record_audit(conn, by, action, &self.id, "success", &said)?;
        Ok(())
    }
}

/// What the caller gets to see of an artifact that they may read, and the ETag of its revision.
fn told(
    conn: &Connection,
    who: &Principal,
    org_id: &str,
    id: &str,
) -> Result<(String, Value), ApiError> {
    let (artifact, access) = Artifact::readable(conn, who, id)?;
    let shared = Sharing::of(conn, who, &artifact, access)?;
    Ok((artifact.etag(), artifact.whole(org_id, &shared)))
}

fn answer(status: StatusCode, (etag, whole): (String, Value)) -> Response {
    (status, [(ETAG, etag)], Json(whole)).into_response()
}

fn missing_content() -> ApiError {
    ApiError::bad_request(
        "missing_content",
        "an artifact has content, a payload, or a file named by media_id",
    )
}

#[derive(Debug, Deserialize)]
struct CreateRequest {
    title: String,
    #[serde(default)]
    summary: String,
    artifact_kind: Option<String>,
    content_type: Option<String>,
    content: Option<String>,
    media_id: Option<String>,
    payload: Option<Value>,
    version_label: Option<String>,
    scope: String,
    scope_role: Option<String>,
    members: Option<Vec<Given>>,
    source_room_id: Option<String>,
    source_agent: Option<String>,
    updated_by_agent: Option<String>,
    /// Whoever asks again with the same one gets the artifact that is there.
    client_artifact_id: Option<String>,
}

async fn create_artifact(
    State(state): State<AppState>,
    session: Session,
    Body(req): Body<CreateRequest>,
) -> Result<Response, ApiError> {
    let (status, told) = session.write(&state.db, |conn, who| {
        let name = req.client_artifact_id.as_deref();
        if let Some(known) = once::sent_before(conn, &who, name)? {
            let file = req.media_id.as_deref();
            let files = files::named_by(file, req.content.as_deref(), req.payload.as_ref());
            files::shown_before(conn, &known, &who, files)?;
            return Ok((StatusCode::OK, told(conn, &who, &state.org_id, &known)?));
        }
        artifacts::authorize_publish(conn, &who, &req.scope)?;
        // Its changes will be told in the room, so only somebody in the room can name it.
        let source = artifacts::source_of(conn, &who, &req.scope, req.source_room_id)?;
        let room = artifacts::room_of(conn, &req.scope, source.as_deref())?;
        let shared = sharing::for_new(conn, &who, &req.scope, room, req.scope_role, req.members)?;
        let act = match req.scope == "private" && shared.count() == 0 {
            true => &DECIDE,
            false => &SHARE,
        };
        acts::in_app(conn, &who, act)?;
        // Hosts from before there was a word for it say so in the other field.
        let agent = fields::agent(&who, req.updated_by_agent, req.source_agent.as_deref())?;

        let payload = fields::payload(req.payload)?;
        files::check_payload(conn, &who, &payload, room)?;
        let file = match &req.media_id {
            Some(id) => Some(files::chosen(conn, &who, id, room)?),
            None if req.content.is_none() && payload.is_null() => return Err(missing_content()),
            None => None,
        };
        let content = req.content.unwrap_or_default();
        let content_type = req.content_type.unwrap_or_else(|| match &file {
            Some(file) if content.is_empty() => file.content_type.clone(),
            _ => TEXT.to_string(),
        });
        let version = Version {
            kind: fields::kind(req.artifact_kind)?,
            title: req.title.trim().to_string(),
            summary: req.summary,
            version_label: fields::label(req.version_label)?,
            content_type,
            content,
            file: req.media_id,
            payload,
        };
        let artifact = Artifact {
            source_room_id: source,
            source_agent: req.source_agent,
            updated_by_agent: agent,
            ..Artifact::new(&who, req.scope, shared.scope_role, version, file.as_ref())
        };
        let shown = files::named(&artifact.version);
        artifact.publish(conn, &state.org_id, &who, &shared, shown, "artifact.create")?;
        once::note(conn, &who, name, &artifact.id)?;
        let told = told(conn, &who, &state.org_id, &artifact.id)?;
        Ok((StatusCode::CREATED, told))
    })?;
    state.org_events.send_replace(());
    Ok(answer(status, told))
}

impl Artifact {
    /// One of this member that nobody has seen yet. `file` is the one beside its text.
    fn new(
        who: &Principal,
        scope: String,
        scope_role: Access,
        version: Version,
        file: Option<&Media>,
    ) -> Self {
        let now = now_ms();
        Self {
            id: format!("art_{}", uuid::Uuid::new_v4().simple()),
            scope,
            scope_role,
            sharing_revision: 1,
            owner_user_id: who.user_id.clone(),
            source_room_id: None,
            source_agent: None,
            created_at: now,
            revision: 1,
            sha256: files::digest(&version.content, file),
            version,
            size_bytes: None,
            updated_at: now,
            updated_by: who.user_id.clone(),
            updated_by_name: None,
            updated_by_agent: None,
            restored_from: None,
            copied_from: None,
        }
    }

    /// Puts it among the others, for these readers and with the files that are `shown` to them, and
    /// tells whoever listens.
    fn publish(
        &self,
        conn: &Connection,
        org_id: &str,
        who: &Principal,
        shared: &Shared,
        shown: BTreeSet<String>,
        action: &str,
    ) -> Result<(), ApiError> {
        self.insert(conn)?;
        shared.give(conn, &self.id)?;
        files::show(conn, self, who, shown)?;
        self.record(conn, org_id, ARTIFACT_CREATED)?;
        let said = json!({"scope": self.scope, "members": shared.said()});
        self.log(conn, who, action, said)
    }

    /// Refuses one of which a list would have too much to say.
    fn check(&self) -> Result<(), ApiError> {
        let version = &self.version;
        let agent = self.source_agent.as_deref().unwrap_or_default();
        fields::check_said([
            &version.title,
            &version.summary,
            &version.content_type,
            agent,
        ])
    }

    fn insert(&self, conn: &Connection) -> Result<(), ApiError> {
        self.check()?;
        let version = &self.version;
        conn.execute(
            "INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                    owner_user_id, source_room_id, source_agent, created_at,
                                    revision, updated_at, updated_by, media_id, artifact_kind,
                                    payload_json, version_label, updated_by_agent, scope_role,
                                    sharing_revision, copied_from_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19, ?20, ?21, ?22)",
            params![
                self.id,
                version.title,
                version.summary,
                version.content_type,
                version.content,
                self.sha256,
                self.scope,
                self.owner_user_id,
                self.source_room_id,
                self.source_agent,
                self.created_at,
                self.revision,
                self.updated_at,
                self.updated_by,
                version.file,
                version.kind,
                fields::stored(&version.payload),
                version.version_label,
                self.updated_by_agent,
                self.scope_role.as_str(),
                self.sharing_revision,
                self.copied_from.as_ref().map(Value::to_string)
            ],
        )?;
        Ok(())
    }
}

/// The IDs of all artifacts there are, from the newest on.
pub(crate) fn all(conn: &Connection) -> Result<Vec<String>, ApiError> {
    let sql = format!("SELECT a.id FROM artifacts a {NEWEST_FIRST}");
    let mut stmt = conn.prepare_cached(&sql)?;
    let ids = stmt.query_map([], |row| row.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

/// An artifact as it is in a list, for somebody who may read it, and the room that it belongs to.
pub(crate) fn listed(
    conn: &Connection,
    who: &Principal,
    org_id: &str,
    id: &str,
    is_lean: bool,
) -> Result<Option<(Option<String>, Value)>, ApiError> {
    let Some(artifact) = Artifact::load(conn, id)? else {
        return Ok(None);
    };
    let access = artifacts::seen(conn, who, &artifact.placed())?;
    if access == Access::None {
        return Ok(None);
    }
    let room = artifact.room(conn)?.map(str::to_string);
    let shared = Sharing::of(conn, who, &artifact, access)?;
    Ok(Some((room, artifact.row(org_id, &shared, is_lean))))
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    scope: Option<String>,
    q: Option<String>,
    /// Only what was made as this, as `call_transcript` or `podcast`.
    kind: Option<String>,
    /// `none`: every row without it.
    payload: Option<String>,
    /// Only what comes after the page that ended here.
    before: Option<String>,
    limit: Option<usize>,
}

/// A list that somebody asked for.
struct List {
    state: AppState,
    session: Session,
    whose: String,
    scope: Option<String>,
    sought: Option<Sought>,
    kind: Option<String>,
    is_lean: bool,
}

/// Where a list goes on: when the last one before it was made, and its number in the table.
type Place = (i64, i64);

/// So many bytes are read of a list, or gone through for it, before others get to the database again.
const AT_A_TIME: usize = 1024 * 1024;
/// What an artifact counts for at least. It is looked up in several places who may see it.
const ROW: usize = 4 * 1024;

impl List {
    /// What the reader may do with it, if it belongs into this list.
    fn access(
        &self,
        conn: &Connection,
        who: &Principal,
        artifact: &Artifact,
    ) -> Result<Access, ApiError> {
        // What belongs to a room is listed for whoever asks for that room, and never among the
        // rest: there it would be carried from one conversation into another.
        let scope = self.scope.as_deref();
        let wanted = match artifact.room(conn)? {
            Some(its) => scope.and_then(|scope| scope.strip_prefix("room:")) == Some(its),
            None => scope.is_none_or(|scope| scope == artifact.scope),
        };
        if !wanted || (self.kind.is_some() && self.kind != artifact.version.kind) {
            return Ok(Access::None);
        }
        artifacts::seen(conn, who, &artifact.placed())
    }

    /// Hands on the rows after this place, each with its texts if there is something to look for,
    /// for as long as `take` takes them and it is not too much at once. The answer is how far it
    /// has come, and whether nothing comes after that.
    fn each(
        &self,
        mut place: Place,
        mut take: impl FnMut(Place, Value, [String; 3]) -> Result<bool, ApiError>,
    ) -> Result<(Place, bool), ApiError> {
        let scope = self.scope.as_deref();
        let room = scope.and_then(|scope| scope.strip_prefix("room:"));
        let payload = match self.is_lean {
            true => "NULL",
            false => "a.payload_json",
        };
        // When an artifact was made never changes, and so none moves from one page to another.
        let sql = format!(
            "SELECT {}, a.rowid AS number, coalesce(octet_length({payload}), 0) AS length
             FROM artifacts a
             WHERE a.created_at <= ?1 AND (a.created_at < ?1 OR a.rowid < ?2) {NEWEST_FIRST}",
            columns_with("a", "''", payload)
        );
        self.session.read(&self.state.db, |conn, who| {
            if let Some(room) = room {
                room_access(conn, &who, room)?;
            }
            let mut text = conn.prepare_cached("SELECT content FROM artifacts WHERE rowid = ?1")?;
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params![place.0, place.1])?;
            let mut read = 0;
            while let Some(row) = rows.next()? {
                if read >= AT_A_TIME {
                    return Ok((place, false));
                }
                read += ROW + row.get::<_, usize>("length")?;
                let artifact = Artifact::from_row(row)?;
                let its = (artifact.created_at, row.get("number")?);
                let access = self.access(conn, &who, &artifact)?;
                if access > Access::None {
                    let shared = Sharing::of(conn, &who, &artifact, access)?;
                    let row = artifact.row(&self.state.org_id, &shared, self.is_lean);
                    // It may be large, and is only read where it is of use.
                    let content = match self.sought {
                        Some(_) => text.query_row([its.1], |row| row.get(0))?,
                        None => String::new(),
                    };
                    let Version { title, summary, .. } = artifact.version;
                    let texts = [title, summary, content];
                    read += texts.iter().map(String::len).sum::<usize>();
                    if !take(its, row, texts)? {
                        return Ok((place, false));
                    }
                }
                place = its;
            }
            Ok((place, true))
        })
    }

    /// Adds to the page what comes next. The answer is how far it has come with that, and whether
    /// nothing comes after it.
    fn step(
        &self,
        mut place: Place,
        mut page: Page<Value>,
    ) -> Result<(Page<Value>, Place, bool), ApiError> {
        let Some(sought) = &self.sought else {
            let (place, is_over) = self.each(place, |_, row, _| page.take(row))?;
            return Ok((page, place, is_over));
        };
        let mut read = Vec::new();
        let (end, is_over) = self.each(place, |its, row, texts| {
            read.push((its, row, texts));
            Ok(true)
        })?;
        // Others have the database while the texts are gone through.
        for (its, row, texts) in read {
            if sought.is_in(&texts) && !page.take(row)? {
                return Ok((page, place, false));
            }
            place = its;
        }
        Ok((page, end, is_over))
    }

    /// Their turn to search on in it. Where nothing is looked for, they need none.
    async fn turn(&self) -> Option<Turn<'static>> {
        self.sought.as_ref()?;
        Some(SEARCHES.turn(&self.whose).await)
    }

    /// The next of it, as much as `page` takes, and where it goes on after that.
    async fn part(
        self: &Arc<Self>,
        turn: Option<Turn<'_>>,
        mut place: Place,
        mut page: Page<Value>,
    ) -> Result<(Page<Value>, Place), ApiError> {
        let mut is_over = false;
        while !is_over && !page.has_more {
            let list = Arc::clone(self);
            let step = move || list.step(place, page);
            (page, place, is_over) = match &turn {
                Some(turn) => turn.run(step).await??,
                None => step()?,
            };
            self.state.db.others_first().await;
        }
        Ok((page, place))
    }
}

async fn list_artifacts(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<ListQuery>,
) -> Result<Response, ApiError> {
    let given = |field: Option<String>| {
        let field = field.map(|text| text.trim().to_string());
        field.filter(|text| !text.is_empty())
    };
    let is_lean = is_lean(query.payload.as_deref())?;
    let before = query.before.as_deref();
    let before = before.map(|mark| paging::place::<(i64, String)>(mark, "before"));
    let before = before.transpose()?;
    // Whoever does not ask for a part of it gets all of it.
    let is_paged = before.is_some() || query.limit.is_some();
    let (whose, place) = session.read(&state.db, |conn, who| {
        let Some((moment, last)) = before else {
            return Ok((who.whose(), (i64::MAX, i64::MAX)));
        };
        // The one that the page before ended with may be gone. Then those of its moment come once
        // more, for it is not known which of them were there before it.
        let number = conn
            .prepare_cached("SELECT rowid FROM artifacts WHERE id = ?1")?
            .query_row([last], |row| row.get(0))
            .optional()?;
        Ok((who.whose(), (moment, number.unwrap_or(i64::MAX))))
    })?;
    let sought = Sought::read(&whose, query.q.unwrap_or_default()).await?;
    let (sought, turn) = sought.unzip();
    let list = Arc::new(List {
        state,
        session,
        whose,
        scope: given(query.scope),
        sought,
        kind: given(query.kind),
        is_lean,
    });
    let page = match is_paged {
        true => Page::new(query.limit.unwrap_or(PAGE).clamp(1, PAGE)),
        false => Page::piece(),
    };
    let (page, place) = list.part(turn, place, page).await?;
    if is_paged {
        let last = page.rows.last().filter(|_| page.has_more);
        let next = last.map(|row| paging::mark(&[&row["created_at"], &row["id"]]));
        let next = next.transpose()?;
        let answer = json!({"artifacts": page.rows, "next": next, "has_more": page.has_more});
        return Ok(Json(answer).into_response());
    }
    if !page.has_more {
        return Ok(Json(json!({"artifacts": page.rows})).into_response());
    }
    Ok(pieces::answer(move |mut answer| async move {
        let (mut page, mut place) = (page, place);
        answer.text(r#"{"artifacts":["#);
        while page.has_more {
            answer.rows(page.rows).await?;
            (page, place) = list.part(list.turn().await, place, Page::piece()).await?;
        }
        answer.rows(page.rows).await?;
        answer.text("]}");
        Ok(answer)
    }))
}

async fn get_artifact(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let told = session.read(&state.db, |conn, who| told(conn, &who, &state.org_id, &id))?;
    Ok(answer(StatusCode::OK, told))
}
