use super::*;
use rusqlite::OptionalExtension;
use tokio::io::AsyncReadExt;

pub(super) async fn run(app: App, library: Arc<store::Library>) {
    // This feature has one consumer. Reclaim a running row after a restart.
    loop {
        match next(&app).await {
            Ok(true) => continue,
            Ok(false) => library.wake.notified().await,
            Err(e) => {
                eprintln!("clarp-host: recording queue: {}", e.1);
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        }
    }
}
async fn next(app: &App) -> Answer<bool> {
    let job = store::access(app, |app, db| {
        let job = db
            .query_row(
                "SELECT id,full_bearer FROM recordings
             WHERE json_extract(body,'$.transcript_status') IN ('pending','running')
             ORDER BY rowid LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )
            .optional()?;
        let Some((id, full)) = job else {
            return Ok(None);
        };
        let mut r = store::find(db, &id)?;
        r.transcript_status = "running".into();
        store::save(app, db, &mut r, "recording.updated")?;
        Ok(Some((r, full)))
    })
    .await?;
    let Some((r, full)) = job else {
        return Ok(false);
    };
    let result = listen(app, &r, full).await;
    store::access(app, move |app, db| {
        // Re-read after speech so we preserve concurrent edits and never revive a deletion.
        let mut current = match store::find(db, &r.id) {
            Err(Error(StatusCode::NOT_FOUND, _)) => return Ok(true),
            other => other?,
        };
        match result {
            Ok((text, language)) => {
                current.transcript_status = "ready".into();
                current.transcript_text = text;
                current.transcript_language = language;
                current.transcript_error.clear();
            }
            Err(Error(code, why)) => {
                current.transcript_status = if matches!(
                    code,
                    StatusCode::SERVICE_UNAVAILABLE | StatusCode::FORBIDDEN | StatusCode::CONFLICT
                ) {
                    "unavailable"
                } else {
                    "failed"
                }
                .into();
                current.transcript_error = why;
            }
        }
        store::save(app, db, &mut current, "recording.transcribed")?;
        Ok(true)
    })
    .await
}

async fn hear(app: &App, bytes: Vec<u8>, kind: &str, full: bool) -> Answer<(String, String)> {
    if !super::super::package_control::module_allowed(app, "recordings") {
        return Err(missing());
    }
    crate::heard::hear_recording(app, bytes.into(), kind, full)
        .await
        .map_err(|(status, v)| {
            Error(
                status,
                v["error"].as_str().unwrap_or("transcription failed").into(),
            )
        })
}

async fn listen(app: &App, r: &Recording, full: bool) -> Answer<(String, String)> {
    if r.size_bytes <= 16 * 1024 * 1024 {
        return hear(
            app,
            tokio::fs::read(&r.file_path).await.map_err(disk)?,
            &r.mime_type,
            full,
        )
        .await;
    }
    // Speech engines take one clip in memory. Decode long files incrementally
    // into two-minute 16 kHz mono WAV clips, never splitting compressed packets.
    use clarp_kernel::speech_stream::{HELD_MOST, wav};
    use std::process::Stdio;
    let mut decoder = crate::child::asynchronous("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            "mov,mp4,m4a,3gp,3g2,mj2,wav,mp3,ogg,matroska,webm,aac,flac",
            "-i",
        ])
        .arg(&r.file_path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, format!("ffmpeg: {e}")))?;
    let mut out = decoder
        .stdout
        .take()
        .ok_or_else(|| bad("decoder unavailable"))?;
    let mut transcript = Vec::new();
    let mut language = String::new();
    loop {
        let mut pcm = Vec::with_capacity(HELD_MOST);
        if (&mut out)
            .take(HELD_MOST as u64)
            .read_to_end(&mut pcm)
            .await
            .map_err(disk)?
            == 0
        {
            break;
        }
        if !r.file_path.exists() {
            return Err(missing());
        }
        let (text, lang) = hear(app, wav(&pcm), "audio/wav", full).await?;
        transcript.push(text);
        language = lang;
    }
    if !decoder.wait().await.map_err(disk)?.success() || transcript.is_empty() {
        return Err(bad("audio decoding failed"));
    }
    Ok((transcript.join("\n"), language))
}
