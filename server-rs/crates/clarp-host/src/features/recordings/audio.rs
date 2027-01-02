use super::*;
use axum::{body::Body, extract::Request};
use clarp_kernel::media::{self, Part};
use futures_util::{StreamExt, stream};
use http::{HeaderMap, header};
use sha2::{Digest, Sha256};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

#[derive(Default, Deserialize)]
struct Create {
    auto_transcribe: Option<bool>,
    upload_id: Option<String>,
    client_id: Option<String>,
    path: Option<PathBuf>,
    filename: Option<String>,
    title: Option<String>,
    duration_ms: Option<u64>,
    mime_type: Option<String>,
    notes: Option<String>,
    tags: Option<Vec<String>>,
    recorded_at_ms: Option<i64>,
    source_device: Option<String>,
}
pub(super) struct Stage(pub PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn headers(h: &HeaderMap) -> Answer<Create> {
    let read = |key: &str| {
        h.get(key)
            .map(|s| media::unquoted(String::from_utf8_lossy(s.as_bytes()).trim()))
    };
    let tags = read("x-recording-tags")
        .map(|s| serde_json::from_str(&s).unwrap_or_else(|_| cli::tags(&s)));
    Ok(Create {
        auto_transcribe: read("x-recording-auto-transcribe")
            .map(|v| v.eq_ignore_ascii_case("true")),
        upload_id: read("x-upload-id"),
        client_id: read("x-client-id"),
        filename: read("x-filename").or_else(|| read("x-file-name")),
        title: read("x-recording-title"),
        duration_ms: read("x-recording-duration-ms")
            .map(|s| s.parse())
            .transpose()
            .map_err(|_| bad("invalid duration"))?,
        tags,
        source_device: read("x-recording-device"),
        mime_type: read("content-type"),
        recorded_at_ms: read("x-recording-recorded-at-ms")
            .map(|s| s.parse())
            .transpose()
            .map_err(|_| bad("invalid date"))?,
        ..Create::default()
    })
}

// Only completed Contract 276 uploads are inputs. Never accept an arbitrary Host path
// or a file in a staging or receipt directory.
async fn source(app: &App, c: &mut Create) -> Answer<fs::File> {
    let root = app.config.data_dir.join("uploads");
    if let Some(id) = &c.upload_id {
        let key = format!("{:x}", Sha256::digest(id.as_bytes()));
        let record = root.join(".upload-records").join(format!("{key}.json"));
        match fs::read(record).await {
            Ok(bytes) => {
                let receipt: Value = serde_json::from_slice(&bytes).map_err(disk)?;
                let path = PathBuf::from(
                    receipt["path"]
                        .as_str()
                        .ok_or_else(|| bad("invalid upload"))?,
                );
                if receipt["upload_id"] != *id || c.path.as_ref().is_some_and(|p| p != &path) {
                    return Err(bad("upload reference mismatch"));
                }
                c.path = Some(path);
                if c.filename.is_none() {
                    c.filename = receipt["name"].as_str().map(String::from);
                }
                if c.mime_type.is_none() {
                    c.mime_type = receipt["content_type"].as_str().map(String::from);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && c.path.is_some() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(bad("unknown upload"));
            }
            Err(e) => return Err(disk(e)),
        }
    }
    let given = c
        .path
        .as_ref()
        .ok_or_else(|| bad("upload_id or path required"))?;
    let path = fs::canonicalize(given)
        .await
        .map_err(|_| bad("unknown upload"))?;
    let root = fs::canonicalize(root)
        .await
        .map_err(|_| bad("unknown upload"))?;
    let rel = path
        .strip_prefix(root)
        .map_err(|_| bad("outside uploads"))?;
    if rel.components().count() != 2
        || rel.iter().any(|s| s.to_string_lossy().starts_with('.'))
        || !fs::metadata(&path).await.map_err(disk)?.is_file()
    {
        return Err(bad("invalid upload path"));
    }
    if c.filename.is_none() {
        c.filename = path.file_name().map(|n| n.to_string_lossy().into_owned())
    }
    fs::File::open(path).await.map_err(disk)
}

pub(super) fn format_for(name: &str, mime: &str) -> Answer<(&'static str, &'static str)> {
    let ext = name
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_ascii_lowercase();
    let mime = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let mime = match mime.as_str() {
        "audio/m4a" | "audio/x-m4a" => "audio/mp4",
        other => other,
    };
    let types = [
        ("m4a", "audio/mp4"),
        ("wav", "audio/wav"),
        ("mp3", "audio/mpeg"),
        ("opus", "audio/opus"),
        ("ogg", "audio/ogg"),
        ("webm", "audio/webm"),
        ("aac", "audio/aac"),
        ("flac", "audio/flac"),
    ];
    types
        .into_iter()
        .find(|pair| pair.0 == ext)
        .or_else(|| types.into_iter().find(|pair| pair.1 == mime))
        .ok_or_else(|| bad("unsupported recording format"))
}

pub(super) async fn create(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    request: Request,
) -> Answer<(StatusCode, Json<Recording>)> {
    calls::allow(&out, calls::Kind::Recording, None)?;
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
        });
    let (parts, body) = request.into_parts();
    let (mut c, raw) = if is_json {
        let bytes = axum::body::to_bytes(body, 1024 * 1024)
            .await
            .map_err(|_| bad("invalid metadata"))?;
        (
            serde_json::from_slice::<Create>(&bytes)
                .map_err(|_| bad("invalid recording metadata"))?,
            None,
        )
    } else {
        (headers(&parts.headers)?, Some(body))
    };
    for key in [&mut c.upload_id, &mut c.client_id].into_iter().flatten() {
        *key = media::upload_id(key)
            .ok_or_else(|| bad("invalid recording key"))?
            .to_string();
    }
    if c.upload_id.is_some() || c.client_id.is_some() {
        let (upload, client) = (c.upload_id.clone(), c.client_id.clone());
        let reader = out.clone();
        let old = store::access(&app, move |_, db| {
            store::existing(db, &upload, &client, &reader)
        });
        if let Some(r) = old.await? {
            return Ok((StatusCode::OK, Json(r)));
        }
    }
    let mut input = if raw.is_none() {
        Some(source(&app, &mut c).await?)
    } else {
        None
    };
    let original_filename = c.filename.unwrap_or_default();
    let (ext, mime) = format_for(&original_filename, &c.mime_type.unwrap_or_default())?;
    let root = app.config.data_dir.join("recordings");
    fs::create_dir_all(&root).await.map_err(disk)?;
    let root = fs::canonicalize(root).await.map_err(disk)?;
    let id = format!("rec_{}", crate::ids::hex(16));
    let filename = format!("{id}.{ext}");
    let path = root.join(format!(".{id}.part"));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .await
        .map_err(disk)?;
    let tmp = Stage(path);
    if let Some(body) = raw {
        let mut frames = body.into_data_stream();
        while let Some(bytes) = frames.next().await {
            file.write_all(&bytes.map_err(|_| bad("incomplete recording"))?)
                .await
                .map_err(disk)?;
        }
    } else if let Some(input) = &mut input {
        tokio::io::copy(input, &mut file).await.map_err(disk)?;
    }
    file.flush().await.map_err(disk)?;
    let size_bytes = file.metadata().await.map_err(disk)?.len();
    if size_bytes == 0 {
        return Err(bad("empty recording"));
    }
    file.sync_all().await.map_err(disk)?;
    drop(file);
    let now = app.clock.now_ms();
    let title = c.title.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        std::path::Path::new(&original_filename)
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or("Recording")
            .into()
    });
    let r = Recording {
        title,
        file_path: root.join(&filename),
        filename,
        original_filename,
        mime_type: mime.into(),
        size_bytes,
        duration_ms: c.duration_ms.unwrap_or_default(),
        recorded_at_ms: c.recorded_at_ms.unwrap_or(now),
        created_at_ms: now,
        updated_at_ms: now,
        source_device: c.source_device.unwrap_or_default(),
        notes: c.notes.unwrap_or_default(),
        tags: c.tags.unwrap_or_default(),
        audio_url: format!("/recordings/{id}/audio"),
        kind: calls::Kind::Recording,
        call: None,
        id,
    };
    store::publish(
        &app,
        r,
        tmp,
        c.auto_transcribe != Some(false),
        c.upload_id,
        c.client_id,
        out,
    )
    .await
}

pub(super) async fn play(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer<Response> {
    let r = store::one(&app, id, out).await?;
    let mut file = fs::File::open(r.file_path).await.map_err(|_| missing())?;
    let total = file.metadata().await.map_err(disk)?.len();
    let response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, r.mime_type)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, no-store");
    let range = headers
        .get(header::RANGE)
        .and_then(|h| h.to_str().ok())
        .map_or(Part::Whole, |s| media::byte_range(s, total));
    let (response, len) = match range {
        Part::Missing => {
            return response
                .status(416)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .body(Body::empty())
                .map_err(disk);
        }
        Part::Whole => (response, total),
        Part::Bytes { first, last } => {
            file.seek(std::io::SeekFrom::Start(first))
                .await
                .map_err(disk)?;
            (
                response.status(206).header(
                    header::CONTENT_RANGE,
                    format!("bytes {first}-{last}/{total}"),
                ),
                last - first + 1,
            )
        }
    };
    let chunks = stream::try_unfold(file.take(len), |mut file| async move {
        let mut buf = vec![0; 65536];
        let n = file.read(&mut buf).await?;
        buf.truncate(n);
        Ok::<_, std::io::Error>((n > 0).then_some((buf, file)))
    });
    response
        .header(header::CONTENT_LENGTH, len)
        .body(Body::from_stream(chunks))
        .map_err(disk)
}
