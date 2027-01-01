//! A single connection serializes publication, edits and deletion.
//! No audio copying happens under the lock.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::{fs, sync::Mutex};

pub(super) struct Library {
    db: Mutex<Option<Connection>>,
    // Deletion and the final admission of a handoff share one ordering.
    pub(super) delivery: tokio::sync::Mutex<()>,
    pub(super) review: tokio::sync::Notify,
    pub(super) decisions: tokio::sync::Notify,
    pub(super) speech: tokio::sync::Notify,
    pub(super) turns: live_agent::turns::Turns,
}

impl Library {
    pub(super) fn new(dir: &std::path::Path) -> Self {
        // Recover interrupted file operations at startup even if nobody opens the library.
        let db = dir
            .join("recordings.sqlite")
            .exists()
            .then(|| open(dir))
            .and_then(|result| {
                result
                    .map_err(|e| eprintln!("clarp-host: opening recordings: {}", e.message()))
                    .ok()
            });
        Self {
            db: Mutex::new(db),
            delivery: Default::default(),
            review: Default::default(),
            decisions: Default::default(),
            speech: Default::default(),
            turns: live_agent::turns::Turns::default(),
        }
    }
}

pub(super) async fn access<T: Send + 'static>(
    app: &App,
    op: impl FnOnce(&App, &Connection) -> Answer<T> + Send + 'static,
) -> Answer<T> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let library = app.features.service::<Library>().ok_or_else(missing)?;
        let mut guard = library.db.lock().map_err(disk)?;
        if guard.is_none() {
            *guard = Some(open(&app.config.data_dir)?);
        }
        op(&app, guard.as_ref().ok_or_else(missing)?)
    })
    .await
    .map_err(disk)?
}

/// The words a model read last go with the recording.
pub(super) fn forget_turn(app: &App, id: &str) -> Answer<()> {
    let library = app.features.service::<Library>().ok_or_else(missing)?;
    library.turns.forget(id)
}

fn open(dir: &std::path::Path) -> Answer<Connection> {
    let mut db = Connection::open(dir.join("recordings.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS recordings(
            id TEXT PRIMARY KEY, upload_id TEXT UNIQUE, client_id TEXT UNIQUE,
            recorded INTEGER NOT NULL, body TEXT NOT NULL,
            searchable TEXT NOT NULL, tags TEXT NOT NULL,
            kind TEXT NOT NULL DEFAULT 'recording', context_json TEXT);
         CREATE INDEX IF NOT EXISTS newest ON recordings(recorded DESC);
         CREATE TABLE IF NOT EXISTS unlink_audio(path TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS recording_sessions(
            id TEXT PRIMARY KEY,
            client_id TEXT UNIQUE NOT NULL,
            title TEXT NOT NULL,
            mime TEXT NOT NULL,
            status TEXT NOT NULL,
            recording_id TEXT,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            kind TEXT NOT NULL DEFAULT 'recording',
            context_json TEXT);
         CREATE INDEX IF NOT EXISTS recording_sessions_status
            ON recording_sessions(status, updated_at_ms DESC);
         CREATE TABLE IF NOT EXISTS recording_chunks(
            session_id TEXT NOT NULL,
            seq INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            bytes INTEGER NOT NULL,
            duration_ms INTEGER NOT NULL,
            filename TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            PRIMARY KEY (session_id, seq),
            FOREIGN KEY (session_id) REFERENCES recording_sessions(id) ON DELETE CASCADE);",
    )?;
    calls::add_columns(&mut db)?;
    db.execute_batch(live_agent::book::TABLES)?;
    live_agent::book::after_a_stop(&db)?;
    review::install(&db)?;
    // Contract 277 cached extra words in searchable. Decode through Recording to
    // discard obsolete keys and rebuild the index without changing edit times.
    let legacy: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('recordings') WHERE name='full_bearer')",
        [],
        |row| row.get(0),
    )?;
    if legacy {
        let tx = db.transaction()?;
        tx.execute_batch(
            "DROP INDEX IF EXISTS jobs; ALTER TABLE recordings DROP COLUMN full_bearer;",
        )?;
        let ids = tx
            .prepare("SELECT id FROM recordings")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            save(&tx, &find(&tx, &id)?)?;
        }
        tx.commit()?;
    }
    // A crash between the durable delete and unlink must not strand private audio.
    let mut stmt = db.prepare("SELECT path FROM unlink_audio")?;
    let paths = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for path in paths {
        if let Err(e) = unlink(&db, &path) {
            eprintln!("clarp-host: recording cleanup: {}", e.message());
        }
    }
    discard::sweep(&db, dir)?;
    // Clean up any chunk staging directories left behind by a crash after finalize commit.
    let mut finalized_stmt =
        db.prepare("SELECT id FROM recording_sessions WHERE status='finalized'")?;
    let finalized_ids = finalized_stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(finalized_stmt);
    let chunks_root = dir.join("recordings").join("chunks");
    for id in finalized_ids {
        let staging = chunks_root.join(&id);
        if staging.exists()
            && let Err(e) = fs::remove_dir_all(&staging)
        {
            eprintln!("clarp-host: chunk staging cleanup ({id}): {e}");
        }
    }
    Ok(db)
}

/// Chunks of a finalized session that are not in its recording.
pub(super) fn leftover_dir(recordings: &std::path::Path, id: &str) -> PathBuf {
    recordings.join("leftover").join(id)
}

pub(super) fn unlink(db: &Connection, path: &str) -> Answer<()> {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(disk(e));
    }
    db.execute("DELETE FROM unlink_audio WHERE path=?", [path])?;
    Ok(())
}

pub(super) fn event(app: &App, r: &Recording, kind: &str) {
    let event = json!({
        "type":kind, "id":r.id, "recording_id":r.id,
        "kind":r.kind, "updated_at_ms":r.updated_at_ms
    });
    app.hub.publish(event, app.clock.now_ms());
}

pub(super) fn index(r: &Recording) -> (String, String) {
    let tags: Vec<_> = r.tags.iter().map(|t| t.to_lowercase()).collect();
    let words = [&r.title, &r.notes, &r.filename, &r.original_filename].map(|s| s.to_lowercase());
    (
        format!("{}\n{}", words.join("\n"), tags.join("\n")),
        json!(tags).to_string(),
    )
}
/// What [`decode`] reads.
const COLUMNS: &str = "body, kind, context_json";
fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Recording> {
    let body: String = row.get(0)?;
    let mut r: Recording = serde_json::from_str(&body).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    r.kind = row.get(1)?;
    r.call = calls::context(row, 2)?;
    Ok(r)
}
pub(super) fn find(db: &Connection, id: &str) -> Answer<Recording> {
    let sql = format!("SELECT {COLUMNS} FROM recordings WHERE id=?");
    db.query_row(&sql, [id], decode)
        .optional()?
        .ok_or_else(missing)
}
/// As [`find`], refused where this reader may not have it.
pub(super) fn readable(db: &Connection, id: &str, out: &LeftOut) -> Answer<Recording> {
    let r = find(db, id)?;
    calls::allow(out, r.kind, r.call.as_ref())?;
    Ok(r)
}
pub(super) async fn one(app: &App, id: String, out: LeftOut) -> Answer<Recording> {
    access(app, move |_, db| readable(db, &id, &out)).await
}

pub(super) fn existing(
    db: &Connection,
    upload: &Option<String>,
    client: &Option<String>,
    out: &LeftOut,
) -> Answer<Option<Recording>> {
    let sql = format!("SELECT {COLUMNS} FROM recordings WHERE upload_id=? OR client_id=?");
    let old = db
        .query_row(&sql, params![upload, client], decode)
        .optional()?;
    if let Some(old) = &old {
        calls::allow(out, old.kind, old.call.as_ref())?;
    }
    Ok(old)
}
pub(super) async fn publish(
    app: &App,
    r: Recording,
    tmp: audio::Stage,
    review_allowed: bool,
    upload: Option<String>,
    client: Option<String>,
    out: LeftOut,
) -> Answer<(StatusCode, Json<Recording>)> {
    let saved = access(app, move |app, db| {
        // Two concurrent requests can both pass the check before streaming.
        if let Some(old) = existing(db, &upload, &client, &out)? {
            return Ok((StatusCode::OK, Json(old)));
        }
        let (words, tags) = index(&r);
        let body = serde_json::to_string(&r).map_err(disk)?;
        let path = r
            .file_path
            .to_str()
            .ok_or_else(|| bad("invalid audio path"))?;
        // Before the rename, record how to undo it if the process stops before commit.
        db.execute("INSERT INTO unlink_audio VALUES (?)", [path])?;
        fs::rename(&tmp.0, &r.file_path).map_err(disk)?;
        let commit = || -> Answer<()> {
            fs::File::open(r.file_path.parent().ok_or_else(missing)?)
                .and_then(|dir| dir.sync_all())
                .map_err(disk)?;
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO recordings(id,upload_id,client_id,recorded,body,searchable,tags)
                 VALUES(?,?,?,?,?,?,?)",
                params![r.id, upload, client, r.recorded_at_ms, body, words, tags],
            )?;
            review::enqueue(app, &tx, &r, review_allowed)?;
            tx.execute("DELETE FROM unlink_audio WHERE path=?", [path])?;
            tx.commit()?;
            Ok(())
        };
        if let Err(e) = commit() {
            let _ = unlink(db, path);
            return Err(e);
        }
        event(app, &r, "recording.created");
        Ok((StatusCode::CREATED, Json(r)))
    })
    .await?;
    if saved.0 == StatusCode::CREATED {
        review::wake(app);
        crate::janitors::capture_ready(app).await;
    }
    Ok(saved)
}

pub(super) async fn list(app: &App, filter: Filter, out: LeftOut) -> Answer<Page> {
    access(app, move |_, db| {
        let q = filter.q.unwrap_or_default().to_lowercase();
        let tag = filter.tag.unwrap_or_default().to_lowercase();
        let kind = filter.kind.only();
        let hidden = calls::hidden(db, &out)?;
        let clause = " FROM recordings WHERE instr(searchable,?1)>0
            AND (?2='' OR EXISTS(SELECT 1 FROM json_each(tags) WHERE value=?2))
            AND (?3 IS NULL OR kind=?3)
            AND id NOT IN (SELECT value FROM json_each(?4))";
        let total = db.query_row(
            &format!("SELECT count(*){clause}"),
            params![q, tag, kind, hidden],
            |row| row.get(0),
        )?;
        let mut stmt = db.prepare(&format!(
            "SELECT {COLUMNS}{clause} ORDER BY recorded DESC,rowid DESC LIMIT ?5 OFFSET ?6"
        ))?;
        let values = params![
            q,
            tag,
            kind,
            hidden,
            filter.limit.unwrap_or(50),
            filter.offset.unwrap_or_default()
        ];
        let recordings = stmt
            .query_map(values, decode)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Page { recordings, total })
    })
    .await
}

pub(super) fn save(db: &Connection, r: &Recording) -> Answer<()> {
    let (words, tags) = index(r);
    db.execute(
        "UPDATE recordings SET body=?, searchable=?, tags=?, kind=?, context_json=? WHERE id=?",
        params![
            serde_json::to_string(r).map_err(disk)?,
            words,
            tags,
            r.kind,
            calls::context_json(r.call.as_ref())?,
            r.id
        ],
    )?;
    Ok(())
}
pub(super) async fn edit(app: &App, id: String, edit: Edit, out: LeftOut) -> Answer<Recording> {
    access(app, move |app, db| {
        let mut r = readable(db, &id, &out)?;
        if let Some(title) = edit.title {
            if title.trim().is_empty() {
                return Err(bad("empty title"));
            }
            r.title = title;
        }
        if let Some(notes) = edit.notes {
            r.notes = notes;
        }
        if let Some(tags) = edit.tags {
            r.tags = tags;
        }
        if let Some(settled) = edit.turns_settled {
            calls::settle(&mut r, settled)?;
        }
        r.updated_at_ms = app.clock.now_ms();
        save(db, &r)?;
        event(app, &r, "recording.updated");
        Ok(r)
    })
    .await
}
pub(super) async fn remove(app: &App, id: String, out: LeftOut) -> Answer<Value> {
    let library = app.features.service::<Library>().ok_or_else(missing)?;
    let delivery = library.delivery.lock().await;
    let removed = access(app, move |app, db| {
        let r = readable(db, &id, &out)?;
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM recordings WHERE id=?", [&id])?;
        review::erase(&tx, &id)?;
        live_agent::book::forget(&tx, &id)?;
        let path = r
            .file_path
            .to_str()
            .ok_or_else(|| bad("invalid audio path"))?;
        tx.execute("INSERT INTO unlink_audio VALUES (?)", [path])?;
        tx.commit()?;
        forget_turn(app, &id)?;
        event(app, &r, "recording.deleted");
        unlink(db, path)?;
        if let Some(recordings) = r.file_path.parent()
            && let Err(e) = fs::remove_dir_all(leftover_dir(recordings, &id))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(disk(e));
        }
        Ok(json!({"ok":true,"id":id}))
    })
    .await?;
    drop(delivery);
    review::cards::withdraw_orphans(app).await;
    Ok(removed)
}
