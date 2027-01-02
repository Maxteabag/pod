//! Chunked, resumable recording sessions for multi-hour crash-proof capture.
//!
//! Clients create a session idempotently on `client_id`, stream individual segments
//! with optional SHA-256 verification, and finalize once all chunks arrive (or
//! recover all uploaded chunks if the recording device was lost).
use super::*;
use axum::body::Body;
use clarp_kernel::media;
use futures_util::StreamExt;
use http::HeaderMap;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::{Path as FsPath, PathBuf};
use tokio::fs;
use tokio::io::AsyncWriteExt;

const DEFAULT_MIME: &str = "audio/mp4";

#[derive(Deserialize)]
pub(super) struct CreateSessionRequest {
    client_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    mime: Option<String>,
    #[serde(default)]
    kind: calls::Kind,
    #[serde(default)]
    call: Option<calls::Context>,
}

#[derive(Default, Deserialize)]
pub(super) struct SessionFilter {
    #[serde(default)]
    kind: calls::Which,
}

#[derive(Serialize)]
pub(super) struct SessionView {
    id: String,
    client_id: String,
    title: String,
    status: String,
    received_seqs: Vec<u32>,
    total_duration_ms: u64,
    total_bytes: u64,
    created_at: i64,
    updated_at: i64,
    kind: calls::Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    call: Option<calls::Context>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recording: Option<Recording>,
}

#[derive(Serialize)]
pub(super) struct SessionList {
    sessions: Vec<SessionView>,
    total: u64,
}

#[derive(Serialize)]
pub(super) struct ChunkReceipt {
    id: String,
    seq: u32,
    sha256: String,
    bytes: u64,
    received_seqs: Vec<u32>,
    total_duration_ms: u64,
    total_bytes: u64,
}

pub(super) struct SessionRow {
    pub(super) id: String,
    pub(super) client_id: String,
    pub(super) title: String,
    pub(super) mime: String,
    pub(super) status: String,
    pub(super) recording_id: Option<String>,
    pub(super) created_at_ms: i64,
    pub(super) updated_at_ms: i64,
    pub(super) kind: calls::Kind,
    pub(super) call: Option<calls::Context>,
}

impl SessionRow {
    /// Refuses a session that takes no more audio.
    pub(super) fn open(self) -> Answer<Self> {
        match self.status.as_str() {
            "recording" => Ok(self),
            discard::STATUS => Err(discarded()),
            _ => Err(conflict(json!({"error": "session already finalized"}))),
        }
    }
}

pub(super) struct ChunkRow {
    pub(super) seq: u32,
    pub(super) sha256: String,
    bytes: u64,
    pub(super) duration_ms: u64,
    pub(super) filename: String,
}

struct ChunkSummary {
    received_seqs: Vec<u32>,
    total_duration_ms: u64,
    total_bytes: u64,
}

pub(super) fn chunks_dir(data_dir: &FsPath, id: &str) -> PathBuf {
    data_dir.join("recordings").join("chunks").join(id)
}

fn chunk_filename(seq: u32, ext: &str) -> String {
    format!("seg_{seq:05}.{ext}")
}

const SESSION_COLUMNS: &str = "id, client_id, title, mime, status, recording_id, created_at_ms,
    updated_at_ms, kind, context_json";
fn session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: row.get(0)?,
        client_id: row.get(1)?,
        title: row.get(2)?,
        mime: row.get(3)?,
        status: row.get(4)?,
        recording_id: row.get(5)?,
        created_at_ms: row.get(6)?,
        updated_at_ms: row.get(7)?,
        kind: row.get(8)?,
        call: calls::context(row, 9)?,
    })
}

pub(super) fn load_session(db: &Connection, id: &str) -> Answer<Option<SessionRow>> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM recording_sessions WHERE id=?");
    Ok(db.query_row(&sql, [id], session_row).optional()?)
}

fn load_session_by_client(db: &Connection, client_id: &str) -> Answer<Option<SessionRow>> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM recording_sessions WHERE client_id=?");
    Ok(db.query_row(&sql, [client_id], session_row).optional()?)
}

pub(super) fn load_chunks(db: &Connection, session_id: &str) -> Answer<Vec<ChunkRow>> {
    let mut stmt = db.prepare(
        "SELECT seq, bytes, duration_ms, filename, sha256
         FROM recording_chunks
         WHERE session_id=?
         ORDER BY seq ASC",
    )?;
    let rows = stmt
        .query_map([session_id], |row| {
            Ok(ChunkRow {
                seq: row.get::<_, u32>(0)?,
                bytes: row.get::<_, i64>(1)?.max(0) as u64,
                duration_ms: row.get::<_, i64>(2)?.max(0) as u64,
                filename: row.get(3)?,
                sha256: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn summarize_chunks(chunks: &[ChunkRow]) -> ChunkSummary {
    let mut received_seqs = Vec::with_capacity(chunks.len());
    let mut total_duration_ms = 0u64;
    let mut total_bytes = 0u64;
    for c in chunks {
        received_seqs.push(c.seq);
        total_duration_ms = total_duration_ms.saturating_add(c.duration_ms);
        total_bytes = total_bytes.saturating_add(c.bytes);
    }
    ChunkSummary {
        received_seqs,
        total_duration_ms,
        total_bytes,
    }
}

fn build_view(db: &Connection, s: SessionRow) -> Answer<SessionView> {
    let chunks = load_chunks(db, &s.id)?;
    let summary = summarize_chunks(&chunks);
    let recording = if s.status == "finalized" {
        let rec_id = s.recording_id.as_deref().unwrap_or(&s.id);
        store::find(db, rec_id).ok()
    } else {
        None
    };
    Ok(SessionView {
        id: s.id,
        client_id: s.client_id,
        title: s.title,
        status: s.status,
        received_seqs: summary.received_seqs,
        total_duration_ms: summary.total_duration_ms,
        total_bytes: summary.total_bytes,
        created_at: s.created_at_ms,
        updated_at: s.updated_at_ms,
        kind: s.kind,
        call: s.call,
        recording,
    })
}

pub(super) async fn create(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Json(req): Json<CreateSessionRequest>,
) -> Answer<(StatusCode, Json<SessionView>)> {
    calls::allow(&out, req.kind, req.call.as_ref())?;
    let client_id = media::upload_id(&req.client_id)
        .ok_or_else(|| bad("invalid client_id"))?
        .to_string();
    let raw_mime = req
        .mime
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_MIME);
    let (_, canonical_mime) = audio::format_for("", raw_mime)?;
    let title = req.title.unwrap_or_default().trim().to_string();
    // Saved as a recording, the call would show in the library and wake its janitors.
    if req.call.is_some() && req.kind != calls::Kind::Call {
        return Err(bad("call is for a session of kind call"));
    }
    let (kind, context) = (req.kind, calls::context_json(req.call.as_ref())?);
    let mime = canonical_mime.to_string();

    let (status, view) = store::access(&app, move |app, db| {
        if let Some(existing) = load_session_by_client(db, &client_id)? {
            calls::allow(&out, existing.kind, existing.call.as_ref())?;
            if existing.status == discard::STATUS {
                return Err(discarded());
            }
            return Ok((StatusCode::OK, build_view(db, existing)?));
        }
        if let Some(recording) = store::existing(db, &None, &Some(client_id.clone()), &out)? {
            let now = app.clock.now_ms();
            let view = SessionView {
                id: recording.id.clone(),
                client_id,
                title: recording.title.clone(),
                status: "finalized".into(),
                received_seqs: Vec::new(),
                total_duration_ms: recording.duration_ms,
                total_bytes: recording.size_bytes,
                created_at: recording.created_at_ms,
                updated_at: now.max(recording.updated_at_ms),
                kind: recording.kind,
                call: recording.call.clone(),
                recording: Some(recording),
            };
            return Ok((StatusCode::OK, view));
        }
        let id = format!("rec_{}", crate::ids::hex(16));
        let now = app.clock.now_ms();
        db.execute(
            "INSERT INTO recording_sessions(
                id, client_id, title, mime, status, recording_id, created_at_ms, updated_at_ms,
                kind, context_json)
             VALUES(?, ?, ?, ?, 'recording', NULL, ?, ?, ?, ?)",
            params![id, client_id, title, mime, now, now, kind, context],
        )?;
        let session = load_session(db, &id)?.ok_or_else(missing_session)?;
        Ok((StatusCode::CREATED, build_view(db, session)?))
    })
    .await?;

    if view.status == "recording" {
        fs::create_dir_all(chunks_dir(&app.config.data_dir, &view.id))
            .await
            .map_err(disk)?;
    }
    Ok((status, Json(view)))
}

pub(super) async fn list(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Query(filter): Query<SessionFilter>,
) -> Answer<Json<SessionList>> {
    let list = store::access(&app, move |_, db| {
        let mut stmt = db.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM recording_sessions
             WHERE status='recording' AND (?1 IS NULL OR kind=?1)
             ORDER BY updated_at_ms DESC, rowid DESC"
        ))?;
        let rows = stmt
            .query_map([filter.kind.only()], session_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            if calls::allow(&out, row.kind, row.call.as_ref()).is_ok() {
                sessions.push(build_view(db, row)?);
            }
        }
        let total = sessions.len() as u64;
        Ok(SessionList { sessions, total })
    })
    .await?;
    Ok(Json(list))
}

/// Refuses a reader who may not have the call this session is of.
pub(super) async fn allow(app: &App, id: &str, out: LeftOut) -> Answer<()> {
    let id = id.to_owned();
    store::access(app, move |_, db| match load_session(db, &id)? {
        Some(s) => calls::allow(&out, s.kind, s.call.as_ref()),
        None => Ok(()),
    })
    .await
}

pub(super) async fn get(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
) -> Answer<Json<SessionView>> {
    let view = store::access(&app, move |_, db| {
        let session = load_session(db, &id)?.ok_or_else(missing_session)?;
        calls::allow(&out, session.kind, session.call.as_ref())?;
        if session.status == discard::STATUS {
            return Err(discarded());
        }
        build_view(db, session)
    })
    .await?;
    Ok(Json(view))
}

pub(super) async fn upload_chunk(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path((id, seq)): Path<(String, u32)>,
    headers: HeaderMap,
    body: Body,
) -> Answer<Json<ChunkReceipt>> {
    allow(&app, &id, out).await?;
    let receipt = receive_chunk(&app, id.clone(), seq, headers, body).await;
    discard::settle(&app, id, receipt).await.map(Json)
}

async fn receive_chunk(
    app: &App,
    id: String,
    seq: u32,
    headers: HeaderMap,
    body: Body,
) -> Answer<ChunkReceipt> {
    let expected_sha256 = match headers.get("x-chunk-sha256") {
        Some(v) => {
            let s = v
                .to_str()
                .map_err(|_| bad("invalid X-Chunk-Sha256 header"))?
                .trim();
            if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err(bad("invalid X-Chunk-Sha256 header"));
            }
            Some(s.to_string())
        }
        None => None,
    };
    let duration_ms = match headers.get("x-chunk-duration-ms") {
        Some(v) => v
            .to_str()
            .map_err(|_| bad("invalid X-Chunk-Duration-Ms header"))?
            .trim()
            .parse::<u64>()
            .map_err(|_| bad("invalid X-Chunk-Duration-Ms header"))?,
        None => 0,
    };

    let session_id = id.clone();
    let ext = store::access(app, move |_, db| {
        let session = load_session(db, &session_id)?
            .ok_or_else(missing_session)?
            .open()?;
        let (ext, _) = audio::format_for("", &session.mime)?;
        Ok(ext)
    })
    .await?;

    let dir = chunks_dir(&app.config.data_dir, &id);
    fs::create_dir_all(&dir).await.map_err(disk)?;
    let filename = chunk_filename(seq, ext);
    let tmp_path = dir.join(format!(".{filename}.{}.tmp", crate::ids::hex(8)));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp_path)
        .await
        .map_err(disk)?;
    let tmp = audio::Stage(tmp_path);

    let mut hasher = Sha256::new();
    let mut bytes_written = 0u64;
    let mut stream = body.into_data_stream();
    while let Some(part) = stream.next().await {
        let data = part.map_err(|_| bad("incomplete chunk body"))?;
        hasher.update(&data);
        bytes_written = bytes_written.saturating_add(data.len() as u64);
        file.write_all(&data).await.map_err(disk)?;
    }
    if bytes_written == 0 {
        return Err(bad("empty chunk"));
    }
    let sha256 = format!("{:x}", hasher.finalize());
    if let Some(expected) = &expected_sha256
        && sha256 != *expected
    {
        return Err(bad("chunk sha256 mismatch"));
    }
    file.flush().await.map_err(disk)?;
    file.sync_all().await.map_err(disk)?;
    drop(file);

    let final_path = dir.join(&filename);
    store::access(app, move |app, db| {
        load_session(db, &id)?.ok_or_else(missing_session)?.open()?;
        let existing: Option<(String, i64)> = db
            .query_row(
                "SELECT sha256, bytes FROM recording_chunks WHERE session_id=? AND seq=?",
                params![id, seq],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((old_sha, old_bytes)) = existing
            && old_sha == sha256
            && final_path.is_file()
        {
            let chunks = load_chunks(db, &id)?;
            let summary = summarize_chunks(&chunks);
            return Ok(ChunkReceipt {
                id,
                seq,
                sha256,
                bytes: old_bytes.max(0) as u64,
                received_seqs: summary.received_seqs,
                total_duration_ms: summary.total_duration_ms,
                total_bytes: summary.total_bytes,
            });
        }

        std::fs::rename(&tmp.0, &final_path).map_err(disk)?;
        std::fs::File::open(&dir)
            .and_then(|d| d.sync_all())
            .map_err(disk)?;
        let now = app.clock.now_ms();
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO recording_chunks(
                session_id, seq, sha256, bytes, duration_ms, filename, created_at_ms)
             VALUES(?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(session_id, seq) DO UPDATE SET
                sha256=excluded.sha256,
                bytes=excluded.bytes,
                duration_ms=excluded.duration_ms,
                filename=excluded.filename,
                created_at_ms=excluded.created_at_ms",
            params![
                id,
                seq,
                sha256,
                bytes_written as i64,
                duration_ms as i64,
                filename,
                now
            ],
        )?;
        tx.execute(
            "UPDATE recording_sessions SET updated_at_ms=? WHERE id=?",
            params![now, id],
        )?;
        tx.commit()?;

        let chunks = load_chunks(db, &id)?;
        let summary = summarize_chunks(&chunks);
        Ok(ChunkReceipt {
            id,
            seq,
            sha256,
            bytes: bytes_written,
            received_seqs: summary.received_seqs,
            total_duration_ms: summary.total_duration_ms,
            total_bytes: summary.total_bytes,
        })
    })
    .await
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
