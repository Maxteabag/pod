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
use std::collections::BTreeMap;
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

#[derive(Default, Deserialize)]
pub(super) struct FinalizeRequest {
    total_chunks: Option<u32>,
    title: Option<String>,
    duration_ms: Option<u64>,
    #[serde(default)]
    recover: bool,
}

struct SessionRow {
    id: String,
    client_id: String,
    title: String,
    mime: String,
    status: String,
    recording_id: Option<String>,
    created_at_ms: i64,
    updated_at_ms: i64,
}

struct ChunkRow {
    seq: u32,
    bytes: u64,
    duration_ms: u64,
    filename: String,
}

struct ChunkSummary {
    received_seqs: Vec<u32>,
    total_duration_ms: u64,
    total_bytes: u64,
}

fn chunks_dir(data_dir: &FsPath, id: &str) -> PathBuf {
    data_dir.join("recordings").join("chunks").join(id)
}

fn chunk_filename(seq: u32, ext: &str) -> String {
    format!("seg_{seq:05}.{ext}")
}

fn load_session(db: &Connection, id: &str) -> Answer<Option<SessionRow>> {
    db.query_row(
        "SELECT id, client_id, title, mime, status, recording_id, created_at_ms, updated_at_ms
         FROM recording_sessions WHERE id=?",
        [id],
        |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                client_id: row.get(1)?,
                title: row.get(2)?,
                mime: row.get(3)?,
                status: row.get(4)?,
                recording_id: row.get(5)?,
                created_at_ms: row.get(6)?,
                updated_at_ms: row.get(7)?,
            })
        },
    )
    .optional()
    .map_err(Error::from)
}

fn load_session_by_client(db: &Connection, client_id: &str) -> Answer<Option<SessionRow>> {
    db.query_row(
        "SELECT id, client_id, title, mime, status, recording_id, created_at_ms, updated_at_ms
         FROM recording_sessions WHERE client_id=?",
        [client_id],
        |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                client_id: row.get(1)?,
                title: row.get(2)?,
                mime: row.get(3)?,
                status: row.get(4)?,
                recording_id: row.get(5)?,
                created_at_ms: row.get(6)?,
                updated_at_ms: row.get(7)?,
            })
        },
    )
    .optional()
    .map_err(Error::from)
}

fn load_chunks(db: &Connection, session_id: &str) -> Answer<Vec<ChunkRow>> {
    let mut stmt = db.prepare(
        "SELECT seq, bytes, duration_ms, filename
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
        recording,
    })
}

pub(super) async fn create(
    State(app): State<App>,
    Json(req): Json<CreateSessionRequest>,
) -> Answer<(StatusCode, Json<SessionView>)> {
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
    let mime = canonical_mime.to_string();

    let (status, view) = store::access(&app, move |app, db| {
        if let Some(existing) = load_session_by_client(db, &client_id)? {
            return Ok((StatusCode::OK, build_view(db, existing)?));
        }
        if let Some(recording) = store::existing(db, &None, &Some(client_id.clone()))? {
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
                recording: Some(recording),
            };
            return Ok((StatusCode::OK, view));
        }
        let id = format!("rec_{}", crate::ids::hex(16));
        let now = app.clock.now_ms();
        db.execute(
            "INSERT INTO recording_sessions(
                id, client_id, title, mime, status, recording_id, created_at_ms, updated_at_ms)
             VALUES(?, ?, ?, ?, 'recording', NULL, ?, ?)",
            params![id, client_id, title, mime, now, now],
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

pub(super) async fn list(State(app): State<App>) -> Answer<Json<SessionList>> {
    let list = store::access(&app, move |_, db| {
        let mut stmt = db.prepare(
            "SELECT id, client_id, title, mime, status, recording_id, created_at_ms, updated_at_ms
             FROM recording_sessions
             WHERE status='recording'
             ORDER BY updated_at_ms DESC, rowid DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SessionRow {
                    id: row.get(0)?,
                    client_id: row.get(1)?,
                    title: row.get(2)?,
                    mime: row.get(3)?,
                    status: row.get(4)?,
                    recording_id: row.get(5)?,
                    created_at_ms: row.get(6)?,
                    updated_at_ms: row.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            sessions.push(build_view(db, row)?);
        }
        let total = sessions.len() as u64;
        Ok(SessionList { sessions, total })
    })
    .await?;
    Ok(Json(list))
}

pub(super) async fn get(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Answer<Json<SessionView>> {
    let view = store::access(&app, move |_, db| {
        let session = load_session(db, &id)?.ok_or_else(missing_session)?;
        build_view(db, session)
    })
    .await?;
    Ok(Json(view))
}

pub(super) async fn upload_chunk(
    State(app): State<App>,
    Path((id, seq)): Path<(String, u32)>,
    headers: HeaderMap,
    body: Body,
) -> Answer<Json<ChunkReceipt>> {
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
    let ext = store::access(&app, move |_, db| {
        let session = load_session(db, &session_id)?.ok_or_else(missing_session)?;
        if session.status != "recording" {
            return Err(conflict(json!({"error": "session already finalized"})));
        }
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
    let receipt = store::access(&app, move |app, db| {
        let session = load_session(db, &id)?.ok_or_else(missing_session)?;
        if session.status != "recording" {
            return Err(conflict(json!({"error": "session already finalized"})));
        }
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
    .await?;

    Ok(Json(receipt))
}

enum FinalizeStep {
    AlreadyFinalized(Recording),
    Stitch {
        session: SessionRow,
        ext: &'static str,
        mime: &'static str,
        chunk_paths: Vec<PathBuf>,
        sum_duration_ms: u64,
    },
}

fn concat_list_line(path: &FsPath) -> Answer<String> {
    let raw = path
        .to_str()
        .ok_or_else(|| bad("invalid chunk path"))?;
    let escaped = raw.replace('\'', "'\\''");
    Ok(format!("file '{escaped}'\n"))
}

async fn stitch_chunks(
    recordings_root: &FsPath,
    staging_dir: &FsPath,
    session_id: &str,
    ext: &str,
    chunk_paths: &[PathBuf],
) -> Answer<(audio::Stage, u64)> {
    let staged_path =
        recordings_root.join(format!(".{session_id}.{}.part.{ext}", crate::ids::hex(8)));
    let stage = audio::Stage(staged_path.clone());

    if chunk_paths.len() == 1 {
        fs::copy(&chunk_paths[0], &staged_path)
            .await
            .map_err(disk)?;
    } else {
        let list_path = staging_dir.join(format!(".concat_{}.txt", crate::ids::hex(8)));
        let _list_guard = audio::Stage(list_path.clone());
        let mut list_content = String::new();
        for p in chunk_paths {
            list_content.push_str(&concat_list_line(p)?);
        }
        fs::write(&list_path, list_content).await.map_err(disk)?;

        let mut cmd = tokio::process::Command::new("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
        ])
        .arg(&list_path)
        .args(["-c", "copy"]);
        if ext == "m4a" {
            cmd.args(["-movflags", "+faststart"]);
        }
        cmd.arg(&staged_path);

        let output = cmd.output().await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                disk("ffmpeg is not installed; cannot stitch multi-chunk recording")
            } else {
                disk(format!("failed to start ffmpeg: {e}"))
            }
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(disk(if stderr.is_empty() {
                format!("ffmpeg concat failed with status {}", output.status)
            } else {
                format!("ffmpeg concat failed: {stderr}")
            }));
        }
    }

    let file = fs::File::open(&staged_path).await.map_err(disk)?;
    let size_bytes = file.metadata().await.map_err(disk)?.len();
    if size_bytes == 0 {
        return Err(disk("stitched recording is empty"));
    }
    file.sync_all().await.map_err(disk)?;
    drop(file);
    Ok((stage, size_bytes))
}

pub(super) async fn finalize(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(req): Json<FinalizeRequest>,
) -> Answer<Json<Recording>> {
    let session_id = id.clone();
    let recover = req.recover;
    let total_chunks = req.total_chunks;
    let staging_dir = chunks_dir(&app.config.data_dir, &id);
    let staging_for_plan = staging_dir.clone();

    let step = store::access(&app, move |_, db| {
        let session = load_session(db, &session_id)?.ok_or_else(missing_session)?;
        if session.status == "finalized" {
            let rec_id = session.recording_id.as_deref().unwrap_or(&session.id);
            return Ok(FinalizeStep::AlreadyFinalized(store::find(db, rec_id)?));
        }
        let (ext, mime) = audio::format_for("", &session.mime)?;
        let chunks = load_chunks(db, &session_id)?;
        let mut by_seq: BTreeMap<u32, (PathBuf, u64)> = BTreeMap::new();
        for c in chunks {
            let path = staging_for_plan.join(&c.filename);
            if path.is_file() {
                by_seq.insert(c.seq, (path, c.duration_ms));
            }
        }

        let selected: Vec<(PathBuf, u64)> = if recover {
            if by_seq.is_empty() {
                return Err(bad("no chunks available to recover"));
            }
            by_seq.into_values().collect()
        } else {
            let expected = total_chunks.ok_or_else(|| bad("total_chunks required"))?;
            if expected == 0 {
                return Err(bad("total_chunks must be at least 1"));
            }
            let missing_seqs: Vec<u32> = (0..expected)
                .filter(|seq| !by_seq.contains_key(seq))
                .collect();
            if !missing_seqs.is_empty() {
                return Err(conflict(json!({
                    "error": "missing chunks",
                    "missing_seqs": missing_seqs,
                })));
            }
            let mut out = Vec::with_capacity(expected as usize);
            for seq in 0..expected {
                if let Some(entry) = by_seq.remove(&seq) {
                    out.push(entry);
                }
            }
            out
        };

        let mut chunk_paths = Vec::with_capacity(selected.len());
        let mut sum_duration_ms = 0u64;
        for (path, dur) in selected {
            chunk_paths.push(path);
            sum_duration_ms = sum_duration_ms.saturating_add(dur);
        }
        Ok(FinalizeStep::Stitch {
            session,
            ext,
            mime,
            chunk_paths,
            sum_duration_ms,
        })
    })
    .await?;

    let (session, ext, mime, chunk_paths, sum_duration_ms) = match step {
        FinalizeStep::AlreadyFinalized(recording) => return Ok(Json(recording)),
        FinalizeStep::Stitch {
            session,
            ext,
            mime,
            chunk_paths,
            sum_duration_ms,
        } => (session, ext, mime, chunk_paths, sum_duration_ms),
    };

    let recordings_root = app.config.data_dir.join("recordings");
    fs::create_dir_all(&recordings_root).await.map_err(disk)?;
    let recordings_root = fs::canonicalize(&recordings_root).await.map_err(disk)?;
    let canonical_chunks: Vec<PathBuf> = {
        let mut out = Vec::with_capacity(chunk_paths.len());
        for p in &chunk_paths {
            out.push(fs::canonicalize(p).await.map_err(disk)?);
        }
        out
    };

    let (stage, size_bytes) = stitch_chunks(
        &recordings_root,
        &staging_dir,
        &session.id,
        ext,
        &canonical_chunks,
    )
    .await?;

    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let t = session.title.trim();
            (!t.is_empty()).then_some(t)
        })
        .unwrap_or("Recording")
        .to_string();
    let duration_ms = req.duration_ms.unwrap_or(sum_duration_ms);
    let filename = format!("{}.{ext}", session.id);
    let final_path = recordings_root.join(&filename);
    let client_id = session.client_id.clone();
    let recorded_at_ms = session.created_at_ms;
    let session_id = session.id.clone();

    let recording = store::access(&app, move |app, db| {
        let current = load_session(db, &session_id)?.ok_or_else(missing_session)?;
        if current.status == "finalized" {
            let rec_id = current.recording_id.as_deref().unwrap_or(&current.id);
            return store::find(db, rec_id);
        }
        let now = app.clock.now_ms();
        let r = Recording {
            id: session_id.clone(),
            title,
            filename: filename.clone(),
            original_filename: filename,
            file_path: final_path,
            mime_type: mime.into(),
            size_bytes,
            duration_ms,
            recorded_at_ms,
            created_at_ms: now,
            updated_at_ms: now,
            source_device: String::new(),
            notes: String::new(),
            tags: Vec::new(),
            audio_url: format!("/recordings/{session_id}/audio"),
        };
        let (words, tags) = store::index(&r);
        let body = serde_json::to_string(&r).map_err(disk)?;
        let path_str = r
            .file_path
            .to_str()
            .ok_or_else(|| bad("invalid audio path"))?;
        db.execute("INSERT INTO unlink_audio VALUES (?)", [path_str])?;
        std::fs::rename(&stage.0, &r.file_path).map_err(disk)?;
        let commit = || -> Answer<()> {
            std::fs::File::open(r.file_path.parent().ok_or_else(missing)?)
                .and_then(|dir| dir.sync_all())
                .map_err(disk)?;
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO recordings(id,upload_id,client_id,recorded,body,searchable,tags)
                 VALUES(?,NULL,?,?,?,?,?)",
                params![r.id, client_id, r.recorded_at_ms, body, words, tags],
            )?;
            tx.execute(
                "UPDATE recording_sessions
                 SET status='finalized', recording_id=?, updated_at_ms=?
                 WHERE id=?",
                params![r.id, now, session_id],
            )?;
            tx.execute("DELETE FROM unlink_audio WHERE path=?", [path_str])?;
            tx.commit()?;
            Ok(())
        };
        if let Err(e) = commit() {
            let _ = store::unlink(db, path_str);
            return Err(e);
        }
        store::event(app, &r, "recording.created");
        Ok(r)
    })
    .await?;

    // Only remove chunk staging directory AFTER canonical file + DB commit succeed.
    if let Err(e) = fs::remove_dir_all(&staging_dir).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("clarp-host: chunk staging cleanup ({}): {e}", recording.id);
    }

    Ok(Json(recording))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concat_list_line_escapes_single_quotes() {
        let line = concat_list_line(FsPath::new("/tmp/o'reilly/seg_00000.m4a"));
        assert_eq!(
            line.ok().as_deref(),
            Some("file '/tmp/o'\\''reilly/seg_00000.m4a'\n")
        );
    }

    #[test]
    fn chunk_filename_pads_sequence_to_five_digits() {
        assert_eq!(chunk_filename(0, "m4a"), "seg_00000.m4a");
        assert_eq!(chunk_filename(42, "m4a"), "seg_00042.m4a");
        assert_eq!(chunk_filename(123456, "m4a"), "seg_123456.m4a");
    }

    #[test]
    fn summarize_chunks_aggregates_seqs_duration_and_bytes() {
        let rows = vec![
            ChunkRow {
                seq: 0,
                bytes: 1000,
                duration_ms: 30_000,
                filename: "seg_00000.m4a".into(),
            },
            ChunkRow {
                seq: 2,
                bytes: 2500,
                duration_ms: 15_000,
                filename: "seg_00002.m4a".into(),
            },
        ];
        let summary = summarize_chunks(&rows);
        assert_eq!(summary.received_seqs, vec![0, 2]);
        assert_eq!(summary.total_duration_ms, 45_000);
        assert_eq!(summary.total_bytes, 3500);
    }
}
