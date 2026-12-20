//! A single connection serializes publication, edits and worker state changes.
//! No network, audio copying or speech processing happens under the lock.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::{fs, sync::Mutex};

#[derive(Default)]
pub(super) struct Library {
    db: Mutex<Option<Connection>>,
    pub wake: Notify,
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
            *guard = Some(open(&app)?);
        }
        op(&app, guard.as_ref().ok_or_else(missing)?)
    })
    .await
    .map_err(disk)?
}

fn open(app: &App) -> Answer<Connection> {
    let db = Connection::open(app.config.data_dir.join("recordings.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS recordings(
            id TEXT PRIMARY KEY, upload_id TEXT UNIQUE, client_id TEXT UNIQUE,
            full_bearer INTEGER NOT NULL, recorded INTEGER NOT NULL, body TEXT NOT NULL,
            searchable TEXT NOT NULL, tags TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS newest ON recordings(recorded DESC);
         CREATE INDEX IF NOT EXISTS jobs ON recordings(json_extract(body,'$.transcript_status'));
         CREATE TABLE IF NOT EXISTS unlink_audio(path TEXT PRIMARY KEY);",
    )?;
    // A crash between the durable delete and unlink must not strand private audio.
    let mut stmt = db.prepare("SELECT path FROM unlink_audio")?;
    let paths = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for path in paths {
        if let Err(e) = unlink(&db, &path) {
            eprintln!("clarp-host: recording cleanup: {}", e.1);
        }
    }
    Ok(db)
}

fn unlink(db: &Connection, path: &str) -> Answer<()> {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(disk(e));
    }
    db.execute("DELETE FROM unlink_audio WHERE path=?", [path])?;
    Ok(())
}

fn event(app: &App, r: &Recording, kind: &str) {
    let event = json!({
        "type":kind, "id":r.id, "recording_id":r.id,
        "transcript_status":r.transcript_status, "updated_at_ms":r.updated_at_ms
    });
    app.hub.publish(event, app.clock.now_ms());
    if r.transcript_status == "pending"
        && let Some(library) = app.features.service::<Library>()
    {
        library.wake.notify_one();
    }
}

fn index(r: &Recording) -> (String, String) {
    let tags: Vec<_> = r.tags.iter().map(|t| t.to_lowercase()).collect();
    let words = [
        &r.title,
        &r.notes,
        &r.filename,
        &r.original_filename,
        &r.transcript_text,
    ]
    .map(|s| s.to_lowercase());
    (
        format!("{}\n{}", words.join("\n"), tags.join("\n")),
        json!(tags).to_string(),
    )
}
fn decode(s: String) -> Answer<Recording> {
    serde_json::from_str(&s).map_err(disk)
}
pub(super) fn find(db: &Connection, id: &str) -> Answer<Recording> {
    let body = db
        .query_row("SELECT body FROM recordings WHERE id=?", [id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or_else(missing)?;
    decode(body)
}
pub(super) async fn one(app: &App, id: String) -> Answer<Recording> {
    access(app, move |_, db| find(db, &id)).await
}

pub(super) fn existing(
    db: &Connection,
    upload: &Option<String>,
    client: &Option<String>,
) -> Answer<Option<Recording>> {
    db.query_row(
        "SELECT body FROM recordings WHERE upload_id=? OR client_id=?",
        params![upload, client],
        |row| row.get(0),
    )
    .optional()?
    .map(decode)
    .transpose()
}
pub(super) async fn publish(
    app: &App,
    r: Recording,
    tmp: audio::Stage,
    upload: Option<String>,
    client: Option<String>,
    full: bool,
) -> Answer<(StatusCode, Json<Recording>)> {
    access(app, move |app, db| {
        // Two concurrent requests can both pass the check before streaming.
        if let Some(old) = existing(db, &upload, &client)? {
            return Ok((StatusCode::OK, Json(old)));
        }
        let (words, tags) = index(&r);
        let body = serde_json::to_string(&r).map_err(disk)?;
        let path = r.file_path.to_str().ok_or_else(||bad("invalid audio path"))?;
        // Before the rename, record how to undo it if the process stops before commit.
        db.execute("INSERT INTO unlink_audio VALUES (?)", [path])?;
        fs::rename(&tmp.0, &r.file_path).map_err(disk)?;
        let commit = || -> Answer<()> {
            fs::File::open(r.file_path.parent().ok_or_else(missing)?)
                .and_then(|dir|dir.sync_all()).map_err(disk)?;
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO recordings(id,upload_id,client_id,recorded,body,searchable,tags,full_bearer)
                 VALUES(?,?,?,?,?,?,?,?)",
                params![r.id,upload,client,r.recorded_at_ms,body,words,tags,full],
            )?;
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
    }).await
}

pub(super) async fn list(app: &App, filter: Filter) -> Answer<Page> {
    access(app, move |_, db| {
        let q = filter.q.unwrap_or_default().to_lowercase();
        let tag = filter.tag.unwrap_or_default().to_lowercase();
        let clause = " FROM recordings WHERE instr(searchable,?1)>0
            AND (?2='' OR EXISTS(SELECT 1 FROM json_each(tags) WHERE value=?2))";
        let total = db.query_row(
            &format!("SELECT count(*){clause}"),
            params![q, tag],
            |row| row.get(0),
        )?;
        let mut stmt = db.prepare(&format!(
            "SELECT body{clause} ORDER BY recorded DESC,rowid DESC LIMIT ?3 OFFSET ?4"
        ))?;
        let values = params![
            q,
            tag,
            filter.limit.unwrap_or(50),
            filter.offset.unwrap_or_default()
        ];
        let recordings = stmt
            .query_map(values, |row| row.get(0))?
            .map(|body| decode(body?))
            .collect::<Answer<_>>()?;
        Ok(Page { recordings, total })
    })
    .await
}

pub(super) fn save(app: &App, db: &Connection, r: &mut Recording, kind: &str) -> Answer<()> {
    r.updated_at_ms = app.clock.now_ms();
    let (words, tags) = index(r);
    db.execute(
        "UPDATE recordings SET body=?, searchable=?,tags=? WHERE id=?",
        params![serde_json::to_string(r).map_err(disk)?, words, tags, r.id],
    )?;
    event(app, r, kind);
    Ok(())
}
pub(super) async fn edit(app: &App, id: String, edit: Edit) -> Answer<Recording> {
    access(app, move |app, db| {
        let mut r = find(db, &id)?;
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
        save(app, db, &mut r, "recording.updated")?;
        Ok(r)
    })
    .await
}
pub(super) async fn enqueue(app: &App, id: String, full: bool) -> Answer<Recording> {
    access(app, move |app, db| {
        let mut r = find(db, &id)?;
        if !matches!(r.transcript_status.as_str(), "pending" | "running") {
            db.execute(
                "UPDATE recordings SET full_bearer=? WHERE id=?",
                params![full, id],
            )?;
            r.transcript_status = "pending".into();
            r.transcript_error.clear();
            save(app, db, &mut r, "recording.updated")?;
        }
        Ok(r)
    })
    .await
}
pub(super) async fn remove(app: &App, id: String) -> Answer<Value> {
    access(app, move |app, db| {
        let r = find(db, &id)?;
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM recordings WHERE id=?", [&id])?;
        let path = r
            .file_path
            .to_str()
            .ok_or_else(|| bad("invalid audio path"))?;
        tx.execute("INSERT INTO unlink_audio VALUES (?)", [path])?;
        tx.commit()?;
        event(app, &r, "recording.deleted");
        unlink(db, path)?;
        Ok(json!({"ok":true,"id":id}))
    })
    .await
}
