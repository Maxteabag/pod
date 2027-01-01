//! Turning a chunked session into one recording.
//!
//! The device deletes its own copy once this answers, so nothing it sent may disappear here
//! without being in the recording: a chunk that cannot be stitched is set aside, and a chunk
//! that arrives meanwhile sends the work back to the start.
use super::sessions::{SessionRow, chunks_dir, load_chunks, load_session};
use super::*;
use futures_util::{StreamExt, stream};
use rusqlite::params;
use std::path::Path as FsPath;
use tokio::fs;

/// How often a finalize starts over because chunks were still arriving.
const ATTEMPTS: usize = 3;
const PROBES_AT_ONCE: usize = 8;

#[derive(Default, Deserialize)]
pub(super) struct FinalizeRequest {
    auto_transcribe: Option<bool>,
    total_chunks: Option<u32>,
    title: Option<String>,
    duration_ms: Option<u64>,
    #[serde(default)]
    recover: bool,
}

#[derive(Clone)]
struct Chunk {
    path: PathBuf,
    duration_ms: u64,
}

struct Plan {
    session: SessionRow,
    ext: &'static str,
    mime: &'static str,
    chunks: Vec<Chunk>,
    /// Received, but past the number of chunks the device asked for.
    extra: Vec<PathBuf>,
    /// What the session held when the plan was made.
    held: Vec<(u32, String)>,
}

enum Step {
    AlreadyFinalized(Recording),
    Stitch(Plan),
}

struct Stitched {
    stage: audio::Stage,
    size_bytes: u64,
    unreadable: Vec<PathBuf>,
}

struct Concat {
    stage: audio::Stage,
    succeeded: bool,
    stderr: String,
}

fn held(db: &rusqlite::Connection, id: &str) -> Answer<Vec<(u32, String)>> {
    Ok(load_chunks(db, id)?
        .into_iter()
        .map(|c| (c.seq, c.sha256))
        .collect())
}

fn plan(
    db: &rusqlite::Connection,
    id: &str,
    staging: &FsPath,
    total_chunks: Option<u32>,
    recover: bool,
) -> Answer<Step> {
    let session = load_session(db, id)?.ok_or_else(missing_session)?;
    if session.status == "finalized" {
        let rec_id = session.recording_id.as_deref().unwrap_or(&session.id);
        return Ok(Step::AlreadyFinalized(store::find(db, rec_id)?));
    }
    if session.status == discard::STATUS {
        return Err(discarded());
    }
    let (ext, mime) = audio::format_for("", &session.mime)?;
    let held = held(db, id)?;
    let mut on_disk: Vec<(u32, Chunk)> = load_chunks(db, id)?
        .into_iter()
        .map(|c| {
            let chunk = Chunk {
                path: staging.join(&c.filename),
                duration_ms: c.duration_ms,
            };
            (c.seq, chunk)
        })
        .filter(|(_, chunk)| chunk.path.is_file())
        .collect();

    let mut extra = Vec::new();
    if recover {
        if on_disk.is_empty() {
            return Err(bad("no chunks available to recover"));
        }
    } else {
        let expected = total_chunks.ok_or_else(|| bad("total_chunks required"))?;
        if expected == 0 {
            return Err(bad("total_chunks must be at least 1"));
        }
        let present: std::collections::BTreeSet<u32> = on_disk.iter().map(|(s, _)| *s).collect();
        let missing_seqs: Vec<u32> = (0..expected).filter(|s| !present.contains(s)).collect();
        if !missing_seqs.is_empty() {
            return Err(conflict(json!({
                "error": "missing chunks",
                "missing_seqs": missing_seqs,
            })));
        }
        on_disk.retain(|(seq, chunk)| {
            let wanted = *seq < expected;
            if !wanted {
                extra.push(chunk.path.clone());
            }
            wanted
        });
    }
    Ok(Step::Stitch(Plan {
        session,
        ext,
        mime,
        chunks: on_disk.into_iter().map(|(_, chunk)| chunk).collect(),
        extra,
        held,
    }))
}

fn concat_list_line(path: &FsPath) -> Answer<String> {
    let raw = path.to_str().ok_or_else(|| bad("invalid chunk path"))?;
    let escaped = raw.replace('\'', "'\\''");
    Ok(format!("file '{escaped}'\n"))
}

fn staged_path(root: &FsPath, id: &str, ext: &str) -> PathBuf {
    root.join(format!(".{id}.{}.part.{ext}", crate::ids::hex(8)))
}

async fn concat(
    root: &FsPath,
    staging: &FsPath,
    id: &str,
    ext: &str,
    chunks: &[Chunk],
) -> Answer<Concat> {
    let out = staged_path(root, id, ext);
    let stage = audio::Stage(out.clone());
    let list_path = staging.join(format!(".concat_{}.txt", crate::ids::hex(8)));
    let _list_guard = audio::Stage(list_path.clone());
    let mut list = String::new();
    for chunk in chunks {
        let path = fs::canonicalize(&chunk.path).await.map_err(disk)?;
        list.push_str(&concat_list_line(&path)?);
    }
    fs::write(&list_path, list).await.map_err(disk)?;

    let mut cmd = crate::child::asynchronous("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "concat", "-safe", "0", "-i"])
        .arg(&list_path)
        .args(["-c", "copy"]);
    if ext == "m4a" {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.arg(&out);
    let output = cmd
        .output()
        .await
        .map_err(|_| upload_options::unavailable("ffmpeg"))?;
    Ok(Concat {
        stage,
        succeeded: output.status.success(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

async fn readable(chunk: PathBuf) -> Answer<bool> {
    let mut cmd = crate::child::asynchronous("ffprobe");
    cmd.args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "stream=codec_type", "-of", "csv=p=0"])
        .arg(&chunk);
    let output = cmd
        .output()
        .await
        .map_err(|_| upload_options::unavailable("ffprobe"))?;
    Ok(output.status.success() && !output.stdout.is_empty())
}

/// ffmpeg ends a concat at the first file it cannot open, leaves out everything after it, and
/// still reports success. So any complaint has the chunks looked at one by one, and only those
/// that cannot be read are left out.
async fn stitch(root: &FsPath, staging: &FsPath, plan: &Plan) -> Answer<Stitched> {
    let (id, ext) = (plan.session.id.as_str(), plan.ext);
    let mut unreadable = Vec::new();
    let stage = if let [only] = plan.chunks.as_slice() {
        let out = staged_path(root, id, ext);
        let stage = audio::Stage(out.clone());
        fs::copy(&only.path, &out).await.map_err(disk)?;
        stage
    } else {
        let mut done = concat(root, staging, id, ext, &plan.chunks).await?;
        if !done.succeeded || !done.stderr.is_empty() {
            // Failure of the probe itself must never be filed as bad audio.
            upload_options::require_probe().await?;
            let paths: Vec<PathBuf> = plan.chunks.iter().map(|c| c.path.clone()).collect();
            let checks: Vec<Answer<bool>> = stream::iter(paths)
                .map(readable)
                .buffered(PROBES_AT_ONCE)
                .collect()
                .await;
            let mut good = Vec::with_capacity(plan.chunks.len());
            for (chunk, check) in plan.chunks.iter().zip(checks) {
                if check? {
                    good.push(chunk.clone());
                } else {
                    unreadable.push(chunk.path.clone());
                }
            }
            if !unreadable.is_empty() && !good.is_empty() {
                eprintln!(
                    "clarp-host: recording {id}: {} of {} chunks cannot be read and are set aside",
                    unreadable.len(),
                    plan.chunks.len()
                );
                done = concat(root, staging, id, ext, &good).await?;
            }
        }
        if !done.succeeded {
            return Err(disk(format!("ffmpeg concat failed: {}", done.stderr)));
        }
        done.stage
    };

    let file = fs::File::open(&stage.0).await.map_err(disk)?;
    let size_bytes = file.metadata().await.map_err(disk)?.len();
    if size_bytes == 0 {
        return Err(disk("stitched recording is empty"));
    }
    file.sync_all().await.map_err(disk)?;
    Ok(Stitched {
        stage,
        size_bytes,
        unreadable,
    })
}

/// Audio that is not in the recording outlives the chunk directory. Linked before the commit,
/// because a crash after it has the whole directory removed at the next start.
async fn set_aside(root: &FsPath, id: &str, chunks: &[PathBuf]) -> Answer<()> {
    if chunks.is_empty() {
        return Ok(());
    }
    let dir = store::leftover_dir(root, id);
    fs::create_dir_all(&dir).await.map_err(disk)?;
    for chunk in chunks {
        let Some(name) = chunk.file_name() else {
            continue;
        };
        match fs::hard_link(chunk, dir.join(name)).await {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(disk(e)),
            _ => {}
        }
    }
    Ok(())
}

/// `None` when the session changed since the plan: what arrived is not in the audio.
fn commit(
    app: &App,
    db: &rusqlite::Connection,
    plan: &Plan,
    audio: &Stitched,
    mut r: Recording,
    review_allowed: bool,
) -> Answer<Option<(Recording, bool)>> {
    let id = &plan.session.id;
    let current = load_session(db, id)?.ok_or_else(missing_session)?;
    if current.status == "finalized" {
        let rec_id = current.recording_id.as_deref().unwrap_or(&current.id);
        return store::find(db, rec_id).map(|r| Some((r, false)));
    }
    if current.status == discard::STATUS {
        return Err(discarded());
    }
    if held(db, id)? != plan.held {
        return Ok(None);
    }
    let now = app.clock.now_ms();
    r.created_at_ms = now;
    r.updated_at_ms = now;
    let (words, tags) = store::index(&r);
    let body = serde_json::to_string(&r).map_err(disk)?;
    let path = r
        .file_path
        .to_str()
        .ok_or_else(|| bad("invalid audio path"))?;
    db.execute("INSERT INTO unlink_audio VALUES (?)", [path])?;
    std::fs::rename(&audio.stage.0, &r.file_path).map_err(disk)?;
    let publish = || -> Answer<()> {
        std::fs::File::open(r.file_path.parent().ok_or_else(missing)?)
            .and_then(|dir| dir.sync_all())
            .map_err(disk)?;
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO recordings(
                id,upload_id,client_id,recorded,body,searchable,tags,kind,context_json)
             VALUES(?,NULL,?,?,?,?,?,?,?)",
            params![
                r.id,
                plan.session.client_id,
                r.recorded_at_ms,
                body,
                words,
                tags,
                r.kind,
                calls::context_json(r.call.as_ref())?
            ],
        )?;
        tx.execute(
            "UPDATE recording_sessions
             SET status='finalized', recording_id=?, updated_at_ms=?
             WHERE id=?",
            params![r.id, now, id],
        )?;
        review::enqueue(app, &tx, &r, review_allowed)?;
        tx.execute("DELETE FROM unlink_audio WHERE path=?", [path])?;
        tx.commit()?;
        Ok(())
    };
    if let Err(e) = publish() {
        let _ = store::unlink(db, path);
        return Err(e);
    }
    store::event(app, &r, "recording.created");
    Ok(Some((r, true)))
}

pub(super) async fn finalize(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
    Json(req): Json<FinalizeRequest>,
) -> Answer<Json<Recording>> {
    sessions::allow(&app, &id, out).await?;
    let saved = save(&app, id.clone(), req).await;
    discard::settle(&app, id, saved).await.map(Json)
}

async fn save(app: &App, id: String, req: FinalizeRequest) -> Answer<Recording> {
    let staging = chunks_dir(&app.config.data_dir, &id);
    let root = app.config.data_dir.join("recordings");
    for _ in 0..ATTEMPTS {
        let (session_id, dir) = (id.clone(), staging.clone());
        let (total, recover) = (req.total_chunks, req.recover);
        let step = store::access(app, move |_, db| {
            plan(db, &session_id, &dir, total, recover)
        })
        .await?;
        let plan = match step {
            Step::AlreadyFinalized(recording) => return Ok(recording),
            Step::Stitch(plan) => plan,
        };

        fs::create_dir_all(&root).await.map_err(disk)?;
        let root = fs::canonicalize(&root).await.map_err(disk)?;
        let audio = stitch(&root, &staging, &plan).await?;
        set_aside(&root, &id, &audio.unreadable).await?;
        set_aside(&root, &id, &plan.extra).await?;

        let stitched_ms = plan
            .chunks
            .iter()
            .filter(|c| !audio.unreadable.contains(&c.path))
            .fold(0u64, |sum, c| sum.saturating_add(c.duration_ms));
        let title = [req.title.as_deref(), Some(plan.session.title.as_str())]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|t| !t.is_empty())
            .unwrap_or("Recording")
            .to_string();
        let filename = format!("{id}.{}", plan.ext);
        let draft = Recording {
            id: id.clone(),
            title,
            file_path: root.join(&filename),
            original_filename: filename.clone(),
            filename,
            mime_type: plan.mime.into(),
            size_bytes: audio.size_bytes,
            // The device's own figure covers everything it recorded, also what cannot be read.
            duration_ms: req
                .duration_ms
                .filter(|_| audio.unreadable.is_empty())
                .unwrap_or(stitched_ms),
            recorded_at_ms: plan.session.created_at_ms,
            created_at_ms: 0,
            updated_at_ms: 0,
            source_device: String::new(),
            notes: String::new(),
            tags: Vec::new(),
            audio_url: format!("/recordings/{id}/audio"),
            kind: plan.session.kind,
            call: plan.session.call.clone(),
        };
        let saved = store::access(app, move |app, db| {
            commit(
                app,
                db,
                &plan,
                &audio,
                draft,
                req.auto_transcribe != Some(false),
            )
        });
        let Some((recording, created)) = saved.await? else {
            continue;
        };

        if created && recording.kind == calls::Kind::Recording {
            review::wake(app);
            crate::janitors::capture_ready(app).await;
        }
        // Only remove the chunks AFTER the recording and its row are in place.
        if let Err(e) = fs::remove_dir_all(&staging).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("clarp-host: chunk staging cleanup ({id}): {e}");
        }
        return Ok(recording);
    }
    Err(conflict(json!({"error": "chunks are still arriving"})))
}

#[cfg(test)]
#[path = "finalize_tests.rs"]
mod tests;
