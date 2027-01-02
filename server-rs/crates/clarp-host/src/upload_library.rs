//! The two transports share one durable directory. File operations always start
//! at an open uploads directory, never a path supplied by a client or SQLite.
use super::*;
use crate::bound_privacy::{Reader, reader_of};
use crate::files::{beneath, open};
use crate::own_device;
use axum::extract::{FromRequestParts, Path as Param};
use axum::http::{HeaderMap, Method, request::Parts};
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use uploads::{Upload, disk};

#[path = "upload_original.rs"]
pub(super) mod original;
#[path = "upload_stream.rs"]
mod stream;

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "unknown upload")
}

/// Required on reads and mutations, including requests that replay a receipt.
/// A session in a URL, header or body is never evidence of caller identity.
pub(super) struct Access(pub(super) Option<String>);

impl FromRequestParts<App> for Access {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let principal = parts.extensions.get::<Principal>().ok_or_else(missing)?;
        let path = parts.uri.path();
        let library = path.starts_with("/uploads") || path.starts_with("/upload-file/");
        if library
            && (app.config.auth_token.is_empty()
                || matches!(
                    principal,
                    Principal::Device {
                        scope: Scope::Limited,
                        ..
                    }
                ))
        {
            return Err(missing());
        }
        // Whoever writes to an agent sends it files too, and the original of a picture after it. What
        // was sent before is there for a device that is the user's own.
        let sends = !library || parts.method == Method::PUT;
        if !sends && principal.device_id().is_some() && !principal.owner_connection(app) {
            return Err(match own_device::not_theirs_yet(app, principal) {
                Some(device) => {
                    let why = own_device::refused_to(app, &device, &parts.method).await;
                    why.into()
                }
                None => missing(),
            });
        }
        let reader = match parts.extensions.get::<Reader>() {
            Some(reader) => reader.clone(),
            None => reader_of(app, Some(principal), &parts.headers).await?,
        };
        match reader {
            Reader::Owner => Ok(Self(None)),
            Reader::Agent { agent_id, .. } => {
                let directory = app.fleet.directory();
                let member = directory.by_id(&agent_id).ok_or_else(missing)?;
                Ok(Self(Some(member.record.session.clone())))
            }
            _ => Err(missing()),
        }
    }
}

impl Access {
    pub(super) fn check(&self, session: &str) -> Result<(), ApiError> {
        if self
            .0
            .as_ref()
            .is_some_and(|s| s != session || media::upload_directory(s) != *s)
        {
            return Err(missing());
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub(super) struct UploadRecord {
    id: String,
    session: String,
    agent_name: String,
    filename: String,
    stored_name: String,
    path: String,
    url: String,
    mime_type: String,
    kind: String,
    size_bytes: u64,
    sha256: String,
    source: String,
    idempotency_key: Option<String>,
    created_at: i64,
    /// The full-resolution original took the place of the copy that was uploaded first.
    upgraded_to_original: bool,
}

fn database(root: &Path) -> Result<Connection, ApiError> {
    // Concurrent first readers cannot both switch SQLite into WAL mode.
    static INITIALIZING: Mutex<()> = Mutex::new(());
    let _guard = INITIALIZING.lock().map_err(disk)?;
    let db = Connection::open(root.with_file_name("uploads.db")).map_err(disk)?;
    db.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS uploads(
        id TEXT PRIMARY KEY, session TEXT NOT NULL, agent_name TEXT NOT NULL,
        filename TEXT NOT NULL, stored_name TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
        mime_type TEXT NOT NULL, kind TEXT NOT NULL, size_bytes INTEGER NOT NULL,
        sha256 TEXT NOT NULL, source TEXT NOT NULL, idempotency_key TEXT, created_at INTEGER NOT NULL,
        UNIQUE(session,idempotency_key));
        CREATE INDEX IF NOT EXISTS uploads_recent ON uploads(created_at DESC,id);").map_err(disk)?;
    let upgradable = || {
        db.prepare("SELECT 1 FROM pragma_table_info('uploads') WHERE name='upgraded_to_original'")
            .and_then(|mut found| found.exists([]))
    };
    if !upgradable().map_err(disk)?
        && let Err(error) = db.execute_batch(
            "ALTER TABLE uploads ADD COLUMN upgraded_to_original INTEGER NOT NULL DEFAULT 0",
        )
        // Another Host process may have added it in between.
        && !upgradable().map_err(disk)?
    {
        return Err(disk(error));
    }
    Ok(db)
}

fn current_name(app: &App, session: &str) -> Option<String> {
    app.fleet
        .directory()
        .by_session_any(session)
        .map(|m| m.record.persona.clone())
        .filter(|s| !s.is_empty())
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<UploadRecord> {
    let id: String = r.get("id")?;
    Ok(UploadRecord {
        url: format!("/uploads/{id}/content"),
        id,
        session: r.get("session")?,
        agent_name: r.get("agent_name")?,
        filename: r.get("filename")?,
        stored_name: r.get("stored_name")?,
        path: r.get("path")?,
        mime_type: r.get("mime_type")?,
        kind: r.get("kind")?,
        size_bytes: r.get("size_bytes")?,
        sha256: r.get("sha256")?,
        source: r.get("source")?,
        idempotency_key: r.get("idempotency_key")?,
        created_at: r.get("created_at")?,
        upgraded_to_original: r.get("upgraded_to_original")?,
    })
}

fn mime(name: &str, declared: &str) -> String {
    let declared = declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if declared != "application/octet-stream"
        && declared.contains('/')
        && declared
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/.+-_".contains(&b))
    {
        return declared;
    }
    match Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "m4a" | "m4b" => "audio/mp4".into(),
        _ => mime_guess::from_path(name)
            .first_or_octet_stream()
            .to_string(),
    }
}

fn kind(mime: &str) -> &'static str {
    match mime.split('/').next() {
        Some("image") => "image",
        Some("audio") => "audio",
        Some("video") => "video",
        Some("text") => "document",
        _ if matches!(
            mime,
            "application/pdf" | "application/json" | "application/msword" | "application/rtf"
        ) || mime.starts_with("application/vnd.openxmlformats-")
            || mime.starts_with("application/vnd.oasis.") =>
        {
            "document"
        }
        _ => "file",
    }
}

// Hosts use u-<digest>-name for uploads with an upload id and <8hex>-name otherwise.
fn filename(name: &str) -> Option<&str> {
    if name.contains(['/', '\\', '\0']) || name.chars().any(char::is_control) {
        return None;
    }
    let (key, leaf) = name.strip_prefix("u-").unwrap_or(name).split_once('-')?;
    (!key.is_empty()
        && (name.starts_with("u-") || key.len() == 8)
        && key.bytes().all(|b| b.is_ascii_hexdigit())
        && !leaf.is_empty()
        && !leaf.starts_with('.'))
    .then_some(leaf)
}

struct Opened {
    directory: File,
    file: File,
    path: PathBuf,
}

fn locate(root: &Path, session: &str, name: &str) -> std::io::Result<Opened> {
    let invalid = || std::io::Error::other("invalid upload");
    if validate_upload_session(session).is_err()
        || media::upload_directory(session) != session
        || filename(name).is_none()
    {
        return Err(invalid());
    }
    let uploads = open(root, true)?;
    let directory = open(&beneath(&uploads, session), true)?;
    let file = open(&beneath(&directory, name), false)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(invalid());
    }
    Ok(Opened {
        directory,
        file,
        path: root.canonicalize()?.join(session).join(name),
    })
}

impl UploadRecord {
    fn refresh(&mut self, app: &App) {
        if let Some(name) = current_name(app, &self.session) {
            self.agent_name = name;
        }
    }

    fn receipt(&self, session: &str) -> Json<Value> {
        Json(
            json!({"ok":true,"path":self.path,"name":self.filename,"size":self.size_bytes,
            "session":session,"upload":self}),
        )
    }

    fn open(&self, db: &Connection, root: &Path) -> Result<Option<Opened>, ApiError> {
        match locate(root, &self.session, &self.stored_name) {
            Ok(opened) if opened.path.to_string_lossy() == self.path => Ok(Some(opened)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                db.execute("DELETE FROM uploads WHERE id=?", [&self.id])
                    .map_err(disk)?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}

struct Registration<'a> {
    session: &'a str,
    stored: &'a str,
    declared: &'a str,
    source: &'a str,
    key: Option<&'a str>,
    hash: &'a str,
}

fn register(
    app: &App,
    db: &Connection,
    opened: &Opened,
    reg: Registration<'_>,
) -> Result<(), ApiError> {
    let meta = opened.file.metadata().map_err(disk)?;
    let created = meta
        .modified()
        .map_err(disk)?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let clean = filename(reg.stored).ok_or_else(missing)?;
    let mime = mime(clean, reg.declared);
    let agent = current_name(app, reg.session).unwrap_or_else(|| reg.session.to_owned());
    db.execute("INSERT INTO uploads(id,session,agent_name,filename,stored_name,path,mime_type,kind,size_bytes,sha256,source,idempotency_key,created_at)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(path) DO UPDATE SET
            idempotency_key=excluded.idempotency_key
            WHERE uploads.idempotency_key IS NULL AND excluded.idempotency_key IS NOT NULL",
        params![format!("upl-{}",ids::hex(12)),reg.session,agent,clean,reg.stored,opened.path.to_string_lossy(),
        mime,kind(&mime),meta.len(),reg.hash,reg.source,reg.key,created]).map_err(disk)?;
    Ok(())
}

fn existing(
    db: &Connection,
    app: &App,
    root: &Path,
    info: &Upload,
) -> Result<Option<Json<Value>>, ApiError> {
    let Some(key) = &info.idempotency_key else {
        return Ok(None);
    };
    let found = db
        .query_row(
            "SELECT * FROM uploads WHERE session=? AND idempotency_key=?",
            params![media::upload_directory(&info.session), key],
            row,
        )
        .optional()
        .map_err(disk)?;
    if let Some(mut record) = found
        && record.open(db, root)?.is_some()
    {
        record.refresh(app);
        return Ok(Some(record.receipt(&info.session)));
    }
    Ok(None)
}

pub(super) fn replay(
    app: &App,
    root: &Path,
    info: &Upload,
) -> Result<Option<Json<Value>>, ApiError> {
    if info.idempotency_key.is_none() {
        return Ok(None);
    }
    existing(&database(root)?, app, root, info)
}

pub(super) fn publish(
    app: &App,
    root: &Path,
    info: &Upload,
    staged: &Path,
    size: u64,
    hash: &str,
) -> Result<Json<Value>, ApiError> {
    let session = media::upload_directory(&info.session);
    let dir = upload_directory(root, &root.join(&session))?;
    // The directory lock covers the key recheck and atomic publication across
    // Host processes. Staging, transfer and chunk verification happen outside it.
    let lock = open(&dir, true).map_err(disk)?;
    lock.lock().map_err(disk)?;
    let db = database(root)?;
    if let Some(receipt) = existing(&db, app, root, info)? {
        return Ok(receipt);
    }
    let path = kept(root, info, staged, size, hash, |path| {
        original::is_original(&db, path)
    })?;
    let stored = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(missing)?;
    let opened = locate(root, &session, stored).map_err(disk)?;
    register(
        app,
        &db,
        &opened,
        Registration {
            session: &session,
            stored,
            declared: &info.content_type,
            source: info.source.as_deref().unwrap_or("chat"),
            key: info.idempotency_key.as_deref(),
            hash,
        },
    )?;
    let mut record = db
        .query_row(
            "SELECT * FROM uploads WHERE path=?",
            [path.to_string_lossy()],
            row,
        )
        .map_err(disk)?;
    record.refresh(app);
    Ok(record.receipt(&info.session))
}

// Index metadata once on first browse. Only the background pass reads large
// legacy files. An interrupted pass resumes from the empty hashes next boot.
fn reconcile(app: &App, root: &Path, db: &Connection) -> Result<(), ApiError> {
    let uploads = match open(root, true) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(disk(e)),
    };
    for entry in fs::read_dir(crate::files::fd_path(&uploads))
        .map_err(disk)?
        .flatten()
    {
        let Some(session) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_upload_session(&session).is_err()
            || media::upload_directory(&session) != session
        {
            continue;
        }
        let Ok(dir) = open(&entry.path(), true) else {
            continue;
        };
        dir.lock().map_err(disk)?;
        let tx = db.unchecked_transaction().map_err(disk)?;
        for item in fs::read_dir(crate::files::fd_path(&dir))
            .map_err(disk)?
            .flatten()
        {
            let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if filename(&name).is_none() || name.ends_with(".tmp") {
                continue;
            }
            let Ok(opened) = locate(root, &session, &name) else {
                continue;
            };
            register(
                app,
                &tx,
                &opened,
                Registration {
                    session: &session,
                    stored: &name,
                    declared: "",
                    source: "legacy",
                    key: None,
                    hash: "",
                },
            )?;
        }
        tx.commit().map_err(disk)?;
    }
    Ok(())
}

fn fill_hashes(root: &Path) -> Result<(), ApiError> {
    let db = database(root)?;
    let mut stmt = db
        .prepare("SELECT * FROM uploads WHERE sha256=''")
        .map_err(disk)?;
    let pending = stmt
        .query_map([], row)
        .map_err(disk)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(disk)?;
    for record in pending {
        if let Some(opened) = record.open(&db, root)?
            && let Ok((size, hash)) = uploads::digest_file(opened.file)
            && size == record.size_bytes
        {
            db.execute(
                "UPDATE uploads SET sha256=? WHERE id=? AND sha256=''",
                params![hash, record.id],
            )
            .map_err(disk)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Filters {
    session: Option<String>,
    kind: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Serialize)]
struct Summary {
    session: String,
    agent_name: String,
    count: u64,
    total_bytes: u64,
}

pub(super) async fn list(
    State(app): State<App>,
    access: Access,
    Extension(scanned): Extension<Arc<Mutex<bool>>>,
    Query(filters): Query<Filters>,
) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || browse(app, access, scanned, filters))
        .await
        .map_err(disk)?
}

fn browse(
    app: App,
    access: Access,
    scanned: Arc<Mutex<bool>>,
    filters: Filters,
) -> Result<Json<Value>, ApiError> {
    let root = app.config.data_dir.join("uploads");
    let db = database(&root)?;
    {
        let mut done = scanned.lock().map_err(disk)?;
        if !*done {
            reconcile(&app, &root, &db)?;
            *done = true;
            let base = root.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = fill_hashes(&base) {
                    eprintln!("upload hash backfill failed: {}", e.status());
                }
            });
        }
    }
    let mut stmt = db
        .prepare(
            "SELECT * FROM uploads
          WHERE (?1 IS NULL OR session=?1) AND (?2 IS NULL OR session=?2)
            AND (?3 IS NULL OR kind=?3) ORDER BY created_at DESC,id",
        )
        .map_err(disk)?;
    let rows = stmt
        .query_map(params![access.0, filters.session, filters.kind], row)
        .map_err(disk)?;
    let q = filters.q.unwrap_or_default().to_lowercase();
    let mut uploads = Vec::new();
    let mut sessions = BTreeMap::new();
    let mut total = 0usize;
    let mut total_bytes = 0u64;
    for found in rows {
        let mut item = found.map_err(disk)?;
        access.check(&item.session)?;
        item.refresh(&app);
        if !q.is_empty()
            && ![
                &item.filename,
                &item.session,
                &item.agent_name,
                &item.mime_type,
            ]
            .iter()
            .any(|s| s.to_lowercase().contains(&q))
        {
            continue;
        }
        if item.open(&db, &root)?.is_none() {
            continue;
        }
        let summary = sessions
            .entry(item.session.clone())
            .or_insert_with(|| Summary {
                session: item.session.clone(),
                agent_name: item.agent_name.clone(),
                count: 0,
                total_bytes: 0,
            });
        summary.count += 1;
        summary.total_bytes += item.size_bytes;
        total_bytes += item.size_bytes;
        if total >= filters.offset.unwrap_or(0)
            && uploads.len() < filters.limit.unwrap_or(100).min(500)
        {
            uploads.push(item);
        }
        total += 1;
    }
    Ok(Json(
        json!({"uploads":uploads,"total":total,"total_bytes":total_bytes,"sessions":sessions.into_values().collect::<Vec<_>>()}),
    ))
}

fn find(
    app: &App,
    access: &Access,
    id: &str,
    remove: bool,
) -> Result<(UploadRecord, Opened), ApiError> {
    let root = app.config.data_dir.join("uploads");
    let db = database(&root)?;
    let mut record = db
        .query_row("SELECT * FROM uploads WHERE id=?", [id], row)
        .optional()
        .map_err(disk)?
        .ok_or_else(missing)?;
    access.check(&record.session)?;
    let mut opened = record.open(&db, &root)?.ok_or_else(missing)?;
    record.refresh(app);
    if remove {
        let lock = opened.directory;
        lock.lock().map_err(disk)?;
        // An original may have taken the file's place while this waited for the lock.
        opened = record.open(&db, &root)?.ok_or_else(missing)?;
        let path = beneath(&opened.directory, &record.stored_name);
        let current = path.symlink_metadata().map_err(|_| missing())?;
        let original = opened.file.metadata().map_err(disk)?;
        if current.dev() != original.dev() || current.ino() != original.ino() {
            return Err(missing());
        }
        fs::remove_file(path).map_err(disk)?;
        db.execute("DELETE FROM uploads WHERE id=?", [id])
            .map_err(disk)?;
        record.size_bytes = original.len();
    }
    Ok((record, opened))
}

pub(super) async fn get_record(
    State(app): State<App>,
    access: Access,
    Param(id): Param<String>,
) -> Result<Json<UploadRecord>, ApiError> {
    tokio::task::spawn_blocking(move || find(&app, &access, &id, false).map(|(r, _)| Json(r)))
        .await
        .map_err(disk)?
}

pub(super) async fn delete(
    State(app): State<App>,
    access: Access,
    Param(id): Param<String>,
) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let (record, _) = find(&app, &access, &id, true)?;
        Ok(Json(
            json!({"ok":true,"id":id,"freed_bytes":record.size_bytes}),
        ))
    })
    .await
    .map_err(disk)?
}

pub(super) async fn content(
    State(app): State<App>,
    access: Access,
    Param(id): Param<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    tokio::task::spawn_blocking(move || {
        let (record, opened) = find(&app, &access, &id, false)?;
        stream::serve(
            opened.file,
            &record.filename,
            &record.mime_type,
            Some(&id),
            headers,
        )
    })
    .await
    .map_err(disk)?
}

pub(super) async fn by_name(
    State(app): State<App>,
    access: Access,
    Param((session, name)): Param<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    access.check(&session)?;
    tokio::task::spawn_blocking(move || {
        let root = app.config.data_dir.join("uploads");
        let opened = locate(&root, &session, &name).map_err(|_| missing())?;
        let record = database(&root)?
            .query_row(
                "SELECT * FROM uploads WHERE session=? AND stored_name=?",
                params![session, name],
                row,
            )
            .optional()
            .map_err(disk)?;
        if record.is_none() && name.ends_with(".tmp") {
            return Err(missing());
        }
        let clean = filename(&name).ok_or_else(missing)?;
        let mime = record
            .as_ref()
            .map_or_else(|| mime(clean, ""), |r| r.mime_type.clone());
        stream::serve(
            opened.file,
            clean,
            &mime,
            record.as_ref().map(|r| r.id.as_str()),
            headers,
        )
    })
    .await
    .map_err(disk)?
}
